//! `game-admin` — deploy gates for the Sorry! backend (accounts design
//! §8.5, §13.1). Run via `docker exec <svc> game-admin …`.
//!
//! Against the running server's container-local admin listener
//! (`ADMIN_ADDR`, default 127.0.0.1:9090; see `sorry_server::admin`):
//!
//! - `quiesce [--ttl SECS]` / `release` / `status` — the quiesce barrier.
//! - `drain on|off` — stop (or resume) room creation; live games continue.
//!
//! Against the store file, opened read-only (`--state-dir DIR`, else
//! `STATE_DIR`), using *this* binary's engine — run them from the
//! candidate image:
//!
//! - `check-compat [--json]` — exits 1 and lists every `active` game whose
//!   `rules_rev` differs from this engine's or whose log doesn't replay to
//!   its stored `state_hash`es (i.e. would not resume after the deploy).
//! - `export-replays <dir>` — writes `<local_ref>.json` for every stored
//!   replay bundle, plus a freshly built one for each `finished` game
//!   missing one, for the frontend `replay-check`. Exits 1 if any finished
//!   game's bundle could not be rebuilt.
//!
//! Exit codes: 0 ok, 1 check/request failed, 2 usage error.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use sorry_server::compat;
use sorry_server::store::Store;

const DEFAULT_ADDR: &str = "127.0.0.1:9090";

fn usage() -> ExitCode {
    eprintln!("usage: game-admin quiesce [--ttl SECS] | release | status | drain on|off");
    eprintln!("       game-admin check-compat [--state-dir DIR] [--json]");
    eprintln!("       game-admin export-replays <out-dir> [--state-dir DIR]");
    eprintln!("       (admin address from ADMIN_ADDR, default {DEFAULT_ADDR};");
    eprintln!("        store from --state-dir or STATE_DIR, opened read-only)");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check-compat") => store_command(&args[1..], true),
        Some("export-replays") => store_command(&args[1..], false),
        _ => admin_command(&args),
    }
}

/// `check-compat` (`compat = true`) or `export-replays`.
fn store_command(args: &[String], compat: bool) -> ExitCode {
    let mut state_dir = std::env::var_os("STATE_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    let mut json = false;
    let mut out_dir = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--state-dir" => match it.next() {
                Some(d) => state_dir = Some(PathBuf::from(d)),
                None => return usage(),
            },
            "--json" if compat => json = true,
            s if !compat && out_dir.is_none() && !s.starts_with("--") => {
                out_dir = Some(PathBuf::from(s));
            }
            _ => return usage(),
        }
    }
    let Some(state_dir) = state_dir else {
        eprintln!("game-admin: no store (pass --state-dir or set STATE_DIR)");
        return ExitCode::from(2);
    };
    let store = match Store::open_read_only(&state_dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "game-admin: cannot open {} read-only: {e}",
                state_dir.join("game.db").display()
            );
            return ExitCode::FAILURE;
        }
    };

    if compat {
        let report = match compat::check_compat(&store) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("game-admin: check-compat: {e}");
                return ExitCode::FAILURE;
            }
        };
        if json {
            println!(
                "{}",
                serde_json::to_string(&report).expect("report serializes")
            );
        } else {
            for g in &report.incompatible {
                println!("INCOMPATIBLE {} {}: {}", g.local_ref, g.room_code, g.reason);
            }
            println!(
                "{} active game(s), {} incompatible with rules_rev {} ({})",
                report.active,
                report.incompatible.len(),
                report.rules_rev,
                report.engine_build
            );
        }
        return if report.is_compatible() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    let Some(out_dir) = out_dir else {
        return usage();
    };
    match compat::export_replays(&store, &out_dir) {
        Ok(report) => {
            for g in &report.failed {
                eprintln!("FAILED {} {}: {}", g.local_ref, g.room_code, g.reason);
            }
            println!(
                "exported {} stored + {} rebuilt replay bundle(s) to {}",
                report.stored,
                report.rebuilt,
                out_dir.display()
            );
            if report.failed.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("game-admin: export-replays: {e}");
            ExitCode::FAILURE
        }
    }
}

fn admin_command(args: &[String]) -> ExitCode {
    let addr = std::env::var("ADMIN_ADDR")
        .ok()
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| DEFAULT_ADDR.to_string());

    let (method, path, body) = match args.first().map(String::as_str) {
        Some("quiesce") => {
            let ttl = match args.get(1).map(String::as_str) {
                None => None,
                Some("--ttl") => match args.get(2).and_then(|s| s.parse::<u64>().ok()) {
                    Some(t) => Some(t),
                    None => return usage(),
                },
                Some(_) => return usage(),
            };
            let body = match ttl {
                Some(t) => format!("{{\"ttl_secs\":{t}}}"),
                None => "{}".to_string(),
            };
            ("POST", "/admin/quiesce", body)
        }
        Some("release") => ("POST", "/admin/release", String::new()),
        Some("status") => ("GET", "/admin/status", String::new()),
        Some("drain") => match args.get(1).map(String::as_str) {
            Some("on") if args.len() == 2 => ("POST", "/admin/drain", r#"{"on":true}"#.to_string()),
            Some("off") if args.len() == 2 => {
                ("POST", "/admin/drain", r#"{"on":false}"#.to_string())
            }
            _ => return usage(),
        },
        _ => return usage(),
    };

    match request(&addr, method, path, &body) {
        Ok((status, resp)) if (200..300).contains(&status) => {
            println!("{resp}");
            ExitCode::SUCCESS
        }
        Ok((status, resp)) => {
            eprintln!("game-admin: {path} failed with HTTP {status}: {resp}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("game-admin: {addr}: {e}");
            ExitCode::FAILURE
        }
    }
}
fn request(addr: &str, method: &str, path: &str, body: &str) -> std::io::Result<(u16, String)> {
    let mut stream = TcpStream::connect(addr)?;
    // Quiesce waits for in-flight commits (milliseconds); be generous anyway.
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let (head, payload) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::other("malformed HTTP response"))?;
    let chunked = head.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    let payload = if chunked {
        dechunk(payload)
    } else {
        payload.to_string()
    };
    Ok((status, payload.trim().to_string()))
}

fn dechunk(mut s: &str) -> String {
    let mut out = String::new();
    while let Some((size_line, rest)) = s.split_once("\r\n") {
        let Ok(size) = usize::from_str_radix(size_line.trim(), 16) else {
            break;
        };
        if size == 0 || rest.len() < size {
            break;
        }
        out.push_str(&rest[..size]);
        s = rest[size..].strip_prefix("\r\n").unwrap_or(&rest[size..]);
    }
    out
}

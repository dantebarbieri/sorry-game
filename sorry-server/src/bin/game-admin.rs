//! `game-admin quiesce [--ttl SECS] | release | status`
//!
//! Tiny std-only client for the container-local admin listener (see
//! `sorry_server::admin`). Run via `docker exec <svc> game-admin …` from the
//! deploy script. Exits non-zero if the request fails.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::time::Duration;

const DEFAULT_ADDR: &str = "127.0.0.1:9090";

fn usage() -> ExitCode {
    eprintln!("usage: game-admin quiesce [--ttl SECS] | release | status");
    eprintln!("       (admin address from ADMIN_ADDR, default {DEFAULT_ADDR})");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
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

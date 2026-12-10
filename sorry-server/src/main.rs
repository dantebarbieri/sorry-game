use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::HeaderValue;
use clap::Parser;

use game_accounts::client::unix_now;
use sorry_server::accounts::Accounts;
use sorry_server::store::Store;
use sorry_server::{AppStateInner, build_app, lobby::Lobby, resume};

/// How long open connections get to drain after a shutdown signal before
/// the process exits anyway.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

#[derive(Parser)]
#[command(name = "sorry-server")]
struct Args {
    /// Port to listen on. Also reads `SORRY_PORT`.
    #[arg(long, env = "SORRY_PORT", default_value = "8080")]
    port: u16,

    /// Origin allowed by CORS. Pass "*" for any, a full origin like
    /// "http://localhost:5173" for the SvelteKit dev server, or an empty
    /// string / "none" to disable CORS entirely (for same-origin deploys
    /// where nginx proxies the API under the same host as the frontend).
    /// Also reads `SORRY_CORS_ORIGIN`.
    #[arg(
        long,
        env = "SORRY_CORS_ORIGIN",
        default_value = "http://localhost:5173"
    )]
    cors_origin: String,

    /// Directory for the durable game ledger (`game.db`). When set, games in
    /// progress survive restarts and resume automatically. When unset, an
    /// in-memory ledger is used. Also reads `STATE_DIR`.
    #[arg(long, env = "STATE_DIR")]
    state_dir: Option<std::path::PathBuf>,

    /// Container-local admin listener for the deploy quiesce barrier
    /// (`game-admin quiesce|release`). Empty disables it. Also reads
    /// `ADMIN_ADDR`.
    #[arg(long, env = "ADMIN_ADDR", default_value = sorry_server::admin::DEFAULT_ADMIN_ADDR)]
    admin_addr: String,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "sorry_server=info,tower_http=info".parse().unwrap()),
        )
        .init();

    let args = Args::parse();

    let store = match args.state_dir.as_deref() {
        Some(dir) if !dir.as_os_str().is_empty() => {
            tracing::info!("Game ledger at {}", dir.join("game.db").display());
            Store::open_dir(dir).expect("Failed to open game ledger")
        }
        _ => {
            tracing::info!("STATE_DIR unset; games will not survive a restart");
            Store::open_in_memory().expect("Failed to open in-memory ledger")
        }
    };

    // Accounts open after the game store: both share `game.db` and the
    // game's own tables must exist first.
    let accounts = match Accounts::from_env().await {
        Ok(Some(a)) => {
            tracing::info!("Accounts enabled ({})", a.public_url);
            Some(a)
        }
        Ok(None) => None,
        Err(e) => panic!("Accounts configuration error: {e}"),
    };

    let lobby = Lobby::with_store(100, Arc::new(store)).with_accounts(accounts.clone());
    let app_state = Arc::new(AppStateInner::new(lobby));

    let resumed = resume::resume_games(&app_state).await;
    if resumed > 0 {
        tracing::info!("Resumed {resumed} in-progress game(s)");
    }

    // Background delivery only after recovery (crate contract), so any
    // ledger entry whose game didn't come back is abandoned first.
    let _accounts_tasks = match &accounts {
        Some(a) => {
            resume::recover_ledger(&app_state, a).await;
            if let Err(e) = a.client.store().record_startup(unix_now()).await {
                tracing::warn!("Could not record startup: {e}");
            }
            match a.client.refresh_bots().await {
                Ok(_) => a.reload_bots().await,
                Err(e) => tracing::warn!("Could not refresh bot accounts: {e}"),
            }
            sorry_server::queue::spawn_events(app_state.clone(), a.clone());
            let tasks = a.client.start();
            let bots = a.clone();
            tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(60));
                loop {
                    interval.tick().await;
                    bots.reload_bots().await;
                }
            });
            Some(tasks)
        }
        None => None,
    };

    let cleanup_state = app_state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        loop {
            interval.tick().await;
            cleanup_state
                .lobby
                .cleanup_stale_rooms(Duration::from_secs(300), Duration::from_secs(600));
        }
    });

    let cors_origin = match args.cors_origin.as_str() {
        "" | "none" => None,
        origin => Some(
            origin
                .parse::<HeaderValue>()
                .expect("invalid --cors-origin value"),
        ),
    };

    let app = build_app(app_state.clone(), cors_origin);

    if !args.admin_addr.is_empty() {
        match tokio::net::TcpListener::bind(&args.admin_addr).await {
            Ok(admin_listener) => {
                tracing::info!("Admin listener on {}", args.admin_addr);
                let admin = sorry_server::admin::admin_router(app_state.clone());
                tokio::spawn(async move {
                    if let Err(e) = axum::serve(admin_listener, admin).await {
                        tracing::error!("Admin listener failed: {e}");
                    }
                });
            }
            Err(e) => tracing::error!("Failed to bind admin listener {}: {e}", args.admin_addr),
        }
    }

    let addr = format!("0.0.0.0:{}", args.port);
    tracing::info!("Starting sorry-server on {addr}");

    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("Failed to bind");

    let shutdown_state = app_state.clone();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        tracing::info!("Shutdown requested; closing connections (games will resume on restart)");
        let _ = shutdown_state.shutdown.send(true);
        if let Some(a) = &shutdown_state.lobby.accounts
            && let Err(e) = a.client.store().record_shutdown(unix_now()).await
        {
            tracing::warn!("Could not record shutdown: {e}");
        }
        tokio::spawn(async {
            tokio::time::sleep(SHUTDOWN_GRACE).await;
            tracing::warn!("Connections still open after grace period; exiting");
            std::process::exit(0);
        });
    })
    .await
    .expect("Server error");
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

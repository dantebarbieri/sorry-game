//! Container-local admin listener (accounts design §8.5, "quiesce barrier").
//!
//! Bound to `127.0.0.1:9090` inside the container — never published — and
//! driven by the deploy script through `docker exec <svc> game-admin …`.
//!
//! - `POST /admin/quiesce {"ttl_secs": N}` (N ≤ 120, default 120) takes the
//!   store write lock, so it returns only after any in-flight commit. Until
//!   release, room creation gets 503 `updating` and every action commit
//!   (human, bot, timeout) is refused with `paused`; timers freeze.
//! - `POST /admin/release` lifts it and credits the pause to every timer.
//! - `POST /admin/drain {"on": bool}` stops (or resumes) room creation —
//!   lobby and matchmaking `CreateRoom` get `updating` — while live games
//!   play on. The old server is drained before a deploy's cutover.
//! - `GET /admin/status` reports the current state.
//!
//! The TTL releases automatically, so a dead deploy script can't freeze games.

use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::store::MAX_QUIESCE_SECS;

/// Default admin listener address.
pub const DEFAULT_ADMIN_ADDR: &str = "127.0.0.1:9090";

#[derive(Debug, Default, Deserialize)]
pub struct QuiesceRequest {
    #[serde(default)]
    pub ttl_secs: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdminStatus {
    pub paused: bool,
    /// `game-admin drain on` is in effect (no new rooms).
    #[serde(default)]
    pub draining: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    /// Time left before the TTL auto-release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_ms: Option<u64>,
    /// For `release`: how long games were paused (credited to timers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_ms: Option<u64>,
}

pub fn admin_router(state: AppState) -> Router {
    Router::new()
        .route("/admin/quiesce", post(quiesce_handler))
        .route("/admin/release", post(release_handler))
        .route("/admin/drain", post(drain_handler))
        .route("/admin/status", get(status_handler))
        .with_state(state)
}

/// Quiesce the server for at most `ttl` (capped at 120 s). Returns once any
/// in-flight commit has finished. Schedules the automatic release.
pub async fn quiesce(state: &AppState, ttl: Duration) -> AdminStatus {
    let store = state.lobby.store.clone();
    let q = tokio::task::spawn_blocking(move || store.quiesce(ttl))
        .await
        .expect("quiesce task");
    tracing::warn!(
        generation = q.generation,
        ttl_ms = q.until.saturating_duration_since(q.since).as_millis() as u64,
        "Server quiesced for deploy"
    );
    let release_state = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep_until(q.until.into()).await;
        if let Some(paused) = release_state
            .lobby
            .release_quiesce(Some(q.generation))
            .await
        {
            tracing::warn!(
                paused_ms = paused.as_millis() as u64,
                "Quiesce TTL expired; released automatically"
            );
        }
    });
    status(state)
}

/// Lift any quiesce and credit the pause to every room's timers.
pub async fn release(state: &AppState) -> AdminStatus {
    let paused = state.lobby.release_quiesce(None).await;
    if let Some(p) = paused {
        tracing::info!(paused_ms = p.as_millis() as u64, "Quiesce released");
    }
    AdminStatus {
        paused_ms: paused.map(|p| p.as_millis() as u64),
        ..status(state)
    }
}

#[derive(Debug, Deserialize)]
pub struct DrainRequest {
    pub on: bool,
}

/// Turn the drain on or off (no new rooms while on).
pub fn drain(state: &AppState, on: bool) -> AdminStatus {
    if state.lobby.is_draining() != on {
        tracing::warn!(on, "Drain {}", if on { "enabled" } else { "lifted" });
    }
    state.lobby.set_draining(on);
    status(state)
}

pub fn status(state: &AppState) -> AdminStatus {
    let draining = state.lobby.is_draining();
    match state.lobby.store.quiesced() {
        Some(q) => AdminStatus {
            paused: true,
            draining,
            generation: Some(q.generation),
            remaining_ms: Some(
                q.until
                    .saturating_duration_since(std::time::Instant::now())
                    .as_millis() as u64,
            ),
            paused_ms: None,
        },
        None => AdminStatus {
            paused: false,
            draining,
            generation: None,
            remaining_ms: None,
            paused_ms: None,
        },
    }
}

async fn quiesce_handler(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<AdminStatus>, (StatusCode, String)> {
    let req: QuiesceRequest = if body.iter().all(u8::is_ascii_whitespace) {
        QuiesceRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?
    };
    let ttl_secs = req.ttl_secs.unwrap_or(MAX_QUIESCE_SECS);
    if ttl_secs == 0 || ttl_secs > MAX_QUIESCE_SECS {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("ttl_secs must be 1..={MAX_QUIESCE_SECS}"),
        ));
    }
    Ok(Json(quiesce(&state, Duration::from_secs(ttl_secs)).await))
}

async fn release_handler(State(state): State<AppState>) -> Json<AdminStatus> {
    Json(release(&state).await)
}

async fn drain_handler(
    State(state): State<AppState>,
    body: Bytes,
) -> Result<Json<AdminStatus>, (StatusCode, String)> {
    let req: DrainRequest =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(drain(&state, req.on)))
}

async fn status_handler(State(state): State<AppState>) -> Json<AdminStatus> {
    Json(status(&state))
}

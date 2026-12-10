//! Optional integration with the shared accounts service (design §8).
//!
//! Enabled only when `ACCOUNTS_INTERNAL_URL` is set; otherwise the server
//! behaves exactly as before (anonymous names, no ledger, no Hello).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use game_accounts::auth::{AuthError, Player};
use game_accounts::client::AccountsClient;
use game_accounts::protocol::{
    MatchResult, MatchSource, OpenMatch, Placement, Seat, SeatOutcome, Terminal, TimeControl,
};
use uuid::Uuid;

use crate::store::LedgerMode;

/// Rated pool (§7): four-player free-for-all, Play Out variant.
pub const RATED_POOL: &str = "sorry:ffa4-playout";
pub const CASUAL_POOL: &str = "sorry:casual-playout";
/// Rules variant every ledger-reported game must use.
pub const LEDGER_RULES: &str = "PlayOut";
pub const LEDGER_SEATS: usize = 4;
/// Disconnect grace while it's the player's turn before a rated forfeit
/// (§9.3).
pub const FORFEIT_GRACE: Duration = Duration::from_secs(120);
/// Strategy that takes over a forfeited seat.
pub const TAKEOVER_STRATEGY: &str = "Greedy";

pub struct Accounts {
    pub client: AccountsClient,
    /// Browser-facing accounts origin, surfaced via `/api/meta`.
    pub public_url: String,
    /// strategy name → bot account id.
    bots: RwLock<HashMap<String, Uuid>>,
    /// Test hook: 0 = follow health, 1 = force off, 2 = force on.
    penalties_override: AtomicU8,
}

impl Accounts {
    pub fn new(client: AccountsClient, public_url: impl Into<String>) -> Self {
        Self {
            client,
            public_url: public_url.into().trim_end_matches('/').to_string(),
            bots: RwLock::new(HashMap::new()),
            penalties_override: AtomicU8::new(0),
        }
    }

    /// Connect from the environment, or `Ok(None)` when
    /// `ACCOUNTS_INTERNAL_URL` is unset.
    pub async fn from_env() -> Result<Option<Arc<Self>>, String> {
        match std::env::var("ACCOUNTS_INTERNAL_URL") {
            Ok(url) if !url.trim().is_empty() => {}
            _ => return Ok(None),
        }
        if std::env::var("STATE_DIR").is_ok_and(|d| d.trim().is_empty())
            || std::env::var("STATE_DIR").is_err()
        {
            return Err("ACCOUNTS_INTERNAL_URL requires STATE_DIR".to_string());
        }
        let public_url = std::env::var("ACCOUNTS_PUBLIC_URL")
            .map_err(|_| "ACCOUNTS_PUBLIC_URL must be set".to_string())?;
        let client = AccountsClient::from_env()
            .await
            .map_err(|e| e.to_string())?;
        let accounts = Arc::new(Self::new(client, public_url));
        accounts.reload_bots().await;
        Ok(Some(accounts))
    }

    /// Reload the bot-account map from the client's cache (which the
    /// client's background task refreshes).
    pub async fn reload_bots(&self) {
        match self.client.bots().await {
            Ok(bots) => {
                let map = bots
                    .into_iter()
                    .map(|b| (b.strategy, b.account_id))
                    .collect();
                *self.bots.write().unwrap_or_else(|p| p.into_inner()) = map;
            }
            Err(e) => tracing::warn!("could not load bot accounts: {e}"),
        }
    }

    pub fn bot_account(&self, strategy: &str) -> Option<Uuid> {
        self.bots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(strategy)
            .copied()
    }

    /// Strategy played by a bot account (reverse of [`Self::bot_account`]).
    pub fn bot_strategy(&self, account_id: Uuid) -> Option<String> {
        self.bots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|(_, id)| **id == account_id)
            .map(|(s, _)| s.clone())
    }

    pub fn verify(&self, token: &str) -> Result<Player, AuthError> {
        self.client.verify(token)
    }

    /// Penalties (forfeits) only while the accounts service is healthy
    /// (§9.1), so its outage never costs a player.
    pub fn penalties_allowed(&self) -> bool {
        match self.penalties_override.load(Ordering::Relaxed) {
            1 => false,
            2 => true,
            _ => self.client.penalties_allowed(),
        }
    }

    /// Test hook: pin [`Self::penalties_allowed`] (`None` follows health).
    #[doc(hidden)]
    pub fn override_penalties_allowed(&self, allowed: Option<bool>) {
        let v = match allowed {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        };
        self.penalties_override.store(v, Ordering::Relaxed);
    }
}

/// Parse `Authorization: Bearer <token>`.
pub fn bearer(header: Option<&str>) -> Option<&str> {
    header?
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// What the ledger needs to know about one seat when a game starts.
#[derive(Debug, Clone)]
pub struct SeatAccount {
    pub account_id: Uuid,
    pub bot: bool,
    pub guest: bool,
}

/// Decide whether a game is reported and how. `seats` is `None` for any
/// seat without an account. Rated needs exactly one full-account human
/// against bot accounts (`rated_bots`); casual needs every seat bound.
pub fn ledger_mode(
    rated_requested: bool,
    rules: &str,
    seats: &[Option<SeatAccount>],
    turn_timer_secs: Option<u64>,
) -> Result<Option<LedgerMode>, String> {
    let all_bound = seats.iter().all(Option::is_some);
    let eligible = rules == LEDGER_RULES && seats.len() == LEDGER_SEATS && all_bound;
    if !rated_requested {
        return Ok(eligible.then_some(LedgerMode::Casual));
    }
    if rules != LEDGER_RULES {
        return Err("Rated games use the Play Out rules".to_string());
    }
    if seats.len() != LEDGER_SEATS {
        return Err("Rated games need 4 players".to_string());
    }
    if turn_timer_secs.is_none() {
        return Err("Rated games need a turn timer".to_string());
    }
    let Some(seats) = seats.iter().cloned().collect::<Option<Vec<_>>>() else {
        return Err(
            "Every seat in a rated game needs an account (sign in, or use bots)".to_string(),
        );
    };
    let humans: Vec<_> = seats.iter().filter(|s| !s.bot).collect();
    if humans.len() != 1 {
        return Err("Rated games are one signed-in player against bots".to_string());
    }
    if humans[0].guest {
        return Err("Guests can't play rated games".to_string());
    }
    Ok(Some(LedgerMode::Rated))
}

pub fn open_match(
    local_ref: Uuid,
    mode: LedgerMode,
    room_code: &str,
    seats: &[SeatAccount],
    turn_timer_secs: Option<u64>,
    config: serde_json::Value,
) -> OpenMatch {
    let rated = mode == LedgerMode::Rated;
    OpenMatch {
        local_ref,
        pool: if rated { RATED_POOL } else { CASUAL_POOL }.to_string(),
        rules_version: sorry_core::RULES_REV.to_string(),
        source: if rated {
            MatchSource::RatedBots
        } else {
            MatchSource::Room
        },
        request_id: None,
        room_code: room_code.to_string(),
        seats: seats
            .iter()
            .enumerate()
            .map(|(i, s)| Seat {
                seat: i as u16,
                account_id: s.account_id,
                bot: s.bot,
            })
            .collect(),
        time_control: TimeControl::Realtime {
            turn_secs: turn_timer_secs.unwrap_or(0).min(u32::MAX as u64) as u32,
        },
        rated,
        variant: LEDGER_RULES.to_string(),
        config,
    }
}

/// Final placements (§9.3): finishers in finish order, then seats still
/// playing, then forfeiters with the earliest forfeit last. `forfeits` is
/// `(seat, at)`. A full play-out has every seat in `finish_order`.
pub fn placements(
    num_seats: usize,
    finish_order: &[usize],
    forfeits: &[(usize, i64)],
) -> Vec<Placement> {
    let forfeited: Vec<usize> = forfeits.iter().map(|(s, _)| *s).collect();
    let mut order: Vec<usize> = finish_order
        .iter()
        .copied()
        .filter(|s| !forfeited.contains(s))
        .collect();
    for seat in 0..num_seats {
        if !order.contains(&seat) && !forfeited.contains(&seat) {
            order.push(seat);
        }
    }
    let mut late_first = forfeits.to_vec();
    late_first.sort_by_key(|(seat, at)| (std::cmp::Reverse(*at), std::cmp::Reverse(*seat)));
    order.extend(late_first.into_iter().map(|(s, _)| s));
    let mut out: Vec<Placement> = order
        .into_iter()
        .enumerate()
        .map(|(i, seat)| Placement {
            seat: seat as u16,
            place: i as u16 + 1,
        })
        .collect();
    out.sort_by_key(|p| p.seat);
    out
}

pub fn result_terminal(
    placements: Vec<Placement>,
    started_at: i64,
    ended_at: i64,
    moves: u64,
) -> Terminal {
    Terminal::Result(MatchResult {
        placements,
        ended_at,
        duration_secs: ended_at.saturating_sub(started_at).max(0) as u64,
        moves,
        extra: serde_json::json!({}),
    })
}

/// Forfeits recorded in a ledger entry, as `(seat, at)`.
pub fn ledger_forfeits(outcomes: &[SeatOutcome]) -> Vec<(usize, i64)> {
    outcomes
        .iter()
        .filter(|o| o.place.is_none())
        .map(|o| (o.seat as usize, o.at))
        .collect()
}

/// Check a rated result against the shared rules the accounts service
/// ingests with (`game_ratings::results`), so a placement bug is caught
/// here rather than parked as a rejected delivery. `locked` are seats whose
/// `Finished` outcome was staged, in finish order (place = index + 1).
pub fn validate_rated_result(
    seats: &[SeatAccount],
    locked: &[usize],
    forfeits: &[(usize, i64)],
    placements: &[Placement],
) -> Result<(), String> {
    use game_ratings::results as r;
    let frozen: Vec<r::FrozenSeat> = seats
        .iter()
        .enumerate()
        .map(|(i, s)| r::FrozenSeat {
            seat: i as u16,
            account_id: s.account_id.to_string(),
            kind: match (s.bot, s.guest) {
                (true, _) => r::AccountKind::Bot,
                (false, true) => r::AccountKind::Guest,
                (false, false) => r::AccountKind::Full,
            },
        })
        .collect();
    let outcomes: Vec<r::SeatOutcome> = locked
        .iter()
        .enumerate()
        .map(|(i, seat)| r::SeatOutcome {
            seat: *seat as u16,
            outcome: r::SeatOutcomeKind::Finished { place: i + 1 },
            at: 0,
        })
        .chain(forfeits.iter().map(|(seat, at)| r::SeatOutcome {
            seat: *seat as u16,
            outcome: r::SeatOutcomeKind::Disconnect,
            at: *at,
        }))
        .collect();
    let placements: Vec<r::Placement> = placements
        .iter()
        .map(|p| r::Placement {
            seat: p.seat,
            place: p.place as usize,
        })
        .collect();
    r::validate_placements(r::Pool::SorryPlayOut, &frozen, &outcomes, &placements, false)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(p: Vec<Placement>) -> Vec<u16> {
        p.into_iter().map(|p| p.place).collect()
    }

    #[test]
    fn full_play_out_orders_by_finish() {
        assert_eq!(places(placements(4, &[2, 0, 3, 1], &[])), vec![2, 4, 1, 3]);
    }

    #[test]
    fn forfeiters_rank_last_earliest_last() {
        // Seat 0 and 1 finished; seat 3 forfeited at t=10, seat 2 at t=20.
        // The bot that took over seat 2 later "finishes" — still ranked as a
        // forfeiter.
        let p = placements(4, &[0, 1, 2, 3], &[(3, 10), (2, 20)]);
        assert_eq!(places(p), vec![1, 2, 3, 4]);
    }

    #[test]
    fn unfinished_rank_between_finishers_and_forfeiters() {
        // §9.3 abandon example: A 1st, B 2nd, C forfeits, D still playing.
        let p = placements(4, &[0, 1], &[(2, 5)]);
        assert_eq!(places(p), vec![1, 2, 4, 3]);
    }

    fn seat(bot: bool, guest: bool) -> Option<SeatAccount> {
        Some(SeatAccount {
            account_id: Uuid::new_v4(),
            bot,
            guest,
        })
    }

    #[test]
    fn ledger_mode_rules() {
        let rated = [
            seat(false, false),
            seat(true, false),
            seat(true, false),
            seat(true, false),
        ];
        assert_eq!(
            ledger_mode(true, "PlayOut", &rated, Some(60)),
            Ok(Some(LedgerMode::Rated))
        );
        assert!(ledger_mode(true, "Standard", &rated, Some(60)).is_err());
        assert!(ledger_mode(true, "PlayOut", &rated, None).is_err());
        let guest = [
            seat(false, true),
            seat(true, false),
            seat(true, false),
            seat(true, false),
        ];
        assert!(ledger_mode(true, "PlayOut", &guest, Some(60)).is_err());
        let two_humans = [
            seat(false, false),
            seat(false, false),
            seat(true, false),
            seat(true, false),
        ];
        assert!(ledger_mode(true, "PlayOut", &two_humans, Some(60)).is_err());
        assert_eq!(
            ledger_mode(false, "PlayOut", &two_humans, None),
            Ok(Some(LedgerMode::Casual))
        );
        let unbound = [
            seat(false, false),
            None,
            seat(true, false),
            seat(true, false),
        ];
        assert_eq!(ledger_mode(false, "PlayOut", &unbound, None), Ok(None));
        assert_eq!(ledger_mode(false, "Standard", &two_humans, None), Ok(None));
    }

    #[test]
    fn rated_results_pass_the_shared_validator() {
        let seats: Vec<SeatAccount> = [
            seat(false, false),
            seat(true, false),
            seat(true, false),
            seat(true, false),
        ]
        .into_iter()
        .flatten()
        .collect();
        let forfeits = [(3, 10), (2, 20)];
        let ok = placements(4, &[0, 1, 2, 3], &forfeits);
        assert!(validate_rated_result(&seats, &[0, 1], &forfeits, &ok).is_ok());
        let ok = placements(4, &[2, 0], &[]);
        assert!(validate_rated_result(&seats, &[2, 0], &[], &ok).is_ok());
        // A locked finisher can't be re-placed.
        let wrong = placements(4, &[0, 2], &[]);
        assert!(validate_rated_result(&seats, &[2, 0], &[], &wrong).is_err());
    }
}

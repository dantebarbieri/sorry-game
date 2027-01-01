//! Sorry! board game engine.
//!
//! The crate is organized around two trait objects that consumers pick at
//! runtime: `Box<dyn Rules>` (board geometry, deck, card semantics) and
//! `Box<dyn Strategy>` (how a player decides what to do). The `Game` struct
//! drives a round of play and emits a serializable `GameHistory` that is
//! sufficient to replay the game deterministically given the original seed.
//!
//! ### Hand-size convention
//!
//! `Rules::hand_size()` returns `0` for draw-and-play-immediately rule sets
//! (standard Sorry!) and `>= 1` for variants with a persistent hand. When
//! `hand_size() == 0` the engine skips `Strategy::choose_card` entirely and
//! passes the drawn card directly to `Strategy::choose_move`.

pub mod board;
pub mod card;
pub(crate) mod engine;
pub mod error;
pub mod game;
pub mod geometry;
pub mod history;
pub mod interactive;
pub mod moves;
pub mod replay_bundle;
pub mod review;
pub mod rng;
pub mod rules;
pub mod simulator;
pub mod strategies;
pub mod strategy;

pub use board::{BoardState, PawnId, PlayerId, Space, SpaceId};
pub use card::{Card, standard_deck};
pub use error::{Result, SorryError};
pub use game::Game;
pub use geometry::{BoardGeometry, PlayerLayout, SlideLayout, SpaceLayout};
pub use history::{Action, GameHistory, RULES_REV, RngMode, TurnRecord};
pub use interactive::{
    ActionNeeded, InteractiveGame, InteractiveGameState, PlayerAction, PlayerView,
};
pub use moves::{BumpEvent, Move, SlideEvent, SplitLeg, apply_move, legal_moves};
pub use replay_bundle::{
    REPLAY_FORMAT, ReplayBundle, ReplayHeader, ReplayMeta, ReplayOutcome, ReplaySeat, ReplayStep,
    build_replay_bundle,
};
pub use rng::{strategy_rng, strategy_seed};
pub use rules::{MAX_HAND_SIZE, Rules, RulesName, SlidePath, StandardRules};
pub use simulator::{AggregateStats, GameStats, Simulator, SimulatorConfig};
pub use strategies::{
    GrandmasterStrategy, GreedyStrategy, LoserStrategy, NotSorryStrategy, RandomStrategy,
    ReverseStrategy, SidekickStrategy, SurvivorStrategy, TeleporterStrategy,
};
pub use strategy::{Complexity, Strategy, StrategyDescription, StrategyView};

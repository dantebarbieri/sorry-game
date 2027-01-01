pub mod greedy;
pub mod loser;
pub mod not_sorry;
pub mod random;
pub mod reverse;
pub mod sidekick;
pub mod survivor;
pub mod teleporter;
pub mod util;

pub use greedy::GreedyStrategy;
pub use loser::LoserStrategy;
pub use not_sorry::NotSorryStrategy;
pub use random::RandomStrategy;
pub use reverse::ReverseStrategy;
pub use sidekick::SidekickStrategy;
pub use survivor::SurvivorStrategy;
pub use teleporter::TeleporterStrategy;
mod grandmaster;
pub use grandmaster::GrandmasterStrategy;

pub fn validate_table(name: &str, players: usize, rules: &str) -> crate::Result<()> {
    if name == "Grandmaster" && (!(2..=4).contains(&players) || rules != "Standard") {
        return Err(crate::SorryError::InvalidMove(
            "Grandmaster requires 2–4 players, Standard rules and no hand".into(),
        ));
    }
    Ok(())
}

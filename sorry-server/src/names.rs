//! Friendly names for bots. Mirrors `frontend/src/lib/play/bot-names.ts`,
//! which names the bots in games played in the browser.

/// More names than a table has seats, so one is always free.
pub const BOT_NAMES: [&str; 16] = [
    "Mia", "Leo", "Zoe", "Max", "Eva", "Sam", "Ivy", "Kai", "Ben", "Ana", "Theo", "Nia", "Finn",
    "Lily", "Omar", "Ruby",
];

/// Whether two players would look like they have the same name.
pub fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The first bot name nobody in `taken` has.
pub fn free_name(taken: &[&str]) -> &'static str {
    BOT_NAMES
        .into_iter()
        .find(|name| !taken.iter().any(|t| same_name(t, name)))
        .expect("more bot names than seats")
}

/// Names for the `count` bots of a browser game, in seat order. Only the bot
/// that shares the player's name gets a different one, so the rest match what
/// the player saw even if they signed in after the game.
pub fn local_bot_names(count: usize, player: &str) -> Vec<&'static str> {
    let mut names = BOT_NAMES[..count].to_vec();
    if let Some(i) = names.iter().position(|n| same_name(n, player)) {
        names[i] = free_name(&names);
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_name_follows_the_pool_and_ignores_case() {
        assert_eq!(free_name(&[]), "Mia");
        assert_eq!(free_name(&[" mia ", "LEO"]), "Zoe");
    }

    #[test]
    fn local_bots_avoid_the_player() {
        assert_eq!(local_bot_names(3, "Alice"), ["Mia", "Leo", "Zoe"]);
        assert_eq!(local_bot_names(3, "leo"), ["Mia", "Max", "Zoe"]);
    }
}

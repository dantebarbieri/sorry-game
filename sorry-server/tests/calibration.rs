//! Guards the committed bot calibration (design §7.6). If this fails after a
//! `RULES_REV` or engine-build change, rerun
//! `cargo run --release -p sorry-server --bin sorry-calibrate` (see
//! docs/calibration.md) and commit the new `calibration.json` and `bots.json`.

use serde_json::Value;

const CALIBRATION: &str = include_str!("../../calibration.json");
const BOTS: &str = include_str!("../../bots.json");

#[test]
fn committed_calibration_passes_import_gates_for_this_build() {
    let file = game_ratings::calibrate::import_json(
        CALIBRATION,
        &sorry_server::store::engine_build(),
        &sorry_core::RULES_REV.to_string(),
    )
    .expect("calibration.json is stale or fails its acceptance gates");
    assert_eq!(file.pool, sorry_server::accounts::RATED_POOL);
    assert_eq!(file.spec.parameters[file.spec.anchor].id, "Greedy");
}

#[test]
fn bot_manifest_ratings_match_calibration() {
    let file: game_ratings::calibrate::CalibrationFile = serde_json::from_str(CALIBRATION).unwrap();
    let manifest: Value = serde_json::from_str(BOTS).unwrap();
    let bots = manifest["bots"].as_array().unwrap();
    for e in &file.fit.estimates {
        let bot = bots
            .iter()
            .find(|b| b["strategy"] == e.id.as_str())
            .unwrap_or_else(|| panic!("{} missing from bots.json", e.id));
        let r = &bot["ratings"][file.pool.as_str()];
        assert!(
            (r["mu"].as_f64().unwrap() - e.latent).abs() < 1e-3,
            "{}",
            e.id
        );
        assert!((r["sigma"].as_f64().unwrap() - e.fixed_uncertainty).abs() < 1e-3);
        assert_eq!(
            r["display"].as_f64().unwrap(),
            (1500.0 + 40.0 * (e.latent - 25.0)).round()
        );
    }
    for id in &file.excluded_strategies {
        assert!(
            bots.iter().all(|b| b["strategy"] != id.as_str()),
            "excluded strategy {id} must not get a bot account"
        );
    }
}

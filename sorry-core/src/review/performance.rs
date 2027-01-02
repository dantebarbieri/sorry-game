//! One-game performance only. See docs/calibration.md for the simulation design.
use super::Review;
use serde::Deserialize;
use std::sync::LazyLock;

type Features = [f64; 21];

impl Review {
    /// Identical inputs in the calibration example and in public replays.
    pub fn features(&self) -> Option<Features> {
        if self.choices.len() < 12 {
            return None;
        }
        let mut totals = [0.; 21];
        for choice in &self.choices {
            let p = &choice.played;
            let a = &choice.alternative;
            let progress = a.progress - p.progress;
            let setback = a.setback - p.setback;
            let bonus = a.bonus - p.bonus;
            // Even a tied best move may have a much weaker displayed alternative.
            let loss = f64::from((a.score() - p.score()).max(0)) / 4.;
            let capped = loss.min(25.);
            let values = [
                f64::from(!choice.best),
                loss.min(50.),
                loss.min(8.),
                f64::from(progress.clamp(0, 50)),
                f64::from(setback.clamp(0, 100)) / 4.,
                f64::from(bonus.clamp(0, 8)),
                f64::from((-p.progress).clamp(0, 40)),
                f64::from((-p.setback).clamp(0, 40)),
                f64::from(p.progress > 0),
                f64::from(p.progress < 0),
                f64::from(p.setback > 0),
                f64::from(p.setback < 0),
                f64::from(p.bonus == 8),
                f64::from(progress > 0),
                f64::from(setback > 0),
                f64::from(bonus > 0),
                capped * f64::from(progress > 0),
                capped * f64::from(setback > 0),
                capped * f64::from(bonus > 0),
                capped * f64::from(p.progress < 0),
                capped * f64::from(p.setback < 0),
            ];
            for (sum, v) in totals.iter_mut().zip(values) {
                *sum += v;
            }
        }
        Some(totals.map(|sum| (sum / self.choices.len() as f64).ln_1p()))
    }
}

#[derive(Deserialize)]
struct Profile {
    rating: f64,
    mean: Features,
    variance: Features,
}

#[derive(Deserialize)]
struct Fit {
    limit: f64,
    radius: i32,
    profiles: Vec<Profile>,
}

static FITS: LazyLock<Vec<Fit>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("performance.json")).expect("review calibration")
});

pub(super) fn estimate(row: usize, x: Features) -> Option<[i32; 3]> {
    let fit = FITS.get(row)?;
    let (mut mass, mut sum) = (0., 0.);
    let mut nearest = f64::INFINITY;
    for profile in &fit.profiles {
        let (mut distance, mut volume) = (0., 0.);
        for ((value, mean), variance) in x.into_iter().zip(profile.mean).zip(profile.variance) {
            distance += (value - mean).powi(2) / variance;
            volume += variance.ln();
        }
        nearest = nearest.min(distance);
        // Several measures describe the same play. Temper their joint weight.
        let weight = (-0.23 * distance - 0.20 * volume).exp();
        mass += weight;
        sum += weight * profile.rating;
    }
    if nearest > fit.limit || mass <= 0. {
        return None;
    }
    let rating = (sum / mass).round() as i32;
    Some([rating, rating - fit.radius, rating + fit.radius])
}

#[test]
fn every_variant_has_supported_profiles_and_rejects_outliers() {
    assert_eq!(FITS.len(), 36);
    for (row, fit) in FITS.iter().enumerate() {
        assert_eq!(fit.profiles.len(), 11);
        assert_eq!(fit.profiles[0].rating, 1500.);
        for p in &fit.profiles {
            assert!(p.variance.iter().all(|v| *v > 0.));
            let [rating, lo, hi] = estimate(row, p.mean).unwrap();
            assert_eq!((rating - lo, hi - rating), (fit.radius, fit.radius));
        }
        assert!(estimate(row, [100.; 21]).is_none());
    }
}

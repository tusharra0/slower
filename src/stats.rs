//! Median, spread, and the rule that decides whether two commits differ.

use serde::Serialize;

/// How long the command takes at one commit, in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Level {
    pub median: f64,
    /// Median absolute deviation of the runs.
    pub mad: f64,
    pub fastest: f64,
}

impl Level {
    /// `None` when there are no samples.
    pub fn from_samples(samples: &[f64]) -> Option<Level> {
        let median = median(samples)?;
        let deviations: Vec<f64> = samples.iter().map(|s| (s - median).abs()).collect();
        Some(Level {
            median,
            mad: self::median(&deviations)?,
            fastest: samples.iter().copied().fold(f64::INFINITY, f64::min),
        })
    }
}

pub fn median(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    Some(if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    })
}

/// Relative change from `before` to `after`: 0.42 means 42% slower.
pub fn change(before: Level, after: Level) -> f64 {
    if before.median > 0.0 {
        (after.median - before.median) / before.median
    } else {
        0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Same,
    Slower,
    Faster,
    /// The change is over the threshold but too close to the noise to trust.
    Noisy,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Rule {
    /// Relative change that counts as a jump, e.g. 0.10.
    pub threshold: f64,
    /// The change must also exceed this many times the noise.
    pub noise_factor: f64,
}

/// Process start-up alone varies by about this much, so never assume less.
const NOISE_FLOOR_SECS: f64 = 0.001;
/// Likewise for longer commands, relative to their run time.
const NOISE_FLOOR_RATIO: f64 = 0.01;
/// How much of the change in the median the fastest run must show as well.
const FASTEST_SHARE: f64 = 0.5;

impl Rule {
    /// The smallest difference, in seconds, that clears the noise.
    pub fn noise_limit(&self, a: Level, b: Level) -> f64 {
        let floor = NOISE_FLOOR_SECS.max(NOISE_FLOOR_RATIO * a.median.min(b.median));
        self.noise_factor * a.mad.max(b.mad).max(floor)
    }

    /// Rises and drops are judged the same way: the difference is compared
    /// with the faster of the two, so a drop that exactly undoes a jump is
    /// always seen as a jump too.
    ///
    /// Other load on the machine only ever makes runs slower. If it lasts for
    /// most runs at one commit, the median moves and the spread stays small,
    /// but the fastest run still shows the true speed. So that has to move too.
    pub fn compare(&self, before: Level, after: Level) -> Verdict {
        let diff = (after.median - before.median).abs();
        if diff <= self.threshold * before.median.min(after.median) {
            Verdict::Same
        } else if diff <= self.noise_limit(before, after)
            || (after.fastest - before.fastest) * (after.median - before.median).signum()
                < FASTEST_SHARE * diff
        {
            Verdict::Noisy
        } else if after.median > before.median {
            Verdict::Slower
        } else {
            Verdict::Faster
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: Rule = Rule {
        threshold: 0.10,
        noise_factor: 3.0,
    };

    fn level(median: f64, mad: f64) -> Level {
        Level {
            median,
            mad,
            fastest: median - mad,
        }
    }

    #[test]
    fn median_of_odd_even_and_empty() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&[7.0]), Some(7.0));
        assert_eq!(median(&[]), None);
    }

    #[test]
    fn mad_ignores_a_single_outlier() {
        // Median 3; deviations 2, 1, 0, 1, 97; their median is 1.
        let l = Level::from_samples(&[1.0, 2.0, 3.0, 4.0, 100.0]).unwrap();
        assert_eq!((l.median, l.mad, l.fastest), (3.0, 1.0, 1.0));
        assert_eq!(Level::from_samples(&[5.0]).unwrap(), level(5.0, 0.0));
        assert_eq!(Level::from_samples(&[]), None);
    }

    #[test]
    fn change_is_relative_to_before() {
        assert!((change(level(0.2, 0.0), level(0.6, 0.0)) - 2.0).abs() < 1e-9);
        assert!((change(level(0.6, 0.0), level(0.3, 0.0)) + 0.5).abs() < 1e-9);
    }

    #[test]
    fn needs_both_threshold_and_noise() {
        let base = level(1.0, 0.01);
        assert_eq!(RULE.compare(base, level(1.09, 0.01)), Verdict::Same);
        assert_eq!(RULE.compare(base, level(1.20, 0.01)), Verdict::Slower);
        // 20% slower, but 3 x 0.08 = 0.24 is more than the 0.20 difference.
        assert_eq!(RULE.compare(base, level(1.20, 0.08)), Verdict::Noisy);
    }

    #[test]
    fn slow_spells_do_not_look_like_a_jump() {
        // Four of five runs hit by the same load: calm spread, wrong median.
        let quiet = Level::from_samples(&[0.054, 0.055, 0.054, 0.056, 0.055]).unwrap();
        let loaded = Level::from_samples(&[0.077, 0.078, 0.055, 0.077, 0.076]).unwrap();
        assert!(loaded.mad < 0.002);
        assert_eq!(RULE.compare(quiet, loaded), Verdict::Noisy);
        assert_eq!(RULE.compare(loaded, quiet), Verdict::Noisy);
    }

    #[test]
    fn a_drop_mirrors_a_rise() {
        let (a, b) = (level(1.0, 0.0), level(1.105, 0.0));
        assert_eq!(RULE.compare(a, b), Verdict::Slower);
        assert_eq!(RULE.compare(b, a), Verdict::Faster);
    }

    #[test]
    fn very_short_commands_need_more_than_start_up_jitter() {
        // +40%, but only 2 ms.
        assert_eq!(
            RULE.compare(level(0.005, 0.0), level(0.007, 0.0)),
            Verdict::Noisy
        );
    }
}

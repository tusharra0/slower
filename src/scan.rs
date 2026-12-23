//! Decides which commits to measure and where the time jumped.
//!
//! This module knows nothing about git or processes. It works on positions
//! `0..n` in a chain of commits, oldest first, and asks a [`Probe`] for
//! timings, so the search can be tested on made-up series.

use std::collections::BTreeSet;

use anyhow::Result;
use serde::Serialize;

use crate::stats::{Level, Rule, Verdict};

pub trait Probe {
    /// Measures a commit, or returns the earlier result if it already was.
    /// `None` means the command could not be measured there.
    fn measure(&mut self, index: usize, why: String) -> Result<Option<Level>>;

    /// Adds a second round of runs to a commit that was already measured.
    fn measure_again(&mut self, index: usize, why: String) -> Result<Option<Level>>;

    /// The current result, without running anything.
    fn level(&self, index: usize) -> Option<Level>;

    /// A name for the commit, for use in explanations.
    fn name(&self, index: usize) -> String;

    /// Tells what the next measurements are for, to show as progress.
    fn begin(&mut self, _phase: Phase) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The first pass over `total` commits.
    Checking { total: usize },
    /// Looking for the commit behind a jump. Takes as long as it takes.
    Narrowing,
    /// Measuring `total` commits again.
    Confirming { total: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The time jumped between two neighbouring measurable commits.
    Step,
    /// The time changed across the interval, but no single commit accounts
    /// for it.
    Gradual,
    /// Something seemed to change, but not clearly enough to name a commit.
    Uncertain,
}

/// A change somewhere in `from + 1 ..= to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Finding {
    pub kind: Kind,
    pub from: usize,
    pub to: usize,
    pub before: Level,
    pub after: Level,
}

impl Finding {
    pub fn is_slowdown(&self) -> bool {
        self.after.median > self.before.median
    }
}

/// What became of a slowdown by the newest commit. `by` indexes the findings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    StillSlow,
    PartlyFixed { by: usize },
    Fixed { by: Option<usize> },
}

/// Too many commits failed for the timeline to mean anything.
#[derive(Debug)]
pub struct MostlyFailing {
    pub failed: usize,
    pub planned: usize,
}

impl std::fmt::Display for MostlyFailing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "stopped: the command failed at {} of the {} commits planned for the first pass, \
             so a timeline would mislead",
            self.failed, self.planned
        )
    }
}

impl std::error::Error for MostlyFailing {}

/// If this many commits in a row cannot be measured while narrowing down an
/// interval, report the interval instead of trying every commit in it.
const MAX_FAILED_TRIES: usize = 8;

/// Extra rounds of runs on both sides of a jump before it is reported.
const CONFIRM_ROUNDS: usize = 2;

/// A single commit must account for this much of a change to be named as its
/// cause when it does not pass the threshold alone.
const DOMINANT_SHARE: f64 = 0.8;

/// `samples` positions spread evenly over `0..n`, plus both ends.
pub fn coarse_positions(n: usize, samples: usize) -> Vec<usize> {
    if n <= samples.saturating_add(2) {
        return (0..n).collect();
    }
    let gaps = samples + 1;
    (0..=gaps)
        .map(|i| (i * (n - 1) + gaps / 2) / gaps)
        .collect()
}

/// Looks for jumps in a chain of `n` commits.
///
/// With `stop_if_failing`, gives up with [`MostlyFailing`] once more than half
/// of the first pass is known to fail, or too little is left to compare.
pub fn scan(
    n: usize,
    samples: usize,
    rule: Rule,
    stop_if_failing: bool,
    probe: &mut dyn Probe,
) -> Result<Vec<Finding>> {
    let coarse = coarse_positions(n, samples);
    let mut failed = 0;
    probe.begin(Phase::Checking {
        total: coarse.len(),
    });
    for (i, &at) in coarse.iter().enumerate() {
        let why = if at == 0 {
            "oldest commit in the range".to_string()
        } else if at == n - 1 {
            "newest commit in the range".to_string()
        } else {
            format!("first pass, {} of {}", i + 1, coarse.len())
        };
        if probe.measure(at, why)?.is_none() {
            failed += 1;
            let too_many = failed * 2 > coarse.len() || coarse.len() - failed < 2;
            if stop_if_failing && too_many {
                return Err(MostlyFailing {
                    failed,
                    planned: coarse.len(),
                }
                .into());
            }
        }
    }

    let measured: Vec<usize> = coarse
        .into_iter()
        .filter(|&i| probe.level(i).is_some())
        .collect();
    probe.begin(Phase::Narrowing);
    let mut search = Search {
        rule,
        probe,
        repeated: BTreeSet::new(),
        candidates: Vec::new(),
    };
    for pair in measured.windows(2) {
        search.interval(pair[0], pair[1])?;
    }
    let mut findings = search.confirm()?;

    // Many small steps can add up without any interval passing the threshold.
    let known = findings
        .iter()
        .any(|f| f.kind != Kind::Uncertain && f.is_slowdown());
    if let (false, Some(&first), Some(&last)) = (known, measured.first(), measured.last()) {
        findings.extend(creep(first, last, rule, probe)?);
    }
    Ok(findings)
}

/// Compares the two ends of the range, confirming a slowdown like any other.
fn creep(first: usize, last: usize, rule: Rule, probe: &mut dyn Probe) -> Result<Option<Finding>> {
    for round in 0..=CONFIRM_ROUNDS {
        let (Some(before), Some(after)) = (probe.level(first), probe.level(last)) else {
            break;
        };
        if rule.compare(before, after) != Verdict::Slower {
            break;
        }
        if round == CONFIRM_ROUNDS {
            return Ok(Some(Finding {
                kind: Kind::Gradual,
                from: first,
                to: last,
                before,
                after,
            }));
        }
        probe.begin(Phase::Confirming { total: 2 });
        for index in [last, first] {
            let why = "confirming a slowdown over the whole range".to_string();
            probe.measure_again(index, why)?;
        }
    }
    Ok(None)
}

/// A pair of neighbours that seems to hold a jump, before confirmation.
struct Candidate {
    from: usize,
    to: usize,
    /// The narrowest interval that passed the jump rule on its own.
    outer: (usize, usize),
}

struct Search<'a> {
    rule: Rule,
    probe: &'a mut dyn Probe,
    /// Commits measured again because a comparison was too noisy.
    repeated: BTreeSet<usize>,
    candidates: Vec<Candidate>,
}

impl Search<'_> {
    fn compare(&self, a: usize, b: usize) -> Verdict {
        match (self.probe.level(a), self.probe.level(b)) {
            (Some(a), Some(b)) => self.rule.compare(a, b),
            _ => Verdict::Same,
        }
    }

    fn delta(&self, a: usize, b: usize) -> f64 {
        match (self.probe.level(a), self.probe.level(b)) {
            (Some(a), Some(b)) => b.median - a.median,
            _ => 0.0,
        }
    }

    fn repeat(&mut self, index: usize, why: String) -> Result<()> {
        if self.repeated.insert(index) {
            self.probe.measure_again(index, why)?;
        }
        Ok(())
    }

    fn interval(&mut self, a: usize, b: usize) -> Result<()> {
        if self.compare(a, b) == Verdict::Noisy {
            let why = format!(
                "repeated: {} -> {} is too noisy to judge",
                self.probe.name(a),
                self.probe.name(b)
            );
            self.repeat(a, why.clone())?;
            self.repeat(b, why)?;
        }
        match self.compare(a, b) {
            Verdict::Same => Ok(()),
            Verdict::Slower | Verdict::Faster => self.narrow(a, b, (a, b)),
            Verdict::Noisy => {
                self.candidates.push(Candidate {
                    from: a,
                    to: b,
                    outer: (a, b),
                });
                Ok(())
            }
        }
    }

    /// Halves `a..b` until the change sits between two neighbours. Both halves
    /// are followed if both contain a jump.
    fn narrow(&mut self, a: usize, b: usize, outer: (usize, usize)) -> Result<()> {
        let Some(mid) = self.measurable_between(a, b)? else {
            self.candidates.push(Candidate {
                from: a,
                to: b,
                outer,
            });
            return Ok(());
        };
        let mut followed = false;
        for (x, y) in [(a, mid), (mid, b)] {
            if matches!(self.compare(x, y), Verdict::Slower | Verdict::Faster) {
                self.narrow(x, y, (x, y))?;
                followed = true;
            }
        }
        if !followed {
            // Neither half passes alone: follow the one that moved more.
            let sign = self.delta(a, b).signum();
            if self.delta(a, mid) * sign >= self.delta(mid, b) * sign {
                self.narrow(a, mid, outer)?;
            } else {
                self.narrow(mid, b, outer)?;
            }
        }
        Ok(())
    }

    /// Measures a commit strictly between `a` and `b`, the middle one if it
    /// works. `None` if there is none, or none that can be measured.
    fn measurable_between(&mut self, a: usize, b: usize) -> Result<Option<usize>> {
        let why = format!(
            "narrowing down {} -> {}",
            self.probe.name(a),
            self.probe.name(b)
        );
        for mid in halving_order(a, b).into_iter().take(MAX_FAILED_TRIES) {
            if self.probe.measure(mid, why.clone())?.is_some() {
                return Ok(Some(mid));
            }
        }
        Ok(None)
    }

    /// Measures both sides of every candidate again, [`CONFIRM_ROUNDS`] times
    /// or until the jump is gone. The candidates were picked for looking
    /// different, so the runs that made them do so cannot also prove it. Load
    /// that hit a commit once is unlikely to hit it every time.
    fn confirm(self) -> Result<Vec<Finding>> {
        for round in 1..=CONFIRM_ROUNDS {
            let ends: BTreeSet<usize> = self
                .candidates
                .iter()
                .filter_map(|c| self.judge(c))
                .filter(|(kind, ..)| *kind != Kind::Uncertain)
                .flat_map(|(_, from, to)| [from, to])
                .collect();
            let why = format!("confirming a jump, {round} of {CONFIRM_ROUNDS}");
            // Alternate the direction, so that a machine that gets steadily
            // slower does not always favour the older commit.
            let mut ends: Vec<usize> = ends.into_iter().collect();
            if round % 2 == 0 {
                ends.reverse();
            }
            self.probe.begin(Phase::Confirming { total: ends.len() });
            for index in ends {
                self.probe.measure_again(index, why.clone())?;
            }
        }

        let mut findings: Vec<Finding> = Vec::new();
        for c in &self.candidates {
            let Some((kind, from, to)) = self.judge(c) else {
                continue;
            };
            let (Some(before), Some(after)) = (self.probe.level(from), self.probe.level(to)) else {
                continue;
            };
            let finding = Finding {
                kind,
                from,
                to,
                before,
                after,
            };
            if !findings.contains(&finding) {
                findings.push(finding);
            }
        }
        findings.sort_by_key(|f| (f.from, f.to));
        Ok(findings)
    }

    /// What a candidate turned out to be with all its runs in. `None` if the
    /// change is gone.
    fn judge(&self, c: &Candidate) -> Option<(Kind, usize, usize)> {
        let (a, b) = (self.probe.level(c.from)?, self.probe.level(c.to)?);
        let whole = self.delta(c.outer.0, c.outer.1);
        let step = self.delta(c.from, c.to);
        let same_direction = step * whole > 0.0;
        match self.rule.compare(a, b) {
            Verdict::Slower | Verdict::Faster if same_direction => Some((Kind::Step, c.from, c.to)),
            Verdict::Same => {
                let outer = self.compare(c.outer.0, c.outer.1);
                if !matches!(outer, Verdict::Slower | Verdict::Faster) {
                    return None;
                }
                let clear = step.abs() > self.rule.noise_limit(a, b);
                if same_direction && clear && step.abs() >= DOMINANT_SHARE * whole.abs() {
                    Some((Kind::Step, c.from, c.to))
                } else {
                    Some((Kind::Gradual, c.outer.0, c.outer.1))
                }
            }
            _ => Some((Kind::Uncertain, c.from, c.to)),
        }
    }
}

/// Positions strictly between `a` and `b`: the middle, then the quarters, then
/// the eighths. When a block of commits fails this gets out of it quickly.
fn halving_order(a: usize, b: usize) -> Vec<usize> {
    let mut order = Vec::new();
    let mut gaps = std::collections::VecDeque::from([(a, b)]);
    while let Some((lo, hi)) = gaps.pop_front() {
        if hi - lo < 2 {
            continue;
        }
        let mid = lo + (hi - lo) / 2;
        order.push(mid);
        gaps.push_back((lo, mid));
        gaps.push_back((mid, hi));
    }
    order
}

/// Whether the slowdown `findings[which]` is still there at `newest`.
pub fn fate(findings: &[Finding], which: usize, newest: Level, rule: Rule) -> Fate {
    let slow = findings[which];
    let mut partly = None;
    for (i, f) in findings.iter().enumerate() {
        if f.from < slow.to || f.is_slowdown() || f.kind == Kind::Uncertain {
            continue;
        }
        if rule.compare(slow.before, f.after) != Verdict::Slower {
            return Fate::Fixed { by: Some(i) };
        }
        if rule.compare(f.after, slow.after) == Verdict::Slower {
            partly = Some(i);
        }
    }
    match partly {
        Some(by) => Fate::PartlyFixed { by },
        None if rule.compare(slow.before, newest) == Verdict::Same => Fate::Fixed { by: None },
        None => Fate::StillSlow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: Rule = Rule {
        threshold: 0.10,
        noise_factor: 3.0,
    };

    /// A history whose timings are known. `noise` is relative; each round of
    /// runs draws three new samples.
    struct Fake {
        truth: Vec<Option<f64>>,
        noise: f64,
        seed: u64,
        samples: Vec<Vec<f64>>,
        /// Chance that a round falls in a spell of load, in which three of
        /// four runs take 40% longer.
        spells: f64,
        /// Extra seconds during the first round only, as from a load burst.
        burst: Option<(usize, f64)>,
    }

    impl Fake {
        fn new(truth: impl IntoIterator<Item = f64>) -> Self {
            let truth: Vec<Option<f64>> = truth.into_iter().map(Some).collect();
            Fake {
                samples: vec![Vec::new(); truth.len()],
                truth,
                noise: 0.0,
                seed: 1,
                spells: 0.0,
                burst: None,
            }
        }

        fn random(&mut self) -> f64 {
            // xorshift, scaled to -1..1
            self.seed ^= self.seed << 13;
            self.seed ^= self.seed >> 7;
            self.seed ^= self.seed << 17;
            (self.seed % 20_001) as f64 / 10_000.0 - 1.0
        }

        fn round(&mut self, i: usize) {
            let Some(truth) = self.truth[i] else { return };
            let extra = match self.burst {
                Some((at, secs)) if at == i && self.samples[i].is_empty() => secs,
                _ => 0.0,
            };
            let spell = (self.random() + 1.0) / 2.0 < self.spells;
            for _ in 0..3 {
                let r = self.random();
                let load = if spell && self.random() < 0.5 {
                    1.4
                } else {
                    1.0
                };
                self.samples[i].push(truth * load * (1.0 + self.noise * r) + extra);
            }
        }

        fn run(&mut self, samples: usize) -> Vec<Finding> {
            scan(self.truth.len(), samples, RULE, true, self).unwrap()
        }

        fn measured(&self) -> usize {
            self.samples.iter().filter(|s| !s.is_empty()).count()
        }
    }

    impl Probe for Fake {
        fn measure(&mut self, i: usize, _: String) -> Result<Option<Level>> {
            if self.samples[i].is_empty() {
                self.round(i);
            }
            Ok(self.level(i))
        }
        fn measure_again(&mut self, i: usize, _: String) -> Result<Option<Level>> {
            self.round(i);
            Ok(self.level(i))
        }
        fn level(&self, i: usize) -> Option<Level> {
            Level::from_samples(&self.samples[i])
        }
        fn name(&self, i: usize) -> String {
            i.to_string()
        }
    }

    fn steps(findings: &[Finding]) -> Vec<(usize, bool)> {
        assert!(
            findings.iter().all(|f| f.kind == Kind::Step),
            "{findings:?}"
        );
        findings.iter().map(|f| (f.to, f.is_slowdown())).collect()
    }

    fn series(parts: &[(usize, f64)]) -> Vec<f64> {
        parts
            .iter()
            .flat_map(|&(n, secs)| std::iter::repeat_n(secs, n))
            .collect()
    }

    #[test]
    fn coarse_positions_cover_both_ends() {
        assert_eq!(coarse_positions(1, 12), [0]);
        assert_eq!(coarse_positions(5, 12), [0, 1, 2, 3, 4]);
        assert_eq!(coarse_positions(101, 3), [0, 25, 50, 75, 100]);
        assert_eq!(coarse_positions(50, 0), [0, 49]);
        for n in 1..200 {
            for samples in 0..20 {
                let p = coarse_positions(n, samples);
                assert_eq!((p[0], *p.last().unwrap()), (0, n - 1));
                assert!(p.windows(2).all(|w| w[0] < w[1]), "{n} {samples}: {p:?}");
                assert_eq!(p.len(), n.min(samples + 2));
            }
        }
    }

    #[test]
    fn halving_order_visits_everything_once() {
        assert_eq!(halving_order(0, 8), [4, 2, 6, 1, 3, 5, 7]);
        assert!(halving_order(3, 4).is_empty());
    }

    #[test]
    fn flat_series_has_no_jump() {
        assert_eq!(Fake::new(series(&[(80, 1.0)])).run(12), []);
    }

    #[test]
    fn one_jump_is_pinned_wherever_it_is() {
        for at in 1..80 {
            let mut fake = Fake::new(series(&[(at, 1.0), (80 - at, 1.5)]));
            assert_eq!(steps(&fake.run(12)), [(at, true)]);
            assert!(fake.measured() < 20, "measured {}", fake.measured());
        }
    }

    #[test]
    fn two_jumps_are_both_found() {
        let mut fake = Fake::new(series(&[(20, 1.0), (30, 1.5), (30, 2.0)]));
        assert_eq!(steps(&fake.run(12)), [(20, true), (50, true)]);
    }

    #[test]
    fn two_jumps_inside_one_interval_are_both_found() {
        let mut fake = Fake::new(series(&[(30, 1.0), (10, 1.5), (40, 2.0)]));
        assert_eq!(steps(&fake.run(0)), [(30, true), (40, true)]);
    }

    #[test]
    fn a_jump_that_was_fixed_later() {
        let mut fake = Fake::new(series(&[(20, 1.0), (30, 2.0), (30, 1.0)]));
        let found = fake.run(12);
        assert_eq!(steps(&found), [(20, true), (50, false)]);
        let newest = fake.level(79).unwrap();
        assert_eq!(fate(&found, 0, newest, RULE), Fate::Fixed { by: Some(1) });
    }

    #[test]
    fn a_jump_that_was_partly_fixed() {
        let mut fake = Fake::new(series(&[(20, 0.2), (30, 0.6), (30, 0.3)]));
        let found = fake.run(12);
        let newest = fake.level(79).unwrap();
        assert_eq!(fate(&found, 0, newest, RULE), Fate::PartlyFixed { by: 1 });
    }

    #[test]
    fn a_later_fix_is_credited_to_the_jump_it_undid() {
        // 1 -> 2 stays; 2 -> 4 is undone.
        let mut fake = Fake::new(series(&[(20, 1.0), (20, 2.0), (20, 4.0), (20, 2.0)]));
        let found = fake.run(12);
        assert_eq!(steps(&found), [(20, true), (40, true), (60, false)]);
        let newest = fake.level(79).unwrap();
        assert_eq!(fate(&found, 0, newest, RULE), Fate::StillSlow);
        assert_eq!(fate(&found, 1, newest, RULE), Fate::Fixed { by: Some(2) });
    }

    #[test]
    fn noisy_flat_series_reports_no_jump() {
        for seed in 1..=300 {
            for noise in [0.02, 0.05] {
                let mut fake = Fake::new(series(&[(60, 1.0)]));
                (fake.noise, fake.seed) = (noise, seed);
                assert_eq!(fake.run(12), [], "seed {seed}, noise {noise}");
            }
        }
    }

    #[test]
    fn jump_is_pinned_through_ordinary_noise() {
        for seed in 1..=300 {
            let mut fake = Fake::new(series(&[(23, 1.0), (37, 1.4)]));
            (fake.noise, fake.seed) = (0.03, seed);
            assert_eq!(steps(&fake.run(12)), [(23, true)], "seed {seed}");
        }
    }

    #[test]
    fn spells_of_load_are_rarely_blamed_on_a_commit() {
        let mut wrong = 0;
        for seed in 1..=1000 {
            let mut fake = Fake::new(series(&[(60, 1.0)]));
            (fake.noise, fake.seed, fake.spells) = (0.02, seed, 0.25);
            wrong += usize::from(fake.run(12).iter().any(|f| f.kind != Kind::Uncertain));
        }
        assert!(wrong <= 30, "{wrong} of 1000 flat histories got a jump");
    }

    #[test]
    fn a_load_burst_is_not_blamed_on_a_commit() {
        let mut fake = Fake::new(series(&[(10, 1.0)]));
        fake.burst = Some((4, 0.5));
        let found = fake.run(12);
        assert!(found.iter().all(|f| f.kind == Kind::Uncertain), "{found:?}");
        assert!(!found.is_empty());
    }

    #[test]
    fn a_slow_creep_is_not_blamed_on_a_commit() {
        // 1% per commit: no neighbours differ by more than the threshold.
        let mut fake = Fake::new((0..60).map(|i| 1.0 + 0.01 * i as f64));
        let found = fake.run(12);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            (found[0].kind, found[0].from, found[0].to),
            (Kind::Gradual, 0, 59)
        );
        // The same when each interval passes the threshold by itself.
        let found = Fake::new((0..60).map(|i| 1.0 + 0.01 * i as f64)).run(1);
        assert!(!found.is_empty());
        assert!(found.iter().all(|f| f.kind == Kind::Gradual), "{found:?}");
    }

    #[test]
    fn failing_commits_around_a_jump_widen_the_answer() {
        let mut fake = Fake::new(series(&[(30, 1.0), (30, 2.0)]));
        for i in 28..33 {
            fake.truth[i] = None;
        }
        let found = fake.run(12);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].from, found[0].to), (27, 33));
    }

    #[test]
    fn gives_up_when_most_commits_fail() {
        let mut fake = Fake::new(series(&[(60, 1.0)]));
        for i in 0..50 {
            fake.truth[i] = None;
        }
        let error = scan(60, 12, RULE, true, &mut fake).unwrap_err();
        assert!(error.is::<MostlyFailing>());
    }

    #[test]
    fn gives_up_when_nothing_is_left_to_compare() {
        let mut fake = Fake::new([1.0, 1.0]);
        fake.truth[1] = None;
        let error = scan(2, 12, RULE, true, &mut fake).unwrap_err();
        assert!(error.is::<MostlyFailing>());
    }

    #[test]
    fn single_commit_is_fine() {
        assert_eq!(Fake::new([1.0]).run(12), []);
    }
}

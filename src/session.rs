//! Measures commits in the worktree and remembers every result.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;

use crate::git::Commit;
use crate::report::live::Live;
use crate::runner::{self, Outcome};
use crate::scan::{Phase, Probe};
use crate::stats::Level;
use crate::worktree::Worktree;

pub struct Settings {
    pub command: String,
    pub setup: Option<String>,
    pub runs: usize,
    pub warmup: usize,
    pub timeout: Duration,
    /// Where in the repository to run, relative to its root.
    pub subdir: std::path::PathBuf,
}

#[derive(Clone, Debug, Serialize)]
pub struct Failure {
    pub reason: String,
    /// The end of what the command printed.
    pub output: Vec<String>,
}

/// Everything known about one commit that was measured or tried.
#[derive(Clone, Debug, Serialize)]
pub struct Point {
    #[serde(flatten)]
    pub commit: Commit,
    /// Place in the scanned range, 0 being the oldest. `None` for commits on a
    /// merged branch.
    pub position: Option<usize>,
    #[serde(flatten)]
    pub level: Option<Level>,
    pub runs: Vec<f64>,
    pub warmup_runs: Vec<f64>,
    pub failure: Option<Failure>,
    pub why: Vec<String>,
    /// Sort key that puts side-branch commits just before their merge.
    #[serde(skip)]
    pub order: Vec<usize>,
}

pub struct Session {
    pub settings: Settings,
    pub worktree: Worktree,
    pub live: Live,
    points: HashMap<String, Point>,
}

enum Round {
    Done { warmup: Vec<f64>, runs: Vec<f64> },
    Failed(Failure),
}

impl Session {
    pub fn new(settings: Settings, worktree: Worktree, live: Live) -> Self {
        Session {
            settings,
            worktree,
            live,
            points: HashMap::new(),
        }
    }

    /// All tried commits in history order.
    pub fn points(&self) -> Vec<Point> {
        let mut points: Vec<Point> = self.points.values().cloned().collect();
        points.sort_by(|a, b| a.order.cmp(&b.order));
        points
    }

    pub fn point(&self, hash: &str) -> Option<&Point> {
        self.points.get(hash)
    }

    fn progress(&mut self, commit: &Commit, step: &str) {
        self.live.update(&format!("{}, {step}", commit.short));
    }

    /// Checkout, setup, warm-up and measured runs at one commit.
    fn round(&mut self, commit: &Commit) -> Result<Round> {
        let failed =
            |reason: String, output: Vec<String>| Ok(Round::Failed(Failure { reason, output }));
        runner::check_interrupted()?;
        self.progress(commit, "checking out");
        if let Err(error) = self.worktree.checkout(&commit.hash) {
            runner::check_interrupted()?;
            return failed(
                "checkout failed".into(),
                vec![crate::text::clean(&error.to_string())],
            );
        }
        let dir = self.worktree.path.join(&self.settings.subdir);
        if !dir.is_dir() {
            let reason = format!("no directory {}", self.settings.subdir.display());
            return failed(reason, Vec::new());
        }
        let log = self.worktree.log.clone();
        let timeout = self.settings.timeout;

        if let Some(setup) = self.settings.setup.clone() {
            self.progress(commit, "setup");
            if let Outcome::Failed(reason) = runner::run_shell(&setup, &dir, &log, timeout)? {
                return failed(format!("setup: {reason}"), runner::log_tail(&log, 5));
            }
        }

        let (mut warmup, mut runs) = (Vec::new(), Vec::new());
        for i in 0..self.settings.warmup + self.settings.runs {
            let is_warmup = i < self.settings.warmup;
            let step = if is_warmup {
                format!("warm-up {} of {}", i + 1, self.settings.warmup)
            } else {
                let n = i - self.settings.warmup + 1;
                format!("run {n} of {}", self.settings.runs)
            };
            self.progress(commit, &step);
            match runner::run_shell(&self.settings.command, &dir, &log, timeout)? {
                Outcome::Finished(t) if is_warmup => warmup.push(t.as_secs_f64()),
                Outcome::Finished(t) => runs.push(t.as_secs_f64()),
                Outcome::Failed(reason) => return failed(reason, runner::log_tail(&log, 5)),
            }
        }
        Ok(Round::Done { warmup, runs })
    }

    fn measure(&mut self, spot: Spot, why: String) -> Result<Option<Level>> {
        self.live.next();
        if let Some(point) = self.points.get(&spot.commit.hash) {
            return Ok(point.level);
        }
        let mut point = Point {
            commit: spot.commit.clone(),
            position: spot.position,
            level: None,
            runs: Vec::new(),
            warmup_runs: Vec::new(),
            failure: None,
            why: vec![why],
            order: spot.order,
        };
        match self.round(spot.commit)? {
            Round::Done { warmup, runs } => {
                point.level = Level::from_samples(&runs);
                (point.warmup_runs, point.runs) = (warmup, runs);
            }
            Round::Failed(failure) => point.failure = Some(failure),
        }
        self.live.result(&point);
        let level = point.level;
        self.points.insert(spot.commit.hash.clone(), point);
        Ok(level)
    }

    fn measure_again(&mut self, commit: &Commit, why: String) -> Result<Option<Level>> {
        self.live.next();
        let round = self.round(commit)?;
        let Some(point) = self.points.get_mut(&commit.hash) else {
            return Ok(None);
        };
        match round {
            Round::Done { warmup, runs } => {
                point.why.push(why);
                point.warmup_runs.extend(warmup);
                point.runs.extend(runs);
                point.level = Level::from_samples(&point.runs);
            }
            Round::Failed(f) => point.why.push(format!(
                "{why}, but the command failed this time ({})",
                f.reason
            )),
        }
        Ok(point.level)
    }
}

struct Spot<'a> {
    commit: &'a Commit,
    position: Option<usize>,
    order: Vec<usize>,
}

/// A line of commits to scan, oldest first: the main history, or the branch
/// that a merge brought in.
pub struct Chain<'a> {
    pub session: &'a mut Session,
    pub commits: &'a [Commit],
    /// Sort key of the merge this chain belongs to; empty for the main history.
    pub inside: Vec<usize>,
}

impl Probe for Chain<'_> {
    fn measure(&mut self, index: usize, why: String) -> Result<Option<Level>> {
        let mut order = self.inside.clone();
        order.extend([index, usize::MAX]);
        let spot = Spot {
            commit: &self.commits[index],
            position: self.inside.is_empty().then_some(index),
            order,
        };
        self.session.measure(spot, why)
    }

    fn measure_again(&mut self, index: usize, why: String) -> Result<Option<Level>> {
        self.session.measure_again(&self.commits[index], why)
    }

    fn level(&self, index: usize) -> Option<Level> {
        self.session.point(&self.commits[index].hash)?.level
    }

    fn name(&self, index: usize) -> String {
        self.commits[index].short.clone()
    }

    fn begin(&mut self, phase: Phase) {
        self.session.live.begin(phase);
    }
}

//! What a scan found, and the ways to show it.

pub mod html;
pub mod live;
pub mod terminal;

use serde::Serialize;

use crate::git::{Commit, FileChange};
use crate::scan::Kind;
use crate::session::Point;
use crate::stats::{self, Level, Rule};

#[derive(Serialize)]
pub struct Report {
    pub slower_version: &'static str,
    pub command: String,
    pub setup: Option<String>,
    pub since: String,
    pub until: String,
    pub runs: usize,
    pub warmup: usize,
    #[serde(flatten)]
    pub rule: Rule,
    /// Commits in the range, measured or not.
    pub commits_in_range: usize,
    pub changes: Vec<Change>,
    pub notes: Vec<String>,
    /// Times are in seconds.
    pub commits: Vec<Point>,
}

/// A change in run time and the commit, or commits, behind it.
#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub slowdown: bool,
    pub kind: Kind,
    /// The last commit before the change.
    pub previous: Commit,
    /// The first commit measured after it.
    pub commit: Commit,
    pub before: Level,
    pub after: Level,
    /// Relative: 0.42 is 42% slower.
    pub change: f64,
    /// Every commit after `previous` up to `commit`, oldest first. Just one if
    /// the change was pinned down.
    pub suspects: Vec<Commit>,
    /// The merge that brought `commit` into the main history.
    pub merged_by: Option<Commit>,
    pub files: Vec<FileChange>,
    pub now: Option<Now>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Now {
    pub state: State,
    pub fixed_by: Option<Commit>,
    pub newest: Commit,
    /// The newest commit compared with the time before the slowdown.
    pub change: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    StillSlow,
    PartlyFixed,
    Fixed,
}

impl Change {
    pub fn is_step(&self) -> bool {
        self.kind == Kind::Step
    }

    pub fn is_pinned(&self) -> bool {
        self.is_step() && self.suspects.len() == 1
    }
}

impl Report {
    pub fn found_regression(&self) -> bool {
        self.changes
            .iter()
            .any(|c| c.slowdown && c.kind != Kind::Uncertain)
    }

    pub fn measured(&self) -> usize {
        self.commits.iter().filter(|p| p.level.is_some()).count()
    }

    pub fn skipped(&self) -> usize {
        self.commits.len() - self.measured()
    }

    /// The jump that ends at this commit, if any.
    pub fn jump_at(&self, hash: &str) -> Option<&Change> {
        self.changes
            .iter()
            .find(|c| c.is_step() && c.commit.hash == hash)
    }

    /// One line that answers the question.
    pub fn headline(&self) -> String {
        use crate::text::{percent, plural};
        let slow: Vec<&Change> = self
            .changes
            .iter()
            .filter(|c| c.slowdown && c.kind != Kind::Uncertain)
            .collect();
        match slow.as_slice() {
            [] if self.changes.iter().any(|c| c.kind == Kind::Uncertain) => {
                "No clear slowdown, but some timings were too noisy to judge".to_string()
            }
            [] => "No slowdown found".to_string(),
            [c] if c.is_pinned() => {
                format!("{} made it slower ({})", c.commit.short, percent(c.change))
            }
            [_] => "Found 1 slowdown".to_string(),
            many => format!("Found {}", plural(many.len(), "slowdown")),
        }
    }
}

/// Warm-up runs that are much slower than the measured ones usually mean that
/// the command caches its work, so the measured runs did little.
pub fn cache_note(points: &[Point]) -> Option<String> {
    let mut cached = 0;
    let mut total = 0;
    for point in points {
        let (Some(level), Some(warmup)) = (point.level, stats::median(&point.warmup_runs)) else {
            continue;
        };
        total += 1;
        if warmup > 3.0 * level.median && warmup - level.median > 0.1 {
            cached += 1;
        }
    }
    (total > 0 && cached * 2 > total).then(|| {
        "The warm-up runs took more than 3x as long as the measured runs. The command \
         probably caches its work (as builds do), so these timings may only cover a run \
         with nothing left to do. Clear the cache in the command itself, for example: \
         slower ... -- 'cargo clean && cargo build'"
            .to_string()
    })
}

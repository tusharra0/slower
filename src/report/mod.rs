//! What a scan found, and the ways to show it.

pub mod html;
pub mod live;
pub mod terminal;

use serde::Serialize;

use crate::git::{Commit, FileChange};
use crate::scan::Kind;
use crate::session::Point;
use crate::stats::{self, Level, Rule, Verdict};
use crate::text::{clean, day, duration, plural, times, truncate};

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
    /// Show the year in dates. Off while everything happened this year.
    #[serde(skip)]
    pub with_year: bool,
    /// The same call with --explain added. `None` if it was already given.
    #[serde(skip)]
    pub explain_call: Option<String>,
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
        !self.slowdowns().is_empty()
    }

    /// The commits of the range that were tried, without those on merged branches.
    fn main_line(&self) -> impl DoubleEndedIterator<Item = &Point> {
        self.commits.iter().filter(|p| p.position.is_some())
    }

    /// "16 of 24 commits, 1 skipped"
    pub fn coverage(&self) -> String {
        let measured = self.main_line().filter(|p| p.level.is_some()).count();
        let skipped = self.main_line().count() - measured;
        let inside = self.commits.len() - self.main_line().count();
        let mut text = format!("{measured} of {}", plural(self.commits_in_range, "commit"));
        if inside > 0 {
            text += &format!(", and {inside} on merged branches");
        }
        if skipped > 0 {
            text += &format!(", {skipped} skipped");
        }
        text
    }

    pub fn newest_failed(&self) -> bool {
        self.main_line()
            .next_back()
            .is_some_and(|p| p.level.is_none())
    }

    /// The jump that ends at this commit, if any.
    pub fn jump_at(&self, hash: &str) -> Option<&Change> {
        self.changes
            .iter()
            .find(|c| c.is_step() && c.commit.hash == hash)
    }

    /// Slowdowns that are certain, oldest first.
    pub fn slowdowns(&self) -> Vec<&Change> {
        self.changes
            .iter()
            .filter(|c| c.slowdown && c.kind != Kind::Uncertain)
            .collect()
    }

    /// The biggest slowdown, which the headline is about.
    pub fn main_slowdown(&self) -> Option<&Change> {
        self.slowdowns()
            .into_iter()
            .rev() // the oldest of equals
            .max_by(|a, b| a.change.total_cmp(&b.change))
    }

    pub fn day(&self, commit: &Commit) -> String {
        day(&commit.date, self.with_year)
    }

    /// `6040517 "Validate orders"`
    pub fn name(&self, commit: &Commit) -> String {
        let subject = truncate(&commit.subject, 60);
        format!("{} \"{subject}\"", commit.short)
    }

    /// The oldest and the newest commit that could be measured.
    fn ends(&self) -> Option<(&Point, &Point)> {
        let mut main = self.main_line().filter(|p| p.level.is_some());
        let first = main.next()?;
        Some((first, main.next_back()?))
    }

    /// One sentence that answers the question.
    pub fn headline(&self) -> String {
        let command = truncate(&clean(&self.command), 50);
        let slowdowns = self.slowdowns();
        let Some(worst) = self.main_slowdown() else {
            let ends = self
                .ends()
                .and_then(|(first, last)| Some((first.level?, last.level?, last)));
            let apart = ends.is_some_and(|(start, now, _)| {
                matches!(
                    self.rule.compare(start, now),
                    Verdict::Slower | Verdict::Noisy
                )
            });
            let mut text = if apart || self.changes.iter().any(|c| c.kind == Kind::Uncertain) {
                format!("No clear slowdown in {command}, but some timings were too noisy to call.")
            } else if let (false, Some((start, now, _))) = (self.newest_failed(), ends) {
                let (start, now) = (duration(start.median), duration(now.median));
                format!("No slowdown found in {command}: {start} at the start, {now} now.")
            } else {
                format!("No slowdown found in {command}.")
            };
            if let (true, Some((_, _, last))) = (self.newest_failed(), ends) {
                text += &format!(" But it could not be measured after {}.", last.commit.short);
            }
            return text;
        };
        let factor = times(worst.after.median, worst.before.median);
        let place = if worst.is_pinned() {
            let day = self.day(&worst.commit);
            format!("in {} ({day})", self.name(&worst.commit))
        } else {
            let how = match worst.kind {
                Kind::Gradual => "bit by bit",
                _ => "somewhere",
            };
            format!(
                "{how} between {} ({}) and {} ({})",
                worst.previous.short,
                self.day(&worst.previous),
                worst.commit.short,
                self.day(&worst.commit)
            )
        };
        match slowdowns.len() {
            1 => format!("{command} got {factor} slower {place}."),
            n => format!("{command} got slower {n} times. The biggest: {factor} slower {place}."),
        }
    }

    /// How the newest commit compares with the oldest.
    pub fn now(&self) -> Option<String> {
        let (first, last) = self.ends()?;
        let (start, now) = (first.level?, last.level?);
        let times_ms = format!("{} -> {}", duration(start.median), duration(now.median));
        let mut text = match self.rule.compare(start, now) {
            Verdict::Slower => format!(
                "still {} slower than the start ({times_ms}).",
                times(now.median, start.median)
            ),
            Verdict::Same => format!("back to the starting speed ({times_ms})."),
            Verdict::Faster => format!(
                "{} faster than the start ({times_ms}).",
                times(start.median, now.median)
            ),
            Verdict::Noisy => {
                format!("too noisy to compare with the start ({times_ms}).")
            }
        };
        if self.newest_failed() {
            text += &format!(
                " This is at {}; the command fails at the newest commit.",
                last.commit.short
            );
        }
        Some(text)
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
         slower 'cargo clean && cargo build'"
            .to_string()
    })
}

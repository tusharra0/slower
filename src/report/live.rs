//! Progress on stderr while commits are being measured.
//!
//! No timings are shown before the end. They can still change when a commit is
//! measured again, and a first impression is easily mistaken for the result.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use crate::report::terminal;
use crate::scan::Phase;
use crate::session::Point;
use crate::text::truncate;

/// Steps longer than this are named, so that a slow command does not look stuck.
const SLOW_STEP: Duration = Duration::from_secs(1);

/// One status line on a terminal. Otherwise, as in CI logs, one line per commit.
pub struct Live {
    terminal: bool,
    phase: Phase,
    /// Commits started in this phase.
    count: usize,
    last_step: Option<Instant>,
}

impl Live {
    pub fn new() -> Self {
        Live {
            terminal: std::io::stderr().is_terminal(),
            phase: Phase::Checking { total: 0 },
            count: 0,
            last_step: None,
        }
    }

    pub fn begin(&mut self, phase: Phase) {
        (self.phase, self.count) = (phase, 0);
    }

    pub fn next(&mut self) {
        self.count += 1;
    }

    pub fn update(&mut self, step: &str) {
        let now = Instant::now();
        let before = self.last_step.replace(now);
        if !self.terminal {
            return;
        }
        let mut line = format!("  {}", status(self.phase, self.count));
        if before.is_some_and(|before| now - before > SLOW_STEP) {
            line += &format!("  ({step})");
        }
        let (width, _) = terminal::size();
        write(&format!(
            "\r\x1b[K{}",
            truncate(&line, width.saturating_sub(1))
        ));
    }

    pub fn result(&mut self, point: &Point) {
        if self.terminal {
            return;
        }
        match &point.failure {
            Some(f) => eprintln!(
                "slower: {} skipped (failed: {})",
                point.commit.short, f.reason
            ),
            None => eprintln!("slower: checked {}", point.commit.short),
        }
    }

    pub fn clear(&mut self) {
        if self.terminal {
            write("\r\x1b[K");
        }
    }
}

fn status(phase: Phase, count: usize) -> String {
    match phase {
        Phase::Checking { total } => format!("Checking commits... {count} of {total}"),
        Phase::Narrowing => format!("Narrowing it down... {count} more"),
        Phase::Confirming { total } => format!("Double-checking... {count} of {total}"),
    }
}

/// Unlike `eprint!`, does not panic when stderr is gone.
fn write(text: &str) {
    let _ = std::io::stderr().write_all(text.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_says_what_is_going_on() {
        let checking = Phase::Checking { total: 16 };
        assert_eq!(status(checking, 8), "Checking commits... 8 of 16");
        assert_eq!(status(Phase::Narrowing, 2), "Narrowing it down... 2 more");
        let confirming = Phase::Confirming { total: 4 };
        assert_eq!(status(confirming, 1), "Double-checking... 1 of 4");
    }
}

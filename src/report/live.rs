//! Progress on stderr while commits are being measured.

use std::io::{IsTerminal, Write};

use crate::report::terminal::{self, Style};
use crate::session::Point;
use crate::text::truncate;

/// Redraws the timeline in place on a terminal. Otherwise, as in CI logs,
/// prints one line per result.
pub struct Live {
    terminal: bool,
    style: Style,
    /// Lines currently on screen that the next update replaces.
    drawn: usize,
}

impl Live {
    pub fn new() -> Self {
        let terminal = std::io::stderr().is_terminal();
        Live {
            terminal,
            style: Style::for_stream(terminal),
            drawn: 0,
        }
    }

    pub fn update(&mut self, points: &[Point], status: &str) {
        if !self.terminal {
            return;
        }
        let (width, height) = terminal::size();
        let mut lines: Vec<String> = Vec::new();
        // The whole block has to fit, or moving the cursor up would not reach
        // its first line.
        if !points.is_empty() && points.len() + 3 < height {
            lines = terminal::timeline(points, &|_| None, &self.style, width);
            lines.push(String::new());
        }
        let status = format!("  measuring {status}  ({} done)", points.len());
        lines.push(self.style.dim(&truncate(&status, width.saturating_sub(1))));
        let mut frame = self.erase();
        frame.push_str(&lines.join("\n"));
        frame.push('\n');
        self.drawn = lines.len();
        let _ = std::io::stderr().write_all(frame.as_bytes());
    }

    pub fn result(&mut self, point: &Point) {
        if !self.terminal {
            let result = match (&point.level, &point.failure) {
                (Some(level), _) => crate::text::duration(level.median),
                (None, Some(f)) => format!("skipped (failed: {})", f.reason),
                (None, None) => return,
            };
            eprintln!("slower: {}  {result}", point.commit.short);
        }
    }

    pub fn clear(&mut self) {
        let frame = self.erase();
        self.drawn = 0;
        let _ = std::io::stderr().write_all(frame.as_bytes());
    }

    fn erase(&self) -> String {
        if self.drawn == 0 {
            String::new()
        } else {
            format!("\x1b[{}A\r\x1b[J", self.drawn)
        }
    }
}

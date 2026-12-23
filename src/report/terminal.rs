//! The timeline and summary printed in the terminal.

use std::fmt::Write;

use crate::git::Commit;
use crate::report::{Change, Report, State};
use crate::scan::Kind;
use crate::session::Point;
use crate::stats::{self, Verdict};
use crate::text::{duration, percent, plural, truncate};

pub const MAX_FILES: usize = 10;
const MAX_SUSPECTS: usize = 10;

pub struct Style {
    color: bool,
}

impl Style {
    pub fn for_stream(is_terminal: bool) -> Style {
        let off = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
            || std::env::var_os("TERM").is_some_and(|t| t == "dumb");
        Style {
            color: is_terminal && !off,
        }
    }

    fn paint(&self, code: &str, s: &str) -> String {
        if self.color && !s.is_empty() {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }

    pub fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
    fn red(&self, s: &str) -> String {
        self.paint("1;31", s)
    }
    fn green(&self, s: &str) -> String {
        self.paint("1;32", s)
    }
    fn yellow(&self, s: &str) -> String {
        self.paint("33", s)
    }
    fn blue(&self, s: &str) -> String {
        self.paint("34", s)
    }
}

/// Columns and rows of the terminal, or a sensible default.
pub fn size() -> (usize, usize) {
    for fd in [libc::STDERR_FILENO, libc::STDOUT_FILENO] {
        // SAFETY: TIOCGWINSZ fills in the struct it is given.
        let (ok, size) = unsafe {
            let mut size: libc::winsize = std::mem::zeroed();
            (libc::ioctl(fd, libc::TIOCGWINSZ, &mut size) == 0, size)
        };
        if ok && size.ws_col > 0 && size.ws_row > 0 {
            return (size.ws_col.into(), size.ws_row.into());
        }
    }
    (100, 40)
}

/// One row per commit that was tried. `jump` says where to put a mark.
pub fn timeline<'a>(
    points: &'a [Point],
    jump: &dyn Fn(&str) -> Option<&'a Change>,
    style: &Style,
    width: usize,
) -> Vec<String> {
    let longest = points
        .iter()
        .filter_map(|p| p.level)
        .map(|l| l.median)
        .fold(0.0, f64::max);
    let hash_width = points.iter().map(|p| p.commit.short.len()).max();
    let hash_width = hash_width.unwrap_or(7);
    // Hash, date and time take a fixed width; the bar gets a third of the
    // rest and the subject what is left.
    let fixed = 2 + hash_width + 2 + 10 + 2 + 7 + 2;
    let room = width.saturating_sub(fixed + 1);
    let bar_width = (room / 3).clamp(6, 30);
    let text_width = room.saturating_sub(bar_width + 2);

    points
        .iter()
        .map(|p| {
            let subject = match p.position {
                Some(_) => p.commit.subject.clone(),
                None => format!("| {}", p.commit.subject),
            };
            let start = format!("  {:hash_width$}  {:10}  ", p.commit.short, p.commit.date);
            let Some(level) = p.level else {
                let reason = p.failure.as_ref().map_or("", |f| f.reason.as_str());
                let text = format!("skipped (failed: {reason})  {subject}");
                return style.dim(&(start + &truncate(&text, width.saturating_sub(fixed - 8))));
            };
            let bar = bar(level.median / longest, bar_width);
            let pad = " ".repeat(bar_width - bar.chars().count() + 2);
            let time = format!("{:>7}  ", duration(level.median));
            match jump(&p.commit.hash) {
                Some(change) => {
                    let mark = format!("<< {}", percent(change.change));
                    let paint = |s: &str| {
                        if change.slowdown {
                            style.red(s)
                        } else {
                            style.green(s)
                        }
                    };
                    let rest = text_width.saturating_sub(mark.len() + 2);
                    format!(
                        "{start}{}{}{pad}{}  {}",
                        style.bold(&time),
                        paint(&bar),
                        paint(&mark),
                        style.bold(&truncate(&subject, rest)),
                    )
                }
                None => format!(
                    "{start}{time}{}{pad}{}",
                    style.blue(&bar),
                    truncate(&subject, text_width)
                ),
            }
        })
        .collect()
}

/// A bar in eighths of a column.
fn bar(share: f64, width: usize) -> String {
    const PARTS: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    let eighths = ((share * (width * 8) as f64).round() as usize).clamp(1, width * 8);
    "█".repeat(eighths / 8) + PARTS[eighths % 8]
}

pub fn render(report: &Report, style: &Style, width: usize) -> String {
    let mut out = String::new();
    let skipped = match report.skipped() {
        0 => String::new(),
        n => format!(", {n} skipped"),
    };
    let range = format!(
        "{}..{}, measured {} of {}{skipped}, median of {}",
        report.since,
        report.until,
        report.measured(),
        plural(report.commits_in_range, "commit"),
        plural(report.runs, "run"),
    );
    let command = truncate(&report.command, width.saturating_sub(3));
    let one_line = command.chars().count() + range.len() + 5 < width;
    let _ = writeln!(
        out,
        "\n  {}{}{}\n",
        style.bold(&command),
        if one_line { "  " } else { "\n  " },
        style.dim(&range),
    );
    for line in timeline(&report.commits, &|h| report.jump_at(h), style, width) {
        let _ = writeln!(out, "{line}");
    }
    let _ = writeln!(out);

    if !report.found_regression() {
        let _ = writeln!(out, "  {}\n", style.bold(&report.headline()));
    }
    let (uncertain, clear): (Vec<_>, Vec<_>) = report
        .changes
        .iter()
        .partition(|c| c.kind == Kind::Uncertain);
    for change in clear {
        summary(&mut out, change, style);
    }
    if !uncertain.is_empty() && report.found_regression() {
        // Do not let doubtful changes drown the answer.
        let _ = writeln!(
            out,
            "  {} {} too noisy to judge; --explain lists them.\n",
            style.yellow("Uncertain:"),
            match uncertain.len() {
                1 => "1 other change was".to_string(),
                n => format!("{n} other changes were"),
            },
        );
    } else if !uncertain.is_empty() {
        let _ = writeln!(out, "  {}", style.yellow("Uncertain"));
        for c in uncertain.iter().take(5) {
            let _ = writeln!(
                out,
                "    {} -> {}: {} -> {} ({}), spread up to {}",
                c.previous.short,
                c.commit.short,
                duration(c.before.median),
                duration(c.after.median),
                percent(c.change),
                duration(c.before.mad.max(c.after.mad)),
            );
        }
        if uncertain.len() > 5 {
            let _ = writeln!(out, "    and {} more", uncertain.len() - 5);
        }
        let _ = writeln!(
            out,
            "    The runs vary too much to name a commit. Try more --runs, or a quieter machine.\n"
        );
    }
    for note in &report.notes {
        let _ = writeln!(out, "  {} {note}\n", style.yellow("Note:"));
    }
    out
}

fn summary(out: &mut String, c: &Change, style: &Style) {
    let word = if c.slowdown { "Slower" } else { "Faster" };
    let paint = |s: &str| {
        if c.slowdown {
            style.red(s)
        } else {
            style.green(s)
        }
    };
    let times = format!(
        "{} -> {}  ({})",
        duration(c.before.median),
        duration(c.after.median),
        percent(c.change)
    );
    if c.is_pinned() {
        let _ = writeln!(
            out,
            "  {} {}  {}",
            paint(&format!("{word}:")),
            style.bold(&c.commit.short),
            style.bold(&times)
        );
        let who = format!("({}, {})", c.commit.author, c.commit.date);
        let _ = writeln!(out, "    {}  {}", c.commit.subject, style.dim(&who));
    } else {
        let _ = writeln!(
            out,
            "  {} somewhere in {}..{}  {}",
            paint(&format!("{word}:")),
            c.previous.short,
            c.commit.short,
            style.bold(&times)
        );
        if c.kind == Kind::Gradual {
            let _ = writeln!(
                out,
                "    It changed bit by bit over {}; no single one stands out.",
                plural(c.suspects.len(), "commit")
            );
        } else {
            let _ = writeln!(
                out,
                "    One of these {}; the ones in between could not be measured:",
                plural(c.suspects.len(), "commit")
            );
            for s in c.suspects.iter().take(MAX_SUSPECTS) {
                let _ = writeln!(out, "      {}  {}", s.short, s.subject);
            }
            if c.suspects.len() > MAX_SUSPECTS {
                let _ = writeln!(out, "      and {} more", c.suspects.len() - MAX_SUSPECTS);
            }
        }
    }
    if let Some(merge) = &c.merged_by {
        let _ = writeln!(out, "    Merged by {} {}", merge.short, merge.subject);
    } else if c.is_pinned() && c.commit.parents.len() > 1 {
        let _ = writeln!(
            out,
            "    This is a merge. Add --all-commits to look inside the merged branch."
        );
    }
    if let Some(now) = &c.now {
        let _ = writeln!(out, "    {}", now_line(now));
    }
    // What changed matters for the culprit, less so for a fix.
    if c.is_step() && c.slowdown {
        if c.files.is_empty() {
            let _ = writeln!(out, "    No files changed.");
        } else {
            let _ = writeln!(out, "    Changed files:");
        }
        let shown = &c.files[..c.files.len().min(MAX_FILES)];
        let widest = shown.iter().map(|f| f.path.chars().count()).max();
        for f in shown {
            let counts = match (f.added, f.removed) {
                (Some(a), Some(r)) => format!("+{a} -{r}"),
                _ => "binary".to_string(),
            };
            let _ = writeln!(
                out,
                "      {:w$}  {counts}",
                f.path,
                w = widest.unwrap_or(0)
            );
        }
        if c.files.len() > MAX_FILES {
            let _ = writeln!(out, "      and {} more", c.files.len() - MAX_FILES);
        }
    }
    let _ = writeln!(out);
}

pub fn now_line(now: &crate::report::Now) -> String {
    let change = percent(now.change);
    let by = now.fixed_by.as_ref().map(|c| c.short.as_str());
    match (now.state, by) {
        (State::StillSlow, _) => format!("Still slow at the newest commit ({change})."),
        (State::PartlyFixed, by) => format!(
            "Partly fixed by {}, still {change} at the newest commit.",
            by.unwrap_or("a later commit"),
        ),
        (State::Fixed, Some(by)) => format!("Fixed later by {by}."),
        (State::Fixed, None) => "No longer there at the newest commit.".to_string(),
    }
}

/// Which commits were measured and why, and how neighbours compared.
pub fn explain(report: &Report, style: &Style) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "  {}", style.bold("Commits measured, and why"));
    for p in &report.commits {
        let _ = writeln!(out, "    {}  {}", p.commit.short, p.why.join("; "));
        if !p.runs.is_empty() {
            let runs: Vec<String> = p.runs.iter().map(|s| duration(*s)).collect();
            let _ = writeln!(out, "      runs: {}", runs.join(", "));
        }
        if let Some(f) = &p.failure {
            let _ = writeln!(out, "      failed: {}", f.reason);
            for line in &f.output {
                let _ = writeln!(out, "      > {}", truncate(line, 200));
            }
        }
    }
    let _ = writeln!(out, "\n  {}", style.bold("Neighbours compared"));
    let _ = writeln!(
        out,
        "    A jump must be over {}%, over {} x the spread, and show in the fastest run too.",
        report.rule.threshold * 100.0,
        report.rule.noise_factor
    );
    let main: Vec<(&Commit, stats::Level)> = report
        .commits
        .iter()
        .filter(|p| p.position.is_some())
        .filter_map(|p| Some((&p.commit, p.level?)))
        .collect();
    for pair in main.windows(2) {
        let ((a, before), (b, after)) = (pair[0], pair[1]);
        let verdict = match report.rule.compare(before, after) {
            Verdict::Same => "no jump",
            Verdict::Slower => "slower",
            Verdict::Faster => "faster",
            Verdict::Noisy => "too noisy to judge",
        };
        let _ = writeln!(
            out,
            "    {} -> {}  {}  difference {}, noise limit {}, fastest run {} -> {}: {verdict}",
            a.short,
            b.short,
            percent(stats::change(before, after)),
            duration((after.median - before.median).abs()),
            duration(report.rule.noise_limit(before, after)),
            duration(before.fastest),
            duration(after.fastest),
        );
    }
    out
}

/// Shown instead of a report when most commits could not be measured.
pub fn mostly_failing(points: &[Point], style: &Style, width: usize) -> String {
    let mut out = String::from("\n");
    for line in timeline(points, &|_| None, style, width) {
        let _ = writeln!(out, "{line}");
    }
    let last = points
        .iter()
        .rev()
        .find_map(|p| Some((&p.commit, p.failure.as_ref()?)));
    if let Some((commit, failure)) = last {
        let _ = writeln!(out, "\n  At {}: {}", commit.short, failure.reason);
        for line in &failure.output {
            let _ = writeln!(out, "  > {}", truncate(line, width.saturating_sub(5)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_are_proportional_and_never_empty() {
        assert_eq!(bar(1.0, 4), "████");
        assert_eq!(bar(0.5, 4), "██");
        assert_eq!(bar(0.53125, 4), "██▏");
        assert_eq!(bar(0.0, 4), "▏");
    }
}

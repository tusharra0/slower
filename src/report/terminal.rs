//! The timeline and summary printed in the terminal.

use std::fmt::Write;

use crate::git::Commit;
use crate::report::{Change, Report};
use crate::scan::Kind;
use crate::session::Point;
use crate::stats::{self, Verdict};
use crate::text::{columns, day, duration, percent, plural, times, truncate, wrap};

// Limits that keep the whole answer on one screen.
const MAX_FILES: usize = 5;
const MAX_SUSPECTS: usize = 5;
const MAX_OTHERS: usize = 4;
/// Longer lines are hard to read, however wide the terminal is.
const MAX_TEXT_WIDTH: usize = 100;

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

    fn dim(&self, s: &str) -> String {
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
    fn change(&self, change: &Change, s: &str) -> String {
        if change.slowdown {
            self.red(s)
        } else {
            self.green(s)
        }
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

/// One row per commit that was tried. `jump` says which rows get a label.
fn timeline<'a>(
    points: &'a [Point],
    jump: &dyn Fn(&str) -> Option<&'a Change>,
    with_year: bool,
    style: &Style,
    width: usize,
) -> Vec<String> {
    let longest = points
        .iter()
        .filter_map(|p| p.level)
        .map(|l| l.median)
        .fold(0.0, f64::max);
    let widest = |cells: &mut dyn Iterator<Item = usize>| cells.max().unwrap_or(0);
    let dates: Vec<String> = points
        .iter()
        .map(|p| day(&p.commit.date, with_year))
        .collect();
    let hash_width = widest(&mut points.iter().map(|p| p.commit.short.len()));
    let date_width = widest(&mut dates.iter().map(String::len));
    let label_width = widest(
        &mut points
            .iter()
            .filter_map(|p| jump(&p.commit.hash))
            .map(|c| label(c).len() + 2),
    );
    // Hash, date, time and label take a fixed width. Subjects get what they
    // need, up to half of the rest, and the bars what is left.
    let fixed = 2 + hash_width + 2 + date_width + 2 + 7 + 2;
    let room = width.saturating_sub(fixed + label_width + 1);
    let subject_width = widest(&mut points.iter().map(|p| columns(&p.commit.subject)));
    let bar_width = room
        .saturating_sub(subject_width.min(room / 2) + 2)
        .clamp(6, 60);
    let text_width = room.saturating_sub(bar_width + 2);

    points
        .iter()
        .zip(dates)
        .map(|(p, date)| {
            let subject = match p.position {
                Some(_) => p.commit.subject.clone(),
                None => format!("| {}", p.commit.subject),
            };
            let start = format!("  {:hash_width$}  {date:date_width$}  ", p.commit.short);
            let Some(level) = p.level else {
                let reason = p.failure.as_ref().map_or("", |f| f.reason.as_str());
                let text = format!("skipped (failed: {reason})  {subject}");
                return style.dim(&(start + &truncate(&text, width.saturating_sub(fixed - 8))));
            };
            let bar = bar(level.median / longest, bar_width);
            let pad = " ".repeat(bar_width - bar.chars().count() + 2);
            let time = format!("{:>7}  ", duration(level.median));
            let subject = truncate(&subject, text_width);
            match jump(&p.commit.hash) {
                Some(change) => format!(
                    "{start}{}{}{pad}{}{}",
                    style.bold(&time),
                    style.change(change, &bar),
                    style.change(change, &format!("{:label_width$}", label(change))),
                    style.bold(&subject),
                ),
                None => format!(
                    "{start}{time}{}{pad}{:label_width$}{subject}",
                    style.blue(&bar),
                    ""
                ),
            }
        })
        .map(|line| line.trim_end().to_string())
        .collect()
}

fn label(change: &Change) -> &'static str {
    match (change.slowdown, change.is_pinned()) {
        (true, true) => "SLOWER HERE",
        (false, true) => "FASTER HERE",
        // Commits just before this one could not be measured.
        (true, false) => "SLOWER BY HERE",
        (false, false) => "FASTER BY HERE",
    }
}

/// A bar in eighths of a column.
fn bar(share: f64, width: usize) -> String {
    const PARTS: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    let eighths = ((share * (width * 8) as f64).round() as usize).clamp(1, width * 8);
    "█".repeat(eighths / 8) + PARTS[eighths % 8]
}

/// The answer in one sentence, then the timeline, then the details.
pub fn render(report: &Report, style: &Style, width: usize) -> String {
    let mut out = String::from("\n");
    let text_width = width.saturating_sub(3).clamp(20, MAX_TEXT_WIDTH);
    let factor = report
        .main_slowdown()
        .map(|c| times(c.after.median, c.before.median) + " slower");
    for line in wrap(&report.headline(), text_width) {
        let parts = factor.as_ref().and_then(|f| line.split_once(f.as_str()));
        let line = match (parts, &factor) {
            (Some((start, end)), Some(factor)) => {
                style.bold(start) + &style.red(factor) + &style.bold(end)
            }
            _ => style.bold(&line),
        };
        let _ = writeln!(out, "  {line}");
    }

    let skipped = match report.skipped() {
        0 => String::new(),
        n => format!(", {n} skipped"),
    };
    let caption = format!(
        "Time at {} of {}{skipped}, oldest first. Median of {}.",
        report.measured(),
        plural(report.commits_in_range, "commit"),
        plural(report.runs, "run"),
    );
    let _ = writeln!(out);
    for line in wrap(&caption, text_width) {
        let _ = writeln!(out, "  {}", style.dim(&line));
    }
    let jump = |hash: &str| report.jump_at(hash);
    for line in timeline(&report.commits, &jump, report.with_year, style, width) {
        let _ = writeln!(out, "{line}");
    }
    let _ = writeln!(out);

    let verdict = verdict(report);
    let label_width = verdict.iter().map(|l| l.label.len()).max().unwrap_or(0) + 1;
    for Line {
        label,
        text,
        change,
    } in &verdict
    {
        let room = text_width.saturating_sub(label_width).max(20);
        for (i, line) in wrap(text, room).iter().enumerate() {
            let label = format!("{:label_width$}", if i == 0 { *label } else { "" });
            let label = match change {
                Some(change) => style.change(change, &label),
                None => style.bold(&label),
            };
            let _ = writeln!(out, "  {label}{line}");
        }
    }
    if !verdict.is_empty() {
        let _ = writeln!(out);
    }

    let noisy = noisy_line(report);
    for note in noisy
        .into_iter()
        .chain(report.notes.iter().map(|n| format!("Note: {n}")))
    {
        for line in wrap(&note, text_width) {
            let _ = writeln!(out, "  {line}");
        }
        let _ = writeln!(out);
    }
    out
}

/// A labelled sentence. `change` gives the label its colour.
struct Line<'a> {
    label: &'static str,
    text: String,
    change: Option<&'a Change>,
}

fn verdict(report: &Report) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    let mut add = |label, text, change| {
        lines.push(Line {
            label,
            text,
            change,
        })
    };
    let main = report.main_slowdown();
    if let Some(c) = main {
        add("Cause:", cause(report, c), Some(c));
        if c.is_step() {
            add("Files:", files(c), None);
        }
    }
    let others: Vec<&Change> = report
        .changes
        .iter()
        .filter(|c| c.kind != Kind::Uncertain)
        .filter(|c| !main.is_some_and(|m| std::ptr::eq(m, *c)))
        .collect();
    for &c in others.iter().take(MAX_OTHERS) {
        let label = match main.map(|m| place(report, c) < place(report, m)) {
            Some(true) => "Before:",
            Some(false) => "Later:",
            None => "Faster:",
        };
        add(label, other(report, c), Some(c));
    }
    if others.len() > MAX_OTHERS {
        let more = plural(others.len() - MAX_OTHERS, "more change");
        add("Also:", format!("{more}, marked in the chart above."), None);
    }
    if main.is_some() || !others.is_empty() {
        if let Some(now) = report.now() {
            add("Now:", now, None);
        }
    }
    lines
}

/// Where in the history a change is.
fn place(report: &Report, c: &Change) -> Option<usize> {
    let commit = c.merged_by.as_ref().unwrap_or(&c.commit);
    report
        .commits
        .iter()
        .position(|p| p.commit.hash == commit.hash)
}

fn before_after(c: &Change) -> String {
    let time = |l: stats::Level| duration(l.median);
    format!("{} -> {}", time(c.before), time(c.after))
}

fn cause(report: &Report, c: &Change) -> String {
    let times = before_after(c);
    if c.is_pinned() {
        let mut text = format!(
            "{} by {}, {}. {times}.",
            report.name(&c.commit),
            c.commit.author,
            report.day(&c.commit)
        );
        if let Some(merge) = &c.merged_by {
            let _ = write!(text, " Merged in {}.", report.name(merge));
        } else if c.commit.parents.len() > 1 {
            text += " This is a merge; add --all-commits to look inside the merged branch.";
        }
        return text;
    }
    let suspects = plural(c.suspects.len(), "commit");
    if c.kind == Kind::Gradual {
        return format!("no single commit. It got slower bit by bit over {suspects}. {times}.");
    }
    let mut names: Vec<String> = c
        .suspects
        .iter()
        .take(MAX_SUSPECTS)
        .map(|s| report.name(s))
        .collect();
    if c.suspects.len() > MAX_SUSPECTS {
        names.push(format!("and {} more", c.suspects.len() - MAX_SUSPECTS));
    }
    format!(
        "one of {suspects}. {times}. The ones in between could not be measured: {}.",
        names.join(", ")
    )
}

fn files(c: &Change) -> String {
    if c.files.is_empty() {
        return "none changed.".to_string();
    }
    let mut files: Vec<String> = c
        .files
        .iter()
        .take(MAX_FILES)
        .map(|f| match (f.added, f.removed) {
            (Some(0), Some(0)) => f.path.clone(),
            (Some(a), Some(0)) => format!("{} (+{a})", f.path),
            (Some(0), Some(r)) => format!("{} (-{r})", f.path),
            (Some(a), Some(r)) => format!("{} (+{a} -{r})", f.path),
            _ => format!("{} (binary)", f.path),
        })
        .collect();
    if c.files.len() > MAX_FILES {
        files.push(format!("and {} more", c.files.len() - MAX_FILES));
    }
    files.join(", ")
}

fn other(report: &Report, c: &Change) -> String {
    let word = if c.slowdown { "slower" } else { "faster" };
    let suspects = plural(c.suspects.len(), "commit");
    let times = before_after(c);
    if c.is_pinned() {
        let day = report.day(&c.commit);
        format!(
            "{} ({day}) made it {word}, {times}.",
            report.name(&c.commit)
        )
    } else if c.kind == Kind::Gradual {
        format!("it got {word} bit by bit over {suspects}, {times}.")
    } else {
        format!(
            "one of the {suspects} after {} up to {} made it {word}, {times}.",
            c.previous.short, c.commit.short
        )
    }
}

fn noisy_line(report: &Report) -> Option<String> {
    let noisy: Vec<&Change> = report
        .changes
        .iter()
        .filter(|c| c.kind == Kind::Uncertain)
        .collect();
    if noisy.is_empty() {
        return None;
    }
    let size = |c: &Change| (c.after.median - c.before.median).abs();
    let main = report.main_slowdown();
    let smaller = main.is_some_and(|m| noisy.iter().all(|c| size(c) < size(m)));
    let what = plural(
        noisy.len(),
        if smaller { "smaller change" } else { "change" },
    );
    let were = if noisy.len() == 1 { "was" } else { "were" };
    let mut text = format!("{what} {were} too noisy to call.");
    if main.is_none() {
        text += " More --runs or a quieter machine can help.";
    }
    if let Some(call) = &report.explain_call {
        let them = if noisy.len() == 1 { "it" } else { "them" };
        let _ = write!(text, " Run {call} to see {them}.");
    }
    Some(text)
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
    for line in timeline(points, &|_| None, true, style, width) {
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

    use crate::git::FileChange;
    use crate::stats::{Level, Rule};

    const PLAIN: Style = Style { color: false };

    fn commit(n: usize) -> Commit {
        Commit {
            hash: format!("{n}{}", "0".repeat(39)),
            short: format!("{n}000000"),
            date: format!("2026-01-{:02}", n + 1),
            author: "Ann".into(),
            subject: format!("Subject {n}"),
            parents: vec![],
        }
    }

    fn level(ms: f64) -> Level {
        Level::from_samples(&[ms / 1000.0; 3]).unwrap()
    }

    /// One commit per timing, with these jumps between neighbours.
    fn report(ms: &[f64], jumps: &[(usize, Kind)]) -> Report {
        let commits = ms.iter().enumerate().map(|(n, &ms)| Point {
            commit: commit(n),
            position: Some(n),
            level: Some(level(ms)),
            runs: vec![ms / 1000.0; 3],
            warmup_runs: vec![],
            failure: None,
            why: vec!["first pass".into()],
            order: vec![n],
        });
        let changes = jumps.iter().map(|&(to, kind)| {
            let (before, after) = (level(ms[to - 1]), level(ms[to]));
            Change {
                slowdown: ms[to] > ms[to - 1],
                kind,
                previous: commit(to - 1),
                commit: commit(to),
                before,
                after,
                change: stats::change(before, after),
                suspects: vec![commit(to)],
                merged_by: None,
                files: vec![FileChange {
                    path: "a.sh".into(),
                    added: Some(3),
                    removed: Some(1),
                }],
                now: None,
            }
        });
        Report {
            slower_version: "0",
            command: "./work.sh".into(),
            setup: None,
            since: "v1".into(),
            until: "HEAD".into(),
            runs: 3,
            warmup: 1,
            rule: Rule {
                threshold: 0.1,
                noise_factor: 3.0,
            },
            commits_in_range: ms.len(),
            changes: changes.collect(),
            notes: vec![],
            commits: commits.collect(),
            with_year: false,
            explain_call: Some("slower --explain ./work.sh".into()),
        }
    }

    const STEP: Kind = Kind::Step;

    #[test]
    fn whole_report() {
        let r = report(
            &[70.0, 70.0, 350.0, 350.0, 126.0],
            &[(2, STEP), (4, STEP), (1, Kind::Uncertain)],
        );
        let expected = "
  ./work.sh got 5.0x slower in 2000000 \"Subject 2\" (Jan 3).

  Time at 5 of 5 commits, oldest first. Median of 3 runs.
  0000000  Jan 1    70 ms  ██████▍                                        Subject 0
  1000000  Jan 2    70 ms  ██████▍                                        Subject 1
  2000000  Jan 3   350 ms  ████████████████████████████████  SLOWER HERE  Subject 2
  3000000  Jan 4   350 ms  ████████████████████████████████               Subject 3
  4000000  Jan 5   126 ms  ███████████▌                      FASTER HERE  Subject 4

  Cause: 2000000 \"Subject 2\" by Ann, Jan 3. 70 ms -> 350 ms.
  Files: a.sh (+3 -1)
  Later: 4000000 \"Subject 4\" (Jan 5) made it faster, 350 ms -> 126 ms.
  Now:   still 1.8x slower than the start (70 ms -> 126 ms).

  1 smaller change was too noisy to call. Run slower --explain ./work.sh to see it.

";
        let out = render(&r, &PLAIN, 84);
        assert_eq!(out, expected, "{out}");
    }

    #[test]
    fn headline_names_the_commit_or_says_why_not() {
        let headline = |r: &Report| r.headline();
        let mut r = report(&[70.0, 350.0], &[(1, STEP)]);
        assert_eq!(
            headline(&r),
            "./work.sh got 5.0x slower in 1000000 \"Subject 1\" (Jan 2)."
        );
        r.with_year = true;
        assert!(headline(&r).ends_with("(Jan 2, 2026)."));
        // The biggest one, not the first.
        let r = report(&[100.0, 150.0, 600.0], &[(1, STEP), (2, STEP)]);
        assert_eq!(
            headline(&r),
            "./work.sh got slower 2 times. The biggest: 4.0x slower in 2000000 \"Subject 2\" (Jan 3)."
        );
        let r = report(&[70.0, 90.0], &[(1, Kind::Gradual)]);
        assert_eq!(
            headline(&r),
            "./work.sh got 1.3x slower bit by bit between 0000000 (Jan 1) and 1000000 (Jan 2)."
        );
        let r = report(&[70.0, 71.0], &[]);
        assert_eq!(
            headline(&r),
            "No slowdown found in ./work.sh: 70 ms at the start, 71 ms now."
        );
        let r = report(&[70.0, 90.0], &[(1, Kind::Uncertain)]);
        assert!(headline(&r).starts_with("No clear slowdown in ./work.sh"));
    }

    #[test]
    fn now_compares_the_newest_commit_with_the_oldest() {
        let now = |ms: &[f64]| report(ms, &[]).now().unwrap();
        assert_eq!(
            now(&[70.0, 350.0, 126.0]),
            "still 1.8x slower than the start (70 ms -> 126 ms)."
        );
        assert_eq!(
            now(&[70.0, 350.0, 71.0]),
            "back to the starting speed (70 ms -> 71 ms)."
        );
        assert_eq!(
            now(&[100.0, 350.0, 50.0]),
            "2.0x faster than the start (100 ms -> 50 ms)."
        );
    }

    #[test]
    fn nothing_is_said_about_noise_when_there_is_none() {
        let out = render(&report(&[70.0, 350.0], &[(1, STEP)]), &PLAIN, 100);
        assert!(!out.contains("noisy") && !out.contains("--explain"));
        assert!(!out.contains('%'), "{out}");
    }

    #[test]
    fn long_histories_with_many_changes_still_fit_on_a_screen() {
        // As many rows as the first pass and two searches usually give.
        let ms: Vec<f64> = (0..18).map(|i| [100.0, 300.0][i / 2 % 2]).collect();
        let jumps: Vec<_> = (1..9).map(|i| (i * 2, STEP)).collect();
        let out = render(&report(&ms, &jumps), &PLAIN, 100);
        assert!(out.lines().count() <= 34, "{out}");
        assert!(out.contains("Also:  3 more changes, marked in the chart above."));
    }

    /// The text that --explain has always printed.
    #[test]
    fn explain_is_unchanged() {
        let r = report(&[70.0, 350.0, 126.0], &[(1, STEP), (2, STEP)]);
        let expected = "  Commits measured, and why
    0000000  first pass
      runs: 70 ms, 70 ms, 70 ms
    1000000  first pass
      runs: 350 ms, 350 ms, 350 ms
    2000000  first pass
      runs: 126 ms, 126 ms, 126 ms

  Neighbours compared
    A jump must be over 10%, over 3 x the spread, and show in the fastest run too.
    0000000 -> 1000000  +400%  difference 280 ms, noise limit 3.0 ms, fastest run 70 ms -> 350 ms: slower
    1000000 -> 2000000  -64%  difference 224 ms, noise limit 3.8 ms, fastest run 350 ms -> 126 ms: faster
";
        let out = explain(&r, &PLAIN);
        assert_eq!(out, expected, "{out}");
    }

    #[test]
    fn bars_are_proportional_and_never_empty() {
        assert_eq!(bar(1.0, 4), "████");
        assert_eq!(bar(0.5, 4), "██");
        assert_eq!(bar(0.53125, 4), "██▏");
        assert_eq!(bar(0.0, 4), "▏");
    }
}

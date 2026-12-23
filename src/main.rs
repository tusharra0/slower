mod cli;
mod git;
mod report;
mod runner;
mod scan;
mod session;
mod stats;
mod text;
mod worktree;

use std::io::{IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::Parser;

use cli::Cli;
use git::{Commit, Repo};
use report::live::Live;
use report::terminal::{self, Style};
use report::{Change, Now, Report, State};
use scan::{Fate, Finding, Kind, MostlyFailing, Probe};
use session::{Chain, Session, Settings};
use stats::Rule;
use worktree::Worktree;

fn main() -> ExitCode {
    let cli = Cli::parse();
    runner::catch_signals();
    // `run` owns the worktree, so it is gone by the time this returns.
    match run(&cli) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            if let Some(stop) = error.downcast_ref::<runner::Interrupted>() {
                eprintln!("slower: interrupted, the temporary worktree was removed");
                return ExitCode::from(128 + stop.signal as u8);
            }
            eprintln!("slower: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: &Cli) -> Result<u8> {
    let repo = Repo::discover(&std::env::current_dir()?)?;
    let command = runner::shell_command(&cli.command);
    if command.trim().is_empty() {
        bail!("the command is empty");
    }
    for file in [&cli.json, &cli.html].into_iter().flatten() {
        check_can_write(file)?;
    }
    let mut notes = check_uncommitted(&repo, &command, cli.setup.as_deref())?;
    let commits = commits_in_range(&repo, cli)?;
    let rule = Rule {
        threshold: cli.threshold / 100.0,
        noise_factor: cli.noise_factor,
    };
    if cli.runs < 2 {
        notes.push(
            "With --runs 1 the spread of the runs is unknown, so noise can look like a jump."
                .into(),
        );
    }

    let settings = Settings {
        command: command.clone(),
        setup: cli.setup.clone(),
        runs: cli.runs,
        warmup: cli.warmup,
        timeout: Duration::from_secs(cli.timeout),
        subdir: repo.subdir.clone(),
    };
    let worktree = Worktree::create(&repo, &commits[0].hash)?;
    let mut session = Session::new(settings, worktree, Live::new());
    let style = Style::for_stream(std::io::stdout().is_terminal());
    let (width, _) = terminal::size();

    let result = find_changes(&repo, &commits, cli, rule, &mut session);
    let points = session.points();
    // The measuring is over; remove the worktree before reporting. The status
    // line stays until then, so that there is always something to see.
    let Session {
        mut live, worktree, ..
    } = session;
    drop(worktree);
    live.clear();
    let changes = match result {
        Ok(changes) => changes,
        Err(error) => {
            if error.is::<MostlyFailing>() {
                print(&terminal::mostly_failing(&points, &style, width));
                bail!(
                    "{error}.\nCheck the command, add --setup if it needs a build or install \
                     step, or start from a newer --since."
                );
            }
            return Err(error);
        }
    };

    notes.extend(report::cache_note(&points));
    let report = Report {
        slower_version: env!("CARGO_PKG_VERSION"),
        command,
        setup: cli.setup.clone(),
        since: cli.since.clone().unwrap_or(commits[0].short.clone()),
        until: cli.until.clone(),
        runs: cli.runs,
        warmup: cli.warmup,
        rule,
        commits_in_range: commits.len(),
        changes,
        notes,
        with_year: commits.iter().any(|c| !c.date.starts_with(&this_year())),
        commits: points,
        explain_call: (!cli.explain).then(|| {
            let args: Vec<String> = std::env::args_os()
                .skip(1)
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            format!("slower --explain {}", runner::quote_all(&args))
        }),
    };
    print(&terminal::render(&report, &style, width));
    if cli.explain {
        print(&(terminal::explain(&report, &style) + "\n"));
    }
    if let Some(path) = &cli.json {
        let json = serde_json::to_string_pretty(&report)? + "\n";
        std::fs::write(path, json).with_context(|| format!("cannot write {}", path.display()))?;
    }
    if let Some(path) = &cli.html {
        std::fs::write(path, report::html::render(&report))
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok((cli.fail_on_regression && report.found_regression()).into())
}

/// Close enough: it can be off for some hours around New Year.
fn this_year() -> String {
    const SECONDS_PER_YEAR: u64 = 31_556_952;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    format!(
        "{}",
        1970 + now.map_or(0, |t| t.as_secs()) / SECONDS_PER_YEAR
    )
}

/// Unlike `print!`, does not panic when the reader is gone (`slower | head`).
fn print(text: &str) {
    let _ = std::io::stdout().write_all(text.as_bytes());
}

/// Better to find this out before measuring for ten minutes.
fn check_can_write(file: &Path) -> Result<()> {
    let dir = match file.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    if !dir.is_dir() || file.is_dir() {
        bail!("cannot write {}", file.display());
    }
    Ok(())
}

/// Refuses commands that name a file whose current version is not committed,
/// since the checked-out commits would have another version or none.
fn check_uncommitted(repo: &Repo, command: &str, setup: Option<&str>) -> Result<Vec<String>> {
    let uncommitted = repo.uncommitted()?;
    for part in [Some(command), setup].into_iter().flatten() {
        if let Some(file) = git::uncommitted_file_in(part, &repo.subdir, &uncommitted) {
            let path = file.path.trim_end_matches('/');
            let problem = if file.untracked {
                "is not committed, so it does not exist in the commits to be measured"
            } else {
                "has uncommitted changes, which would not be measured"
            };
            bail!(
                "{path} {problem}.\n\
                 Commit it first, or name it by its full path to use your current copy at every \
                 commit:\n  {}",
                repo.root.join(path).display()
            );
        }
    }
    let mut notes = Vec::new();
    if uncommitted.iter().any(|u| !u.untracked) {
        notes.push("Your uncommitted changes were not measured, only commits.".to_string());
    }
    Ok(notes)
}

/// How far back to look when --since is not given.
const DEFAULT_COMMITS: usize = 50;

fn commits_in_range(repo: &Repo, cli: &Cli) -> Result<Vec<Commit>> {
    let until = repo.resolve(&cli.until)?;
    let Some(name) = &cli.since else {
        let since = repo.commits_back(&until, DEFAULT_COMMITS)?;
        if since == until {
            bail!("there is only one commit, so there is nothing to compare");
        }
        return repo.chain(&since, &since, &until);
    };
    let since = repo.resolve(name)?;
    if since == until {
        bail!(
            "--since {name} and --until {} are the same commit",
            cli.until
        );
    }
    if !repo.is_ancestor(&since, &until)? {
        bail!(
            "--since {name} is not an ancestor of --until {0}. Try --since \"$(git merge-base {name} {0})\"",
            cli.until
        );
    }
    repo.chain(&since, &since, &until)
}

fn find_changes(
    repo: &Repo,
    commits: &[Commit],
    cli: &Cli,
    rule: Rule,
    session: &mut Session,
) -> Result<Vec<Change>> {
    let mut chain = Chain {
        session,
        commits,
        inside: Vec::new(),
    };
    let findings = scan::scan(commits.len(), cli.samples, rule, true, &mut chain)?;
    let newest = (0..commits.len())
        .rev()
        .find_map(|i| Some((&commits[i], chain.level(i)?)));

    let mut changes = Vec::new();
    for finding in &findings {
        changes.push(describe(repo, commits, finding)?);
    }
    if cli.all_commits {
        for (change, finding) in changes.iter_mut().zip(&findings) {
            if change.is_pinned() {
                let inside = vec![finding.to];
                if let Some(inner) = look_inside_merge(repo, change, inside, rule, chain.session)? {
                    *change = inner;
                }
            }
        }
    }
    if let Some((newest, level)) = newest {
        for i in 0..findings.len() {
            if findings[i].kind == Kind::Uncertain || !findings[i].is_slowdown() {
                continue;
            }
            let (state, by) = match scan::fate(&findings, i, level, rule) {
                Fate::StillSlow => (State::StillSlow, None),
                Fate::PartlyFixed { by } => (State::PartlyFixed, Some(by)),
                Fate::Fixed { by } => (State::Fixed, by),
            };
            changes[i].now = Some(Now {
                state,
                fixed_by: by.map(|by| changes[by].commit.clone()),
                newest: newest.clone(),
                change: stats::change(findings[i].before, level),
            });
        }
    }
    Ok(changes)
}

fn describe(repo: &Repo, commits: &[Commit], finding: &Finding) -> Result<Change> {
    let (previous, commit) = (&commits[finding.from], &commits[finding.to]);
    let files = if finding.kind == Kind::Step {
        repo.changed_files(&previous.hash, &commit.hash)?
    } else {
        Vec::new()
    };
    Ok(Change {
        slowdown: finding.is_slowdown(),
        kind: finding.kind,
        previous: previous.clone(),
        commit: commit.clone(),
        before: finding.before,
        after: finding.after,
        change: stats::change(finding.before, finding.after),
        suspects: commits[finding.from + 1..=finding.to].to_vec(),
        merged_by: None,
        files,
        now: None,
    })
}

/// If `change` was caused by a merge, scans the merged branch for a jump in
/// the same direction. `None` if there is no such commit.
fn look_inside_merge(
    repo: &Repo,
    change: &Change,
    inside: Vec<usize>,
    rule: Rule,
    session: &mut Session,
) -> Result<Option<Change>> {
    let merge = &change.commit;
    let Some((main, sides)) = merge.parents.split_first() else {
        return Ok(None);
    };
    for (n, side) in sides.iter().enumerate() {
        let Some(base) = repo.merge_base(main, side) else {
            continue;
        };
        let commits = repo.chain(&base, main, side)?;
        let mut inside = inside.clone();
        inside.push(n);
        let mut chain = Chain {
            session: &mut *session,
            commits: &commits,
            inside: inside.clone(),
        };
        let findings = scan::scan(commits.len(), 0, rule, false, &mut chain)?;
        let biggest = findings
            .iter()
            .filter(|f| f.kind == Kind::Step && f.is_slowdown() == change.slowdown)
            .max_by(|a, b| {
                let size = |f: &Finding| (f.after.median - f.before.median).abs();
                size(a).total_cmp(&size(b))
            });
        if let Some(finding) = biggest {
            let mut found = describe(repo, &commits, finding)?;
            if found.is_pinned() {
                inside.push(finding.to);
                if let Some(deeper) = look_inside_merge(repo, &found, inside, rule, session)? {
                    found = deeper;
                }
            }
            found.merged_by = Some(merge.clone());
            return Ok(Some(found));
        }
    }
    Ok(None)
}

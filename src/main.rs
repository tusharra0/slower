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
use std::os::unix::ffi::OsStrExt;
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
    let commits = commits_in_range(&repo, cli, &mut notes)?;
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
    let with_year = commits.iter().any(|c| !c.date.starts_with(&this_year()));
    let changes = match result {
        Ok(changes) => changes,
        Err(error) => {
            if error.is::<MostlyFailing>() {
                print(&terminal::mostly_failing(&points, with_year, &style, width));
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
        with_year,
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
    Ok(match cli.fail_on_regression {
        true if report.found_regression() => 1,
        // Nothing was found, but the newest commit was not checked either.
        true if report.newest_failed() => 2,
        _ => 0,
    })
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
    let target = if file.exists() { file } else { dir };
    let path = std::ffi::CString::new(target.as_os_str().as_bytes())?;
    // SAFETY: `path` is a valid C string for the duration of the call.
    let writable = unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 };
    if !dir.is_dir() || file.is_dir() || !writable {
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

fn commits_in_range(repo: &Repo, cli: &Cli, notes: &mut Vec<String>) -> Result<Vec<Commit>> {
    let until = repo.resolve(&cli.until)?;
    let Some(name) = &cli.since else {
        let since = repo.commits_back(&until, DEFAULT_COMMITS)?;
        let shallow = repo.is_shallow();
        if since == until {
            if shallow {
                bail!(
                    "this is a shallow clone with only one commit. Get the history first: \
                     git fetch --unshallow"
                );
            }
            bail!("there is only one commit, so there is nothing to compare");
        }
        let commits = repo.chain(&[&since], &until)?;
        if shallow && commits.len() <= DEFAULT_COMMITS {
            notes.push(format!(
                "This is a shallow clone, so only the last {} commits were looked at. \
                 git fetch --unshallow gets the rest.",
                commits.len()
            ));
        }
        return Ok(commits);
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
    let commits = repo.chain(&[&since], &until)?;
    let first = &commits[0];
    if first.hash != since {
        // Comparing the main line with a commit on another branch would blame
        // the first commit after it for everything the branch did.
        notes.push(format!(
            "{name} is on a branch that was merged later. The range starts at {} instead, \
             where that branch began.",
            first.short
        ));
    }
    Ok(commits)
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
                let inner = look_inside_merge(repo, change, &[], inside, rule, chain.session)?;
                if let Some(inner) = inner {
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
///
/// `outer` are commits whose history was already there before the merge.
fn look_inside_merge(
    repo: &Repo,
    change: &Change,
    outer: &[&str],
    inside: Vec<usize>,
    rule: Rule,
    session: &mut Session,
) -> Result<Option<Change>> {
    let merge = &change.commit;
    let Some((main, sides)) = merge.parents.split_first() else {
        return Ok(None);
    };
    let known = [outer, &[main.as_str()]].concat();
    for (n, side) in sides.iter().enumerate() {
        let commits = repo.chain(&known, side)?;
        let mut inside = inside.clone();
        inside.push(n);
        let mut chain = Chain {
            session: &mut *session,
            commits: &commits,
            inside: inside.clone(),
        };
        let findings = scan::scan(commits.len(), 0, rule, false, &mut chain)?;
        let mut candidates: Vec<&Finding> = findings
            .iter()
            .filter(|f| f.kind == Kind::Step && f.is_slowdown() == change.slowdown)
            .collect();
        candidates.sort_by(|a, b| {
            let size = |f: &Finding| (f.after.median - f.before.median).abs();
            size(b).total_cmp(&size(a))
        });
        for finding in candidates {
            // Merging the main line into the branch brings its changes along.
            // They were there before `merge`, so they are not what it changed.
            let suspects = &commits[finding.from + 1..=finding.to];
            if brings_in(repo, suspects, &known)? {
                continue;
            }
            let mut found = describe(repo, &commits, finding)?;
            if found.is_pinned() {
                inside.push(finding.to);
                let deeper = look_inside_merge(repo, &found, &known, inside, rule, session)?;
                found = deeper.unwrap_or(found);
            }
            found.merged_by = Some(merge.clone());
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// Whether one of `commits` merges something that `known` already contains.
fn brings_in(repo: &Repo, commits: &[Commit], known: &[&str]) -> Result<bool> {
    for merged in commits.iter().flat_map(|c| c.parents.iter().skip(1)) {
        for known in known {
            if repo.is_ancestor(merged, known)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

//! Read-only questions to the user's repository, through the system `git`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde::Serialize;

use crate::runner::GIT_LOCATION_VARS;
use crate::text::clean;

#[derive(Clone, Debug, Serialize)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub date: String,
    pub author: String,
    pub subject: String,
    #[serde(skip)]
    pub parents: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FileChange {
    pub path: String,
    /// `None` for binary files.
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

pub struct Repo {
    pub root: PathBuf,
    /// The directory `slower` was started in, relative to `root`.
    pub subdir: PathBuf,
}

/// A git command that ignores hooks, does not start background helpers, and is
/// not hit by Ctrl+C in the terminal, so clean-up always gets to finish.
pub fn command(dir: &Path) -> Command {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(["-c", "core.fsmonitor=false"])
        .args(["-c", "log.showSignature=false"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .process_group(0);
    for var in GIT_LOCATION_VARS {
        cmd.env_remove(var);
    }
    cmd
}

/// Runs git and returns its output, or an error with what git said.
pub fn output(cmd: &mut Command) -> Result<String> {
    let out = cmd
        .output()
        .context("cannot run git; is it installed and on PATH?")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("git failed: {}", stderr.trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

const FORMAT: &str = "--format=%H%x1f%P%x1f%h%x1f%ad%x1f%an%x1f%s";

impl Repo {
    pub fn discover(dir: &Path) -> Result<Repo> {
        // The environment is kept here: inside a hook it names the repository.
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .context("cannot run git; is it installed and on PATH?")?;
        if !out.status.success() {
            bail!("not inside a git working tree: {}", dir.display());
        }
        let text = String::from_utf8(out.stdout).context("repository path is not UTF-8")?;
        let root = Path::new(text.trim_end_matches('\n')).canonicalize()?;
        let subdir = dir
            .canonicalize()?
            .strip_prefix(&root)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        Ok(Repo { root, subdir })
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        output(command(&self.root).args(args))
    }

    /// Resolves a branch, tag or hash to a full commit hash.
    pub fn resolve(&self, name: &str) -> Result<String> {
        let spec = format!("{name}^{{commit}}");
        if let Ok(hash) = self.git(&[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &spec,
        ]) {
            // rev-parse echoes --end-of-options in some versions.
            if let Some(hash) = hash.lines().last() {
                return Ok(hash.to_string());
            }
        }
        if self.is_shallow() {
            bail!("no commit called '{name}'. This is a shallow clone, so older history is missing: try `git fetch --unshallow`");
        }
        bail!("no commit called '{name}' in this repository");
    }

    /// Whether older history was left out when cloning, as CI systems do.
    pub fn is_shallow(&self) -> bool {
        self.git(&["rev-parse", "--is-shallow-repository"])
            .is_ok_and(|s| s.trim() == "true")
    }

    /// The commit `n` first-parent steps before `tip`, or the oldest there is.
    pub fn commits_back(&self, tip: &str, n: usize) -> Result<String> {
        let count = format!("--max-count={}", n + 1);
        let list = self.git(&["rev-list", "--first-parent", &count, tip])?;
        Ok(list.lines().last().unwrap_or(tip).to_string())
    }

    pub fn is_ancestor(&self, old: &str, new: &str) -> Result<bool> {
        let status = command(&self.root)
            .args(["merge-base", "--is-ancestor", old, new])
            .stderr(Stdio::null())
            .status()?;
        Ok(status.success())
    }

    /// The first-parent commits up to `tip` that none of `known` contains,
    /// oldest first, after the commit that the first of them was built on.
    pub fn chain(&self, known: &[&str], tip: &str) -> Result<Vec<Commit>> {
        let log = |args: &[&str]| -> Result<Vec<Commit>> {
            let mut all = vec!["log", "--date=short", FORMAT];
            all.extend(args);
            Ok(parse_commits(&self.git(&all)?))
        };
        let mut args = vec!["--first-parent", "--reverse", tip, "--not"];
        args.extend(known);
        args.push("--");
        let mut commits = log(&args)?;
        if let Some(base) = commits.first().and_then(|c| c.parents.first().cloned()) {
            commits.splice(0..0, log(&["-1", &base, "--"])?);
        }
        Ok(commits)
    }

    /// Files that differ between two commits, most changed first.
    pub fn changed_files(&self, from: &str, to: &str) -> Result<Vec<FileChange>> {
        let out = self.git(&[
            "diff-tree",
            "-r",
            "-M",
            "-z",
            "--numstat",
            "--no-ext-diff",
            from,
            to,
        ])?;
        let mut files = parse_numstat(&out);
        files.sort_by_key(|f| std::cmp::Reverse(f.added.unwrap_or(0) + f.removed.unwrap_or(0)));
        Ok(files)
    }

    /// Paths with uncommitted changes, relative to the root. Untracked
    /// directories end in "/". Ignored files are not included.
    pub fn uncommitted(&self) -> Result<Vec<Uncommitted>> {
        Ok(parse_status(&self.git(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=normal",
        ])?))
    }
}

fn parse_commits(log: &str) -> Vec<Commit> {
    log.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(6, '\x1f');
            let mut next = || parts.next();
            Some(Commit {
                hash: next()?.to_string(),
                parents: next()?.split_whitespace().map(str::to_string).collect(),
                short: next()?.to_string(),
                date: next()?.to_string(),
                author: clean(next()?),
                subject: clean(next()?),
            })
        })
        .collect()
}

fn parse_numstat(out: &str) -> Vec<FileChange> {
    let mut fields = out.split('\0');
    let mut files = Vec::new();
    while let Some(field) = fields.next() {
        let mut parts = field.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        // A rename has an empty path here, then the old and new path.
        let path = if path.is_empty() {
            let old = fields.next().unwrap_or_default();
            let new = fields.next().unwrap_or_default();
            format!("{old} => {new}")
        } else {
            path.to_string()
        };
        files.push(FileChange {
            path: clean(&path),
            added: added.parse().ok(),
            removed: removed.parse().ok(),
        });
    }
    files
}

#[derive(Debug, PartialEq)]
pub struct Uncommitted {
    pub path: String,
    pub untracked: bool,
}

fn parse_status(out: &str) -> Vec<Uncommitted> {
    out.split('\0')
        .filter(|entry| entry.len() > 3)
        // A deleted file is still there in the commits.
        .filter(|entry| !entry[..2].contains('D'))
        .map(|entry| Uncommitted {
            path: entry[3..].to_string(),
            untracked: entry.starts_with("??"),
        })
        .collect()
}

/// Finds a file that `command` names but that differs from what is committed,
/// so measuring the commits would not measure what the user means.
pub fn uncommitted_file_in<'a>(
    command: &str,
    subdir: &Path,
    uncommitted: &'a [Uncommitted],
) -> Option<&'a Uncommitted> {
    let words = command
        .split(|c: char| c.is_whitespace() || ";|&()<>\"'`=$".contains(c))
        .filter(|w| !w.is_empty() && !w.starts_with('/'));
    for word in words {
        let Some(path) = normalise(&subdir.join(word)) else {
            continue;
        };
        let hit = uncommitted.iter().find(|u| {
            let whole_dir = u.path.strip_suffix('/').is_some_and(|dir| {
                // A plain word is more likely a task, as in `make test`.
                (path == dir && word.contains('/'))
                    || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
            });
            u.path == path || (u.untracked && whole_dir)
        });
        if hit.is_some() {
            return hit;
        }
    }
    None
}

/// Resolves "." and ".." without looking at the disk. `None` if the path
/// leaves the repository.
fn normalise(path: &Path) -> Option<String> {
    use std::path::Component;
    let mut parts: Vec<&str> = Vec::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Normal(name) => parts.push(name.to_str()?),
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numstat_with_rename_and_binary() {
        let files = parse_numstat("3\t1\ta b.txt\0-\t-\tlogo.png\x002\t0\t\0old.rs\0new.rs\0");
        let got: Vec<_> = files
            .iter()
            .map(|f| (f.path.as_str(), f.added, f.removed))
            .collect();
        assert_eq!(
            got,
            [
                ("a b.txt", Some(3), Some(1)),
                ("logo.png", None, None),
                ("old.rs => new.rs", Some(2), Some(0)),
            ]
        );
    }

    #[test]
    fn subject_may_contain_the_separator() {
        let commits = parse_commits("h\x1fp1 p2\x1fs\x1f2026-01-01\x1fA\x1fx\x1fy\n");
        assert_eq!(commits[0].subject, "x y");
        assert_eq!(commits[0].parents, ["p1", "p2"]);
    }

    #[test]
    fn finds_uncommitted_files_named_by_the_command() {
        let status = parse_status(" M src/a.py\0?? bench.sh\0?? new/\0 D gone.sh\0");
        let find = |cmd: &str, dir: &str| {
            uncommitted_file_in(cmd, Path::new(dir), &status).map(|u| u.path.as_str())
        };
        assert_eq!(find("./bench.sh --fast", ""), Some("bench.sh"));
        assert_eq!(find("cat x|python src/a.py", ""), Some("src/a.py"));
        assert_eq!(find("python a.py", "src"), Some("src/a.py"));
        assert_eq!(find("sh ../bench.sh", "src"), Some("bench.sh"));
        assert_eq!(find("pytest new/test_x.py", ""), Some("new/"));
        assert_eq!(find("pytest ./new", ""), Some("new/"));
        assert_eq!(find("make new", ""), None);
        // Not named exactly, deleted, absolute or outside the repository.
        assert_eq!(find("pytest src", ""), None);
        assert_eq!(find("sh gone.sh", ""), None);
        assert_eq!(find("/abs/bench.sh", ""), None);
        assert_eq!(find("sh ../bench.sh", ""), None);
        assert_eq!(find("npm test", ""), None);
    }
}

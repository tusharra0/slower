//! A temporary checkout that is always removed again.

use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::git::{self, Repo};

/// Removed on drop, whatever the reason for leaving.
pub struct Worktree {
    repo_root: PathBuf,
    /// Holds the checkout and the log; not inside the user's repository.
    temp: PathBuf,
    pub path: PathBuf,
    pub log: PathBuf,
    /// git's own record of this worktree, `.git/worktrees/<name>`.
    record: Option<PathBuf>,
}

impl Worktree {
    pub fn create(repo: &Repo, commit: &str) -> Result<Worktree> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let base = std::env::temp_dir();
        let temp = base.join(format!("slower-{}-{nanos:x}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&temp)
            .with_context(|| format!("cannot create {}", temp.display()))?;
        let temp = temp.canonicalize()?;
        // Same folder name as the original: some tools use it.
        let name = repo.root.file_name().unwrap_or("repo".as_ref());
        let mut tree = Worktree {
            repo_root: repo.root.clone(),
            path: temp.join("tree").join(name),
            log: temp.join("output.log"),
            temp,
            record: None,
        };
        fs::create_dir(tree.temp.join("tree"))?;
        git::output(
            git::command(&repo.root)
                .args(["worktree", "add", "--quiet", "--detach"])
                .arg(&tree.path)
                .arg(commit),
        )
        .context("cannot create a temporary worktree")?;
        let record =
            git::output(git::command(&tree.path).args(["rev-parse", "--absolute-git-dir"]))?;
        tree.record = Some(PathBuf::from(record.trim_end_matches('\n')));
        Ok(tree)
    }

    /// Switches to `commit`. Tracked files are reset and untracked files are
    /// removed; ignored files (build caches, installed packages) stay.
    pub fn checkout(&self, commit: &str) -> Result<()> {
        if self.try_checkout(commit).is_ok() {
            return Ok(());
        }
        // The command may have left read-only directories behind.
        make_writable(&self.path);
        self.try_checkout(commit)
    }

    fn try_checkout(&self, commit: &str) -> Result<()> {
        if let Some(record) = &self.record {
            // Left behind if a git command inside the measured command was
            // killed.
            let _ = fs::remove_file(record.join("index.lock"));
        }
        git::output(
            git::command(&self.path).args(["checkout", "--quiet", "--force", "--detach", commit]),
        )?;
        git::output(git::command(&self.path).args(["clean", "-ffdq"]))?;
        Ok(())
    }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        // Twice --force: also if something locked it.
        let _ = git::output(
            git::command(&self.repo_root)
                .args(["worktree", "remove", "--force", "--force"])
                .arg(&self.path),
        );
        let removed = remove_all(&self.temp);
        // Only this worktree's record; `git worktree prune` could drop records
        // of the user's own worktrees, e.g. on an unmounted disk.
        if let Some(record) = &self.record {
            if record.exists() {
                let _ = fs::remove_dir_all(record);
            }
        }
        if let Err(error) = removed {
            eprintln!(
                "slower: could not remove {}: {error}. You can delete it by hand.",
                self.temp.display()
            );
        }
    }
}

fn remove_all(dir: &Path) -> std::io::Result<()> {
    if fs::remove_dir_all(dir).is_ok() || !dir.exists() {
        return Ok(());
    }
    // Some tools make their caches read-only.
    make_writable(dir);
    fs::remove_dir_all(dir)
}

fn make_writable(dir: &Path) {
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            make_writable(&entry.path());
        }
    }
}

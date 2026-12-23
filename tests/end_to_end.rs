//! Runs the real binary on small git repositories whose timings are known.

use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

/// A repository in its own temporary directory, removed on drop. `slower` puts
/// its worktrees in `tmp`, so leftovers can be checked per test.
struct Sandbox {
    dir: PathBuf,
    repo: PathBuf,
    tmp: PathBuf,
}

impl Sandbox {
    fn new() -> Sandbox {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("slower-test-{}-{id}", std::process::id()));
        let (repo, tmp) = (dir.join("repo"), dir.join("tmp"));
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&tmp).unwrap();
        let sandbox = Sandbox { dir, repo, tmp };
        sandbox.git(&["init", "-q", "-b", "main"]);
        sandbox
    }

    fn command(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(&self.repo)
            .env("TMPDIR", &self.tmp)
            // Independent of the settings of whoever runs the tests.
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test Author")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test Author")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        cmd
    }

    fn git(&self, args: &[&str]) -> String {
        let out = self.command("git").args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", text(&out.stderr));
        text(&out.stdout).trim().to_string()
    }

    fn write(&self, file: &str, content: &str) {
        let path = self.repo.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// One commit per entry, each with a `work.sh` that sleeps that long.
    fn commit_sleeps(&self, sleeps: &[f64]) -> Vec<String> {
        sleeps
            .iter()
            .enumerate()
            .map(|(i, secs)| {
                self.write("work.sh", &format!("sleep {secs}\n"));
                self.write("count.txt", &format!("{}\n", i + 1));
                self.commit(&format!("commit {}", i + 1))
            })
            .collect()
    }

    fn slower(&self, args: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_slower"))
            .args(args)
            .output()
            .unwrap()
    }

    /// Runs with `--json` and returns the parsed report.
    fn report(&self, args: &[&str]) -> Value {
        let file = self.dir.join("report.json");
        let mut all = vec!["--json", file.to_str().unwrap()];
        all.extend(args);
        let out = self.slower(&all);
        assert!(out.status.success(), "{}", text(&out.stderr));
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    }

    /// Everything about the repository that slower must leave alone.
    fn state(&self) -> Vec<String> {
        let mut state: Vec<String> = [
            &["symbolic-ref", "HEAD"][..],
            &["status", "--porcelain", "--ignored"],
            &["diff"],
            &["diff", "--cached"],
            &["for-each-ref"],
            &["stash", "list"],
            &["reflog"],
            &["config", "--local", "--list"],
        ]
        .iter()
        .map(|args| self.git(args))
        .collect();
        state.push(fs::read_to_string(self.repo.join("notes.txt")).unwrap_or_default());
        state
    }

    fn assert_nothing_left(&self) {
        let worktrees = self.git(&["worktree", "list"]);
        assert_eq!(worktrees.lines().count(), 1, "{worktrees}");
        assert!(!self.repo.join(".git/worktrees").exists());
        let left: Vec<_> = fs::read_dir(&self.tmp).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn wait_for(path: &Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(start.elapsed() < Duration::from_secs(20), "{path:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn names_the_slowdown_and_the_later_improvement() {
    let sandbox = Sandbox::new();
    let mut sleeps = vec![0.2; 10];
    sleeps.extend([0.6; 9]);
    sleeps.extend([0.3; 6]);
    let commits = sandbox.commit_sleeps(&sleeps);

    let html = sandbox.dir.join("report.html");
    let report = sandbox.report(&[
        "--since",
        &commits[0],
        "--samples",
        "4",
        "--runs",
        "2",
        "--html",
        html.to_str().unwrap(),
        "--",
        "sh",
        "work.sh",
    ]);
    let changes = report["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2, "{changes:#?}");

    let (slow, fast) = (&changes[0], &changes[1]);
    assert_eq!(slow["commit"]["hash"], commits[10]);
    assert_eq!(
        (&slow["slowdown"], &slow["kind"]),
        (&true.into(), &"step".into())
    );
    assert!((slow["before"]["median"].as_f64().unwrap() - 0.2).abs() < 0.05);
    assert!((slow["after"]["median"].as_f64().unwrap() - 0.6).abs() < 0.05);
    assert_eq!(slow["now"]["state"], "partly_fixed");
    assert_eq!(slow["now"]["fixed_by"]["hash"], commits[19]);
    let files: Vec<_> = slow["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| &f["path"])
        .collect();
    assert_eq!(files, ["count.txt", "work.sh"]);

    assert_eq!(fast["commit"]["hash"], commits[19]);
    assert_eq!(fast["slowdown"], false);

    let measured = report["commits"].as_array().unwrap().len();
    assert!(measured < 25, "measured {measured} of 25");
    let html = fs::read_to_string(html).unwrap();
    assert!(html.contains("<svg") && html.contains(&commits[10][..7]));
    assert!(!html.contains("http"), "the report must not load anything");
    sandbox.assert_nothing_left();
}

#[test]
fn commits_that_fail_are_skipped_and_reported() {
    let sandbox = Sandbox::new();
    let mut commits = sandbox.commit_sleeps(&[0.05; 3]);
    sandbox.write("build.sh", "echo 'no rule to build' >&2; exit 3\n");
    commits.push(sandbox.commit("break the build"));
    sandbox.write("build.sh", "true\n");
    commits.push(sandbox.commit("repair the build"));
    commits.extend(sandbox.commit_sleeps(&[0.3; 2]));

    let args = [
        "--since",
        &commits[0],
        "--setup",
        "if [ -f build.sh ]; then sh build.sh; fi",
    ];
    let report = sandbox.report(&[&args[..], &["--", "sh", "work.sh"]].concat());
    let failed: Vec<_> = report["commits"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| !c["failure"].is_null())
        .collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["hash"], commits[3]);
    assert_eq!(failed[0]["failure"]["reason"], "setup: exit code 3");
    assert_eq!(failed[0]["failure"]["output"][0], "no rule to build");
    assert_eq!(report["changes"][0]["commit"]["hash"], commits[5]);

    let out = sandbox.slower(&[&args[..], &["--explain", "--", "sh", "work.sh"]].concat());
    assert!(text(&out.stdout).contains("skipped (failed: setup: exit code 3)"));
    sandbox.assert_nothing_left();
}

#[test]
fn stops_when_most_commits_fail() {
    let sandbox = Sandbox::new();
    let commits = sandbox.commit_sleeps(&[0.0; 6]);
    let out = sandbox.slower(&["--since", &commits[0], "--", "no-such-program"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("failed at 4 of the 6 commits"));
    assert!(text(&out.stdout).contains("command not found"));
    sandbox.assert_nothing_left();
}

#[test]
fn leaves_the_users_repository_alone() {
    let sandbox = Sandbox::new();
    sandbox.write("notes.txt", "committed\n");
    sandbox.write(".gitignore", "*.log\n");
    // A hook that would leave traces if it ran.
    sandbox.write(".git/hooks/post-checkout", "#!/bin/sh\ntouch \"$0.ran\"\n");
    Command::new("chmod")
        .arg("+x")
        .arg(sandbox.repo.join(".git/hooks/post-checkout"))
        .status()
        .unwrap();
    let commits = sandbox.commit_sleeps(&[0.02, 0.02, 0.02, 0.15]);
    sandbox.git(&["branch", "other"]);
    sandbox.write("staged.txt", "staged\n");
    sandbox.git(&["add", "staged.txt"]);
    sandbox.write("notes.txt", "changed, not committed\n");
    sandbox.write("untracked.txt", "untracked\n");
    sandbox.write("ignored.log", "ignored\n");
    let before = sandbox.state();

    // The command itself also makes a mess, and leaves a process behind.
    let mess = "sh work.sh; echo x > count.txt; echo x > new.txt; mkdir -p ro/d; \
                chmod 500 ro; sleep 60 &";
    let out = sandbox.slower(&["--since", &commits[0], "--", mess]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("Your uncommitted changes were not measured"));

    assert_eq!(sandbox.state(), before);
    assert!(!sandbox.repo.join(".git/hooks/post-checkout.ran").exists());
    sandbox.assert_nothing_left();
}

#[test]
fn cleans_up_after_ctrl_c() {
    interrupt("INT", 130);
}

#[test]
fn cleans_up_after_sigterm() {
    interrupt("TERM", 143);
}

fn interrupt(signal: &str, expected_code: i32) {
    let sandbox = Sandbox::new();
    let commits = sandbox.commit_sleeps(&[0.0; 3]);
    sandbox.write("notes.txt", "not committed\n");
    let before = sandbox.state();
    let started = sandbox.dir.join("started");
    let survived = sandbox.dir.join("survived");
    let work = format!(
        "touch '{}'; (sleep 2; touch '{}') & sleep 30",
        started.display(),
        survived.display()
    );
    let mut child = sandbox
        .command(env!("CARGO_BIN_EXE_slower"))
        .args(["--since", &commits[0], "--", &work])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(&started);
    let begin = Instant::now();
    let kill = Command::new("kill")
        .args(["-s", signal, &child.id().to_string()])
        .status();
    assert!(kill.unwrap().success());
    let status = child.wait().unwrap();
    assert!(begin.elapsed() < Duration::from_millis(1800));
    assert_eq!(status.signal(), None, "must exit by itself");
    assert_eq!(status.code(), Some(expected_code));

    assert_eq!(sandbox.state(), before);
    sandbox.assert_nothing_left();
    std::thread::sleep(Duration::from_millis(2300));
    assert!(!survived.exists(), "a background process outlived slower");
}

#[test]
fn a_hanging_command_times_out() {
    let sandbox = Sandbox::new();
    let commits = sandbox.commit_sleeps(&[0.01, 30.0, 0.01]);
    let report = sandbox.report(&["--since", &commits[0], "--timeout", "1", "--", "sh work.sh"]);
    assert_eq!(
        report["commits"][1]["failure"]["reason"],
        "timed out after 1 s"
    );
    sandbox.assert_nothing_left();
}

#[test]
fn refuses_commands_that_need_uncommitted_files() {
    let sandbox = Sandbox::new();
    let commits = sandbox.commit_sleeps(&[0.01, 0.01]);
    sandbox.write("bench.sh", "sleep 0.01\n");

    let out = sandbox.slower(&["--since", &commits[0], "--", "sh", "bench.sh"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("bench.sh is not committed"));

    // The full path is the documented way around it.
    let full = sandbox.repo.join("bench.sh");
    let out = sandbox.slower(&["--since", &commits[0], "--", "sh", full.to_str().unwrap()]);
    assert!(out.status.success(), "{}", text(&out.stderr));

    sandbox.write("work.sh", "sleep 0.02\n");
    let out = sandbox.slower(&["--since", &commits[0], "--", "sh work.sh | cat"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("work.sh has uncommitted changes"));
    sandbox.assert_nothing_left();
}

#[test]
fn all_commits_looks_inside_the_merge() {
    let sandbox = Sandbox::new();
    let base = sandbox.commit_sleeps(&[0.05, 0.05]);
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    sandbox.write("a.txt", "a\n");
    sandbox.commit("harmless");
    sandbox.write("work.sh", "sleep 0.3\n");
    let culprit = sandbox.commit("slow on a branch");
    sandbox.write("b.txt", "b\n");
    sandbox.commit("harmless too");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.write("c.txt", "c\n");
    sandbox.commit("on main");
    sandbox.git(&["merge", "-q", "--no-ff", "-m", "merge feature", "feature"]);
    let merge = sandbox.git(&["rev-parse", "HEAD"]);

    let args = ["--since", &base[0], "--", "sh", "work.sh"];
    let report = sandbox.report(&args);
    assert_eq!(report["changes"][0]["commit"]["hash"], merge);
    assert_eq!(report["commits_in_range"], 4);

    let report = sandbox.report(&[&["--all-commits"], &args[..]].concat());
    assert_eq!(report["changes"].as_array().unwrap().len(), 1);
    assert_eq!(report["changes"][0]["commit"]["hash"], culprit);
    assert_eq!(report["changes"][0]["merged_by"]["hash"], merge);
}

#[test]
fn exit_code_reflects_a_regression_only_on_request() {
    let sandbox = Sandbox::new();
    let commits = sandbox.commit_sleeps(&[0.05, 0.05, 0.3]);
    let run = |extra: &[&str], since: &str, until: &str| {
        let args = [
            extra,
            &["--since", since, "--until", until, "--", "sh", "work.sh"],
        ];
        sandbox.slower(&args.concat()).status.code()
    };
    assert_eq!(run(&[], &commits[0], "HEAD"), Some(0));
    let fail = ["--fail-on-regression"];
    assert_eq!(run(&fail, &commits[0], "HEAD"), Some(1));
    assert_eq!(run(&fail, &commits[0], &commits[1]), Some(0));
}

#[test]
fn works_from_a_subdirectory_and_inside_a_git_hook() {
    let sandbox = Sandbox::new();
    let mut hashes = Vec::new();
    for secs in ["0.05", "0.3"] {
        sandbox.write("pkg/bench.sh", &format!("sleep {secs}\n"));
        hashes.push(sandbox.commit(secs));
    }
    sandbox.write("other.txt", "committed\n");
    hashes.push(sandbox.commit("add other.txt"));
    sandbox.write("other.txt", "not committed\n");
    let git_dir = sandbox.repo.join(".git");
    let file = sandbox.dir.join("out.json");
    let out = sandbox
        .command(env!("CARGO_BIN_EXE_slower"))
        .current_dir(sandbox.repo.join("pkg"))
        .env("GIT_DIR", &git_dir)
        .env("GIT_WORK_TREE", &sandbox.repo)
        .env("GIT_INDEX_FILE", git_dir.join("index"))
        .args(["--since", &hashes[0], "--json", file.to_str().unwrap()])
        // Would reset the user's files if it reached the wrong repository.
        .args(["--", "sh bench.sh && git reset -q --hard"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let report: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(sandbox.git(&["status", "--porcelain"]), "M other.txt");
    assert_eq!(report["changes"][0]["commit"]["hash"], hashes[1]);
    sandbox.assert_nothing_left();
}

#[test]
fn short_form_needs_no_options() {
    let sandbox = Sandbox::new();
    // More than the default 50 commits, all fast, then a slow script that takes
    // an option of its own.
    let commits = sandbox.commit_sleeps(&[0.0; 56]);
    sandbox.write(
        "work.sh",
        "test \"$1 $2 $3\" = '--runs -- 9' && sleep 0.2\n",
    );
    let args = [
        "--samples",
        "0",
        "--runs",
        "2",
        "sh",
        "work.sh",
        "--runs",
        "--",
        "9",
    ];
    let out = sandbox.slower(&args);
    assert_eq!(out.status.code(), Some(2), "work.sh is not committed yet");
    let slow = sandbox.commit("slow");

    let report = sandbox.report(&args);
    assert_eq!(report["commits_in_range"], 51);
    assert_eq!(report["commits"][0]["hash"], commits[6]);
    assert_eq!(report["command"], "sh work.sh --runs -- 9");
    assert_eq!(report["changes"][0]["commit"]["hash"], slow);

    let out = sandbox.slower(&["--sinc", "v1", "sh", "work.sh"]);
    assert!(text(&out.stderr).contains("unexpected argument '--sinc'"));
    sandbox.assert_nothing_left();
}

#[test]
fn answers_in_plain_words_and_shows_no_early_timings() {
    let sandbox = Sandbox::new();
    sandbox.commit_sleeps(&[0.05, 0.05, 0.2, 0.2, 0.05]);

    let out = sandbox.slower(&["--runs", "2", "sh", "work.sh"]);
    let stdout = text(&out.stdout);
    let first = stdout.lines().find(|l| !l.is_empty()).unwrap();
    assert!(first.starts_with("  sh work.sh got "), "{stdout}");
    assert!(first.contains("x slower in "), "{stdout}");
    assert!(first.contains(" \"commit 3\" ("), "{stdout}");
    for words in ["SLOWER HERE", "FASTER HERE", "back to the starting speed"] {
        assert!(stdout.contains(words), "{words}: {stdout}");
    }
    assert!(stdout.lines().count() <= 30, "{stdout}");

    let stderr = text(&out.stderr);
    assert_eq!(stderr.matches("slower: checked ").count(), 5, "{stderr}");
    assert!(!stderr.contains(" ms"), "{stderr}");

    // --explain adds its part after the same report.
    let out = sandbox.slower(&["--runs", "2", "--explain", "sh", "work.sh"]);
    let stdout = text(&out.stdout);
    let (report, explanation) = stdout.split_once("  Commits measured, and why\n").unwrap();
    assert!(report.contains("SLOWER HERE") && report.contains("  Now:"));
    assert!(explanation.contains("\n  Neighbours compared\n"));
    sandbox.assert_nothing_left();
}

#[test]
fn explains_bad_ranges() {
    let sandbox = Sandbox::new();
    let commits = sandbox.commit_sleeps(&[0.0, 0.0]);
    let stderr = |args: &[&str]| {
        let out = sandbox.slower(&[args, &["--", "true"]].concat());
        assert_eq!(out.status.code(), Some(2));
        text(&out.stderr)
    };
    assert!(stderr(&["--since", "v9"]).contains("no commit called 'v9'"));
    assert!(stderr(&["--since", "HEAD"]).contains("same commit"));
    assert!(stderr(&["--since", "HEAD", "--until", &commits[0]]).contains("not an ancestor"));
    sandbox.assert_nothing_left();
}

#[test]
fn does_not_call_it_fine_when_the_newest_commits_fail() {
    let sandbox = Sandbox::new();
    let good = sandbox.commit_sleeps(&[0.03, 0.03, 0.03]);
    sandbox.write("work.sh", "sleep 5\n");
    sandbox.commit("hangs");
    let args = ["--timeout", "1", "--", "sh", "work.sh"];

    let out = sandbox.slower(&args);
    let shown = text(&out.stdout);
    let after = format!("could not be measured after {}", &good[2][..7]);
    assert!(shown.contains(&after), "{shown}");
    assert_eq!(out.status.code(), Some(0));
    let out = sandbox.slower(&[&["--fail-on-regression"], &args[..]].concat());
    assert_eq!(out.status.code(), Some(2));

    // One commit alone cannot be compared with anything.
    let out = sandbox.slower(&[&["--since", "HEAD~1"], &args[..]].concat());
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("failed at 1 of the 2 commits"));
}

#[test]
fn a_branch_that_merged_main_is_not_blamed_for_main() {
    let sandbox = Sandbox::new();
    sandbox.commit_sleeps(&[0.05]);
    sandbox.git(&["checkout", "-q", "-b", "feature"]);
    sandbox.write("a.txt", "a\n");
    sandbox.commit("harmless");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.write("work.sh", "sleep 0.2\n");
    let on_main = sandbox.commit("slow on main");
    sandbox.git(&["checkout", "-q", "feature"]);
    sandbox.git(&["merge", "-q", "-m", "merge main into feature", "main"]);
    sandbox.write("work.sh", "sleep 0.3\n");
    let on_branch = sandbox.commit("slower on the branch");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.write("b.txt", "b\n");
    sandbox.commit("on main");
    sandbox.git(&["merge", "-q", "--no-ff", "-m", "merge feature", "feature"]);

    let report = sandbox.report(&["--all-commits", "--", "sh", "work.sh"]);
    let changes = report["changes"].as_array().unwrap();
    let blamed: Vec<_> = changes.iter().map(|c| &c["commit"]["hash"]).collect();
    assert_eq!(blamed, [on_main.as_str(), on_branch.as_str()]);

    let out = sandbox.slower(&["--all-commits", "--", "sh", "work.sh"]);
    let shown = text(&out.stdout);
    let caption = "Time at 4 of 4 commits, and 3 on merged branches, oldest first.";
    assert!(shown.contains(caption), "{shown}");
}

#[test]
fn a_range_that_starts_on_a_merged_branch_follows_the_main_line() {
    let sandbox = Sandbox::new();
    let base = sandbox.commit_sleeps(&[0.03]);
    sandbox.git(&["checkout", "-q", "-b", "release"]);
    sandbox.write("work.sh", "sleep 0.2\n");
    sandbox.commit("slow on the branch");
    sandbox.git(&["tag", "v1"]);
    sandbox.write("work.sh", "sleep 0.03\n");
    sandbox.commit("fast again");
    sandbox.git(&["checkout", "-q", "main"]);
    sandbox.write("a.txt", "a\n");
    sandbox.commit("harmless");
    sandbox.git(&["merge", "-q", "--no-ff", "-m", "merge release", "release"]);

    let report = sandbox.report(&["--since", "v1", "--", "sh", "work.sh"]);
    assert_eq!(report["changes"].as_array().unwrap().len(), 0, "{report}");
    assert_eq!(report["commits"][0]["hash"], base[0]);
    let note = report["notes"][0].as_str().unwrap();
    assert!(note.starts_with("v1 is on a branch"), "{note}");
}

#[test]
fn a_command_that_wants_the_terminal_fails_at_once() {
    let sandbox = Sandbox::new();
    sandbox.commit_sleeps(&[0.01, 0.01]);
    let start = Instant::now();
    let inner = format!("{} 'read x </dev/tty'", env!("CARGO_BIN_EXE_slower"));
    // `script` gives it a terminal. Its options differ outside Linux.
    if !cfg!(target_os = "linux") || Command::new("script").arg("-V").output().is_err() {
        return;
    }
    let out = sandbox
        .command("script")
        .args(["-qec", &inner, "/dev/null"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        text(&out.stdout).contains("/dev/tty"),
        "{}",
        text(&out.stdout)
    );
    assert!(start.elapsed() < Duration::from_secs(10));
    sandbox.assert_nothing_left();
}

#[test]
fn read_only_leftovers_do_not_break_later_commits() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "work.sh",
        "mkdir -p cache && touch cache/file; chmod 555 cache\n",
    );
    sandbox.commit("one");
    for i in 0..3 {
        sandbox.write("count.txt", &format!("{i}\n"));
        sandbox.commit("next");
    }
    // Root may write anywhere, so as root this cannot fail.
    let report = sandbox.report(&["--", "sh", "work.sh"]);
    for commit in report["commits"].as_array().unwrap() {
        assert!(commit["failure"].is_null(), "{commit}");
    }
    sandbox.assert_nothing_left();
}

#[test]
fn a_task_may_share_its_name_with_an_untracked_folder() {
    let sandbox = Sandbox::new();
    sandbox.write("run.sh", "sleep 0.01\n");
    sandbox.commit("one");
    sandbox.write("a.txt", "a\n");
    sandbox.commit("two");
    sandbox.write("test/new.txt", "x\n");
    let out = sandbox.slower(&["sh", "run.sh", "test"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = sandbox.slower(&["sh", "run.sh", "test/new.txt"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn a_shallow_clone_says_how_to_get_the_history() {
    let sandbox = Sandbox::new();
    sandbox.commit_sleeps(&[0.01, 0.01, 0.01]);
    let clone = |depth: &str| {
        let url = format!("file://{}", sandbox.repo.display());
        let to = sandbox.dir.join(format!("clone{depth}"));
        sandbox.git(&["clone", "-q", "--depth", depth, &url, to.to_str().unwrap()]);
        let mut slower = sandbox.command(env!("CARGO_BIN_EXE_slower"));
        slower.current_dir(to).args(["sh", "work.sh"]);
        slower.output().unwrap()
    };
    let out = clone("1");
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("git fetch --unshallow"));
    let out = clone("2");
    assert!(out.status.success());
    let shown = text(&out.stdout);
    assert!(
        shown.contains("shallow clone, so only the last 2"),
        "{shown}"
    );
}

#[test]
fn a_command_of_several_lines_stays_on_one_line_in_the_report() {
    let sandbox = Sandbox::new();
    sandbox.commit_sleeps(&[0.01, 0.01]);
    let out = sandbox.slower(&["sh work.sh\ntrue"]);
    let shown = text(&out.stdout);
    assert!(shown.contains("in sh work.sh true:"), "{shown}");
}

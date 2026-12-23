//! Runs shell commands: timing, timeouts and Ctrl+C.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

/// The signal that asked us to stop, or 0.
static STOP_SIGNAL: AtomicI32 = AtomicI32::new(0);

/// How long a command gets to exit after SIGTERM before SIGKILL.
const GRACE: Duration = Duration::from_secs(2);

/// Variables that point git at a repository. They are set inside git hooks,
/// and would make commands in the worktree act on the user's repository.
pub const GIT_LOCATION_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_PREFIX",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
];

#[derive(Debug)]
pub struct Interrupted {
    pub signal: i32,
}

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "interrupted")
    }
}

impl std::error::Error for Interrupted {}

extern "C" fn on_signal(signal: libc::c_int) {
    STOP_SIGNAL.store(signal, Ordering::SeqCst);
}

/// Turns SIGINT, SIGTERM and SIGHUP into a flag, so that the worktree is
/// removed by ordinary clean-up code instead of being left behind.
pub fn catch_signals() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only stores to an atomic, and both structs are
        // valid for the duration of the calls.
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, std::ptr::null(), &mut old);
            // Keep ignoring what the caller ignores, e.g. under nohup.
            if old.sa_sigaction == libc::SIG_IGN {
                continue;
            }
            let mut new: libc::sigaction = std::mem::zeroed();
            new.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            libc::sigemptyset(&mut new.sa_mask);
            libc::sigaction(signal, &new, std::ptr::null_mut());
        }
    }
}

pub fn check_interrupted() -> Result<()> {
    match STOP_SIGNAL.load(Ordering::SeqCst) {
        0 => Ok(()),
        signal => Err(Interrupted { signal }.into()),
    }
}

pub enum Outcome {
    Finished(Duration),
    Failed(String),
}

/// Runs `command` with `sh -c` in `dir` and returns the wall-clock time.
///
/// Output goes to `log`. The command gets its own session, and so its own
/// process group: a timeout or Ctrl+C also stops whatever it started, and a
/// command that asks for a password fails instead of waiting for the terminal.
pub fn run_shell(command: &str, dir: &Path, log: &Path, timeout: Duration) -> Result<Outcome> {
    check_interrupted()?;
    let out = File::create(log).with_context(|| format!("cannot write {}", log.display()))?;
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    // SAFETY: setsid is async-signal-safe and touches no memory.
    unsafe {
        cmd.pre_exec(|| match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    for var in GIT_LOCATION_VARS {
        cmd.env_remove(var);
    }

    let start = Instant::now();
    let mut child = cmd.spawn().context("cannot start sh")?;
    let pid = child.id() as libc::pid_t;

    // The main thread blocks until the command exits, which is more precise
    // than polling. This thread handles the timeout and Ctrl+C.
    let (done, wait_done) = mpsc::channel::<()>();
    let watcher = std::thread::spawn(move || watch(pid, start, timeout, &wait_done));

    wait_without_reaping(pid);
    let elapsed = start.elapsed();
    drop(done);
    let timed_out = watcher.join().unwrap_or(false);
    // Stop background processes the command left running; they would slow down
    // later runs and hold on to the worktree. The child is not reaped yet, so
    // its process group id cannot have been reused.
    signal_group(pid, libc::SIGKILL);
    let status = child.wait()?;

    check_interrupted()?;
    Ok(if timed_out {
        Outcome::Failed(format!("timed out after {} s", timeout.as_secs()))
    } else if status.success() {
        Outcome::Finished(elapsed)
    } else {
        Outcome::Failed(describe(status))
    })
}

/// Returns whether the command was stopped because of the timeout.
fn watch(pid: libc::pid_t, start: Instant, timeout: Duration, done: &mpsc::Receiver<()>) -> bool {
    let poll = Duration::from_millis(50);
    let timed_out = loop {
        let left = timeout.saturating_sub(start.elapsed());
        match done.recv_timeout(poll.min(left)) {
            Err(RecvTimeoutError::Timeout) => {}
            _ => return false,
        }
        if STOP_SIGNAL.load(Ordering::SeqCst) != 0 {
            break false;
        }
        if start.elapsed() >= timeout {
            break true;
        }
    };
    signal_group(pid, libc::SIGTERM);
    if let Err(RecvTimeoutError::Timeout) = done.recv_timeout(GRACE) {
        signal_group(pid, libc::SIGKILL);
    }
    timed_out
}

/// Blocks until the child exits but leaves it as a zombie, so its pid stays
/// valid for the watcher.
fn wait_without_reaping(pid: libc::pid_t) {
    loop {
        // SAFETY: `info` is a valid out-pointer for waitid.
        let result = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        let interrupted = std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted;
        if result == 0 || !interrupted {
            return;
        }
    }
}

fn signal_group(pid: libc::pid_t, signal: libc::c_int) {
    // SAFETY: plain system call. Failure means the group is already gone.
    unsafe {
        libc::killpg(pid, signal);
    }
}

fn describe(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(127), _) => "exit code 127, command not found".to_string(),
        (Some(code), _) => format!("exit code {code}"),
        (None, Some(signal)) => format!("killed by signal {signal}"),
        (None, None) => "failed".to_string(),
    }
}

/// The last few non-empty lines a command printed.
pub fn log_tail(log: &Path, lines: usize) -> Vec<String> {
    const MAX_BYTES: i64 = 8192;
    let mut bytes = Vec::new();
    if let Ok(mut file) = File::open(log) {
        if file.seek(SeekFrom::End(-MAX_BYTES)).is_err() {
            let _ = file.seek(SeekFrom::Start(0));
        }
        let _ = file.read_to_end(&mut bytes);
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut tail: Vec<String> = text
        .lines()
        .rev()
        .map(crate::text::clean)
        .filter(|l| !l.trim().is_empty())
        .take(lines)
        .collect();
    tail.reverse();
    tail
}

/// Joins arguments into a shell command. A single argument is taken as shell
/// code, so pipelines work; several are quoted so each stays one argument.
pub fn shell_command(args: &[String]) -> String {
    match args {
        [only] => only.clone(),
        many => quote_all(many),
    }
}

pub fn quote_all(args: &[String]) -> String {
    let quoted: Vec<String> = args.iter().map(|a| quote(a)).collect();
    quoted.join(" ")
}

fn quote(arg: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./=:,@%+".contains(c);
    if !arg.is_empty() && arg.chars().all(plain) {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_argument_is_shell_code_and_several_are_quoted() {
        let args = |a: &[&str]| shell_command(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(args(&["a | b && c"]), "a | b && c");
        assert_eq!(args(&["npm", "test"]), "npm test");
        assert_eq!(args(&["./x", "a b", "it's", ""]), r"./x 'a b' 'it'\''s' ''");
        assert_eq!(args(&["sh", "-c", "a && b"]), "sh -c 'a && b'");
    }
}

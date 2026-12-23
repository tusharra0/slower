use std::path::PathBuf;

use clap::Parser;

/// Find the commit that made your tests, build or script slower.
///
/// Checks out commits in a temporary worktree, times the command at each one,
/// and reports where the time jumped. Your working tree and branch are not
/// touched.
#[derive(Parser, Debug)]
#[command(version, max_term_width = 90, after_help = EXAMPLES)]
pub struct Cli {
    /// Oldest commit of the range (branch, tag or hash) [default: 50 commits back]
    #[arg(long, value_name = "REF")]
    pub since: Option<String>,

    /// Newest commit of the range
    #[arg(long, value_name = "REF", default_value = "HEAD")]
    pub until: String,

    /// Command to run at each commit before measuring, e.g. "npm ci"
    #[arg(long, value_name = "CMD")]
    pub setup: Option<String>,

    /// Commits to measure in the first pass, besides the oldest and newest
    #[arg(long, value_name = "N", default_value_t = 12)]
    pub samples: usize,

    /// Measured runs per commit
    #[arg(long, value_name = "N", default_value_t = 3, value_parser = at_least_one)]
    pub runs: usize,

    /// Unmeasured runs before them
    #[arg(long, value_name = "N", default_value_t = 1)]
    pub warmup: usize,

    /// Smallest change that counts as a jump, in percent
    #[arg(long, value_name = "PCT", default_value_t = 10.0, value_parser = positive)]
    pub threshold: f64,

    /// A jump must also exceed this many times the spread of the runs
    #[arg(long, value_name = "X", default_value_t = 3.0, value_parser = positive)]
    pub noise_factor: f64,

    /// When a merge made it slower, look for the commit inside the merged branch
    #[arg(long)]
    pub all_commits: bool,

    /// Time limit for each run, and for --setup, in seconds
    #[arg(long, value_name = "SECS", default_value_t = 600, value_parser = clap::value_parser!(u64).range(1..))]
    pub timeout: u64,

    /// Write all measurements to a JSON file
    #[arg(long, value_name = "FILE")]
    pub json: Option<PathBuf>,

    /// Write a self-contained HTML report
    #[arg(long, value_name = "FILE")]
    pub html: Option<PathBuf>,

    /// Exit with code 1 if a slowdown is found, even one that was fixed later
    #[arg(long)]
    pub fail_on_regression: bool,

    /// Also print which commits were measured, why, and how they compared
    #[arg(long)]
    pub explain: bool,

    /// The command to time, after all options. Quote it as one argument to use
    /// pipes or &&
    #[arg(trailing_var_arg = true, required = true, value_name = "COMMAND")]
    pub command: Vec<String>,
}

const EXAMPLES: &str = "Examples:
  slower ./work.sh
  slower npm test
  slower --since v1.2.0 --setup 'npm ci' npm run build
  slower --since HEAD~80 'cargo clean && cargo build'

Exit codes: 0 done, 1 slowdown found (with --fail-on-regression), 2 error or
newest commit not measurable (with --fail-on-regression), 130 interrupted.";

fn at_least_one(s: &str) -> Result<usize, String> {
    match s.parse() {
        Ok(n) if n >= 1 => Ok(n),
        _ => Err("must be a whole number, 1 or more".to_string()),
    }
}

fn positive(s: &str) -> Result<f64, String> {
    match s.parse::<f64>() {
        Ok(x) if x > 0.0 && x.is_finite() => Ok(x),
        _ => Err("must be a number above 0".to_string()),
    }
}

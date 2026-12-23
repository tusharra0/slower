![slower finds the commit that slowed down a script](demo/demo.gif)

# slower

Find the commit that made your tests, build or script slower.

```
slower --since v1.2.0 -- npm test
```

It checks out commits from your history in a temporary worktree, times the
command at each one, and prints a timeline. Where the time jumps, it narrows the
range down to the commit that caused it, and tells you whether it was fixed
later. It works with any shell command, and needs only git.

## Install

Linux and macOS, with a recent stable [Rust](https://rustup.rs). From a clone of
this repository:

```
cargo install --path .
```

## Use

```
slower --since v1.2.0 -- npm test
slower --since main~50 --setup "npm ci" -- npm run build
slower --since HEAD~80 -- 'cargo clean && cargo build'
```

`--since` is the oldest commit to look at. Everything after `--` is the command;
quote it as one argument to use pipes or `&&`. It runs in the same subdirectory
you started `slower` in.

| Option | Default | |
|---|---|---|
| `--since <ref>` | required | Oldest commit of the range |
| `--until <ref>` | `HEAD` | Newest commit of the range |
| `--setup <cmd>` | | Runs at each commit before measuring, e.g. `npm ci` |
| `--samples <n>` | 12 | Commits measured in the first pass, besides both ends |
| `--runs <n>` | 3 | Measured runs per commit |
| `--warmup <n>` | 1 | Unmeasured runs before them |
| `--threshold <pct>` | 10 | Smallest change that counts as a jump |
| `--noise-factor <x>` | 3 | A jump must also exceed this many times the spread |
| `--all-commits` | | If a merge made it slower, look inside the merged branch |
| `--timeout <secs>` | 600 | Limit for each run, and for `--setup` |
| `--json <file>` | | All measurements as JSON |
| `--html <file>` | | One self-contained HTML file with the timeline |
| `--fail-on-regression` | | Exit with 1 if a slowdown is found, even one fixed later |
| `--explain` | | Print which commits were measured, why, and how they compared |

## Example

This is the run in the recording above. The history has 36 commits; the numbers
are from a shared virtual machine.

```
$ slower --since v1.0.0 --samples 6 --runs 5 -- ./work.sh

  ./work.sh
  v1.0.0..HEAD, measured 12 of 36 commits, median of 5 runs

  db294a8  2026-01-05    72 ms  ███▍             Print a sales report
  c272ae0  2026-01-10    67 ms  ███▏             List requirements
  07f47da  2026-01-15    68 ms  ███▏             Answer the refunds question
  e25b545  2026-01-20    63 ms  ██▉              Document the sold field
  cfd0bdc  2026-01-21    62 ms  ██▉              Link to the docs
  5a3e945  2026-01-22   318 ms  ██████████████▊  << +409%  Check orders agai...
  ea802a9  2026-01-25   323 ms  ███████████████  Extend the style guide
  c2e82af  2026-01-30   311 ms  ██████████████▍  Ignore temporary files
  2105d08  2026-02-01   285 ms  █████████████▎   One sentence per line
  71bdbae  2026-02-02   117 ms  █████▌           << -59%  Search less of the...
  44f15c4  2026-02-04   102 ms  ████▊            State the license
  dd6bd36  2026-02-09   103 ms  ████▊            Bump version to 1.1

  Slower: 5a3e945  62 ms -> 318 ms  (+409%)
    Check orders against the catalog
    Demo Dev, 2026-01-22
    Partly fixed by 71bdbae, still +65% at the newest commit.
    Changed files:
      lib/catalog.awk  +10 -0
      lib/report.awk   +2 -0
      work.sh          +1 -1
      CHANGELOG.md     +1 -0

  Faster: 71bdbae  285 ms -> 117 ms  (-59%)
    Search less of the catalog per order
    Demo Dev, 2026-02-02
    Changed files:
      lib/catalog.awk  +1 -1
      CHANGELOG.md     +1 -0
```

To try it yourself:

```
demo/make-demo-repo.sh /tmp/sales
cd /tmp/sales
slower --since v1.0.0 -- ./work.sh
```

The `--html` report, from another run on the same repository:

![HTML report with a line chart of run time per commit](demo/report.png)

## How it finds the jump

1. **First pass.** Measure both ends of the range and `--samples` commits spread
   evenly between them. Each commit gets the warm-up runs, then `--runs` measured
   ones. Its time is the median; its spread is the median absolute deviation.
2. **Compare neighbours.** A jump must pass three tests. The change is over
   `--threshold`. It is over `--noise-factor` times the larger spread of the two
   commits, which is never taken as less than 1 ms or 1%. And the fastest run
   shows at least half of it: other load only makes runs slower, so if the fastest
   run did not move, the code probably did not get slower.
3. **Narrow down.** Inside each interval with a jump, measure the middle commit
   and continue in the half that holds the jump, or in both.
4. **Confirm.** Measure the commit and the one before it again, up to two more
   rounds. If the change does not hold with all runs together, it is dropped or
   reported as uncertain instead of blamed on a commit.

If the time crept up over many commits and none stands out, it says that instead
of picking one. `--explain` shows every run and every comparison.

By default only first-parent commits are looked at, so a merged branch counts as
one step. With `--all-commits`, a merge that caused a jump is searched too.

## What it does to your repository

The working tree, index, branches and stash are not touched. Commits are checked
out with `git worktree` in the system's temporary directory (set `TMPDIR` to
change it), without running git hooks. The worktree is removed at the end, also
after an error or Ctrl+C. If `slower` itself is killed with `kill -9`, remove it
with `git worktree list` and `git worktree remove --force <path>`.

Only commits are measured. If the command names a file with uncommitted changes,
`slower` refuses to start. To run your current copy of a benchmark script at
every commit, give its full path.

## Limits

- **Cached builds.** Untracked files are removed between commits, but ignored
  ones such as `node_modules` or `target` are kept. A command like `cargo build`
  is then done after the warm-up run, and the measured runs do nothing. Clear the
  cache in the command: `'cargo clean && cargo build'`. You get a note when it
  looks like this happened.
- **Noise.** This is wall-clock time, so other programs affect it. On a busy
  machine a real change can come out as uncertain, and once in a while a harmless
  commit can be blamed. Use more `--runs` and a quiet machine for small changes.
  Commands that take only a few milliseconds are hard to judge.
- **Missed bumps.** A slowdown that starts and ends between two commits of the
  first pass is not seen. Raise `--samples` to look closer.
- **Commits that fail** are skipped. If they surround the jump, you get a list of
  suspects instead of one commit. If more than half of the first pass fails,
  `slower` stops.
- **Old commits, today's machine.** Commits run with the tools and services you
  have now, and `--setup` may download dependencies.
- The command runs with your permissions. If it changes things outside its
  directory, such as a shared database or git config, those changes are real.
- Windows is not supported. The tests have been run on Linux; the macOS build has
  only been type-checked.

## How it differs

Descriptions are from each project's README or source in December 2026.

- [benchy](https://github.com/HauLTCE/benchy) is the closest. It compares two
  refs in worktrees with proper significance tests, and `benchy bisect` finds the
  first slow commit between a good and a bad ref. It needs the bad ref to be slow
  and returns one commit. `slower` surveys the range first, so it can find
  several jumps, and ones that were already fixed, and it draws the timeline. To
  compare just two versions carefully, use benchy.
- [flamelapse](https://github.com/Ar-maan05/flamelapse) also shows speed across
  the history and pins jumps to commits. It counts CPU instructions with
  Valgrind, which is far more repeatable than timing, but is meant for native
  programs and needs Linux or Docker. `slower` times any command.
- [perf-bisect](https://github.com/KurtWeston/perf-bisect) describes bisecting
  with a benchmark command and a threshold.
- [git-bisect-helper](https://github.com/sebastian-corral/git-bisect-helper)
  plans a wrapper around `git bisect run`; its README says it is in early
  development.
- [github-action-benchmark](https://github.com/benchmark-action/github-action-benchmark)
  and [Bencher](https://github.com/bencherdev/bencher) track benchmarks over time
  in CI. They catch slowdowns as they arrive, if you set them up beforehand.
  `slower` is for afterwards.
- [hyperfine](https://github.com/sharkdp/hyperfine) is the tool for benchmarking
  commands against each other. It can switch branches in a setup step, but does
  not search the history.

## Development

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

`demo/record.sh` makes the recording again.

## License

[MIT](LICENSE)

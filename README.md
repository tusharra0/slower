# slower

Find the commit that made your tests, build or script slower.

Your test suite used to take 20 seconds and now takes a minute. Which commit did
that? Run this in your repository:

```
slower npm test
```

`slower` goes through your git history, times the command at different commits, and
tells you which one made it slow. It works with any shell command.

## Example

```
$ slower ./work.sh

  ./work.sh got 5.4x slower in 85e0faa "Validate orders" (Jan 18).

  Time at 16 of 24 commits, oldest first. Median of 3 runs.
  db294a8  Jan 5     55 ms  ███████▌                                               Print a sales report
  af50570  Jan 7     60 ms  ████████▏                                              Document the item field
  1678447  Jan 9     58 ms  ███████▉                                               Start a changelog
  251cba4  Jan 10    55 ms  ███████▍                                               Add an editorconfig
  7728a33  Jan 12    66 ms  █████████                                              Update changelog
  19ded3b  Jan 14    62 ms  ████████▍                                              Add a style guide
  4242bae  Jan 16    54 ms  ███████▍                                               Document the sold field
  2d3607b  Jan 17    54 ms  ███████▍                                               Link to the docs
  85e0faa  Jan 18   295 ms  ████████████████████████████████████████  SLOWER HERE  Validate orders
  6b86cd8  Jan 19   279 ms  █████████████████████████████████████▉                 Explain unknown items
  86b9d6d  Jan 21   269 ms  ████████████████████████████████████▌                  Update changelog
  f026e87  Jan 22   291 ms  ███████████████████████████████████████▌               Answer exports question
  9d2b322  Jan 23   104 ms  ██████████████▏                           FASTER HERE  Speed up validation
  57cf248  Jan 24   104 ms  ██████████████▏                                        Answer speed question
  89da1d0  Jan 26   107 ms  ██████████████▌                                        Document the sum
  724c3c2  Jan 28   116 ms  ███████████████▊                                       Bump version to 1.1

  Cause: 85e0faa "Validate orders" by Demo Dev, Jan 18. 54 ms -> 295 ms.
  Files: lib/catalog.awk (+10), lib/report.awk (+2), work.sh (+1 -1)
  Later: 9d2b322 "Speed up validation" (Jan 23) made it faster, 291 ms -> 104 ms.
  Now:   still 2.1x slower than the start (55 ms -> 116 ms).

  2 smaller changes were too noisy to call. Run slower --explain ./work.sh to see them.
```

The first line is the answer. The chart shows the time at each commit it measured.
Below it are the files that commit changed, whether a later commit made it faster,
and how the speed is now.

This is a real run on a small example repository. You can make the same one, though
your timings will differ:

```
examples/make-demo-repo.sh /tmp/sales
cd /tmp/sales
slower ./work.sh
```

## Install

You need git and a recent stable [Rust](https://rustup.rs), on Linux or macOS.

```
git clone https://github.com/tusharra0/slower
cd slower
cargo install --path .
```

## Use

```
slower ./work.sh
slower npm test
slower --since v1.2.0 --setup "npm ci" npm run build
slower --since HEAD~80 'cargo clean && cargo build'
```

Put options for `slower` before the command. Quote the command to use pipes or
`&&`. Without `--since`, it looks at the last 50 commits.

| Option | Default | |
|---|---|---|
| `--since <ref>` | 50 commits back | Oldest commit of the range |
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
| `--fail-on-regression` | | Exit with 1 if a slowdown is found, even one fixed later, or 2 if the newest commit cannot be measured |
| `--explain` | | Print which commits were measured, why, and how they compared |

## How it works

1. **Measure.** Time the command at both ends of the range and at 12 commits spread
   between them. Each commit is run several times and the median counts.
2. **Compare.** Look for a jump between neighbours that is larger than the normal
   variation between runs.
3. **Narrow down.** Measure the commits in between, halving the gap each time, until
   one commit is left.
4. **Double-check.** Measure that commit and the one before it again. If the jump
   does not hold up, no commit is blamed for it.

If the time crept up over many commits and none stands out, it says so instead of
picking one. `--explain` shows every run and every comparison.

## Is it safe to run?

Your files, branches and stash are not touched. Commits are checked out in a
temporary git worktree, which is removed at the end, also after an error or Ctrl+C.

The command itself runs with your permissions. If it changes something outside its
directory, such as a shared database, that change is real.

## Limits

- **Uncommitted changes are not measured.** Only commits are.
- **Noise.** Other programs affect the timing. For small changes, use a quiet machine
  and more `--runs`. Now and then a harmless commit can be blamed.
- **Cached builds.** Ignored files such as `target` or `node_modules` are kept between
  runs, so clear the cache in the command: `'cargo clean && cargo build'`.
- **Short slowdowns.** One that starts and ends between two measured commits is missed.
  Raise `--samples` to look closer.
- **Failing commits** are skipped. If they surround the jump, you get a list of
  suspects instead of one commit.
- **Merges** count as one step unless you pass `--all-commits`.
- **Platforms.** Tested on Linux. The macOS build has only been type-checked. Windows
  is not supported.

## Similar tools

- [benchy](https://github.com/HauLTCE/benchy) compares two versions carefully and can
  bisect between a good and a bad one.
- [flamelapse](https://github.com/Ar-maan05/flamelapse) counts CPU instructions across
  the history of native programs.
- [hyperfine](https://github.com/sharkdp/hyperfine) benchmarks commands against each
  other.

## Code

| File | |
|---|---|
| `src/main.rs`, `src/cli.rs` | Start and options |
| `src/scan.rs` | Which commits to measure, and narrowing down |
| `src/stats.rs` | Median, spread, and what counts as a jump |
| `src/session.rs`, `src/runner.rs` | Measuring a commit, running the command |
| `src/git.rs`, `src/worktree.rs` | Reading the history, the temporary worktree |
| `src/report/` | Terminal output, progress line and HTML report |
| `tests/end_to_end.rs` | Runs the real program on generated repositories |

```
cargo test
```

## License

[MIT](LICENSE)

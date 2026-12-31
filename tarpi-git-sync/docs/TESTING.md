# Testing

```sh
cargo test
cargo build --release
```

The plugin test suite covers config/auth/remote validation, workspace key/cache
adoption, provider round-trip with branch/path prefix (including a prefix with spaces),
`.item-settings`, fetch, conflict on stale expected revision, status and close, large
blobs beyond the pipe buffer, and `max_git_history` trimming (including `0` disabling
trimming, existing over-limit history being trimmed on head, and ordering of the kept
commits).

The ignored benchmarks report timings for commit, head, fetch, unchanged head, and cold
head. The 120-file synthetic repository benchmark:

```sh
cargo test --release many_files_benchmark -- --ignored --nocapture
```

The real-world benchmark clones a local copy of
<https://github.com/qxb3/tarpi-cxw32> (500 commits, 18 synced files / ~2.2 MiB working
tree) as a `file://` remote and exercises open, cold initial head/fetch, warm unchanged
heads, single-file and 10-file commits (with the default `max_git_history = 500`),
head-after-commit, and new-session cold head/fetch on the existing cache:

```sh
TARPI_CXW32_REPO=/path/to/tarpi-cxw32 cargo test --release cxw32_benchmark -- --ignored --nocapture
```

Measured on Linux x86_64 (release build); medians over three runs:

| Operation | Before | After |
| --- | ---: | ---: |
| `cxw32` initial head (fresh cache) | 172.1 ms | 152.8 ms |
| `cxw32` initial fetch (all 18 files) | 29.6 ms | 21.1 ms |
| `cxw32` warm unchanged head | 7.4 ms | 4.14 ms |
| `cxw32` commit 1 file | 318.0 ms | 76.0 ms |
| `cxw32` commit 10 files | 317.8 ms | 81.2 ms |
| `cxw32` head after commit | 7.4 ms | 4.12 ms |
| `cxw32` new-session head | 42.4 ms | 4.27 ms |
| `cxw32` new-session fetch (all files) | 25.1 ms | 16.7 ms |
| `many_files` commit | 49 ms | 23 ms |
| `many_files` head / fetch / unchanged / cold | 7 / 8 / 7 / 32 ms | 4 / 4 / 4 / 4 ms |

Performance work behind the improvement:

- Git process waits poll at sub-millisecond granularity instead of 1–10 ms steps.
- Commit creation uses one `git fast-import` stream (blob marks + commit) and a
  lease-protected push instead of preflight `ls-remote` plus `read-tree`, temporary blob
  files, `hash-object`, `update-index`, `write-tree`, and `commit-tree`.
- History trimming uses lease-protected pushes with a bridge commit carrying the
  replaced commits as parents, so Git excludes unchanged historical trees/blobs; local
  `gc --prune=now` runs periodically instead of on every trim.
- Head persists a content-addressed blob hash cache and revision head cache under the
  cache directory, skips fetching when the commit already exists locally, and batches
  commit + `.item-settings` reads in one `cat-file --batch`.

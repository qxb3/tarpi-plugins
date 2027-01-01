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

## Prebuilt releases

- Release tag: `tarpi-git-sync-v<version>` — Prebuilt release tag is `tarpi-git-sync-v<version>` (current `tarpi-git-sync-v0.4.0`).
- Supported prebuilt targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`, `x86_64-pc-windows-gnu`, `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`.
- Assets: No extra `lib/` assets are declared; the plugin invokes the system `git` CLI at runtime.
- Install from the GitHub Release (no cargo/rustc; source build stays the default, no
  `--source` flag and no auto-prebuilt fallback):
  ```sh
  tarpi plugin add qxb3/tarpi-plugins:tarpi-git-sync --prebuilt
  tarpi plugin add qxb3/tarpi-plugins:tarpi-git-sync --prebuilt --rev <rev>
  ```
- Offline archive install (no clone/network):
  ```sh
  tarpi plugin add ./tarpi-git-sync-0.4.0-<target-triple>.tar.gz --prebuilt
  tarpi plugin list --json   # verify origin=prebuilt, target, release_tag, archive sha256, offline
  ```
- The release publishes one combined `prebuilt.json` (schema 1) describing plugin
  `dev.qxb3.tarpi-git-sync` version and target artifacts, plus deterministic `.tar.gz` archives
  containing `plugin.<ext>`, `lib/...`, `manifest.json`, and `build.json`. The installer
  verifies target/source commit/size/SHA-256/manifest/descriptor/declared `lib/` assets
  and extracts strictly; unsupported targets or missing entries fail with the available
  targets listed and never fall back to source. Prebuilt binaries are trusted native code;
  checksums/source-commit binding are not signatures.
- Cut a release: update `tarpi-plugin.toml` and `Cargo.toml` versions consistently,
  run `cargo test` and `cargo build --release`, bump/pin the SDK tag
  (`plugin-sdk-v1.1.0`), commit, then create and push tag `tarpi-git-sync-v<version>` to run
  `.github/workflows/release.yml` in this collection repo.
- Verify locally: `python3 scripts/prebuilt.py validate-tag --root . --tag tarpi-git-sync-v<version>`,
  `python3 scripts/prebuilt.py verify-archive --archive <downloaded>.tar.gz`,
  and `tarpi plugin add <downloaded>.tar.gz --prebuilt` in an isolated
  `XDG_CONFIG_HOME`. `tarpi plugin list` shows `ORIGIN`/`TARGET`; `/plugins` shows
  origin/target/prebuilt details and includes an add-form Prebuilt toggle.
- Supported target matrix mirrors tarpi release binaries (Linux GNU x86_64/aarch64/armv7,
  Windows GNU x86_64, Android aarch64/armv7/x86_64). Android/Termux targets stay
  distinct from Linux GNU; unsupported targets are omitted from `prebuilt.json`.
- Offline/disabled behavior: offline archive installs do not clone/fetch; disabled runs
  (`--disable-plugins`, `TARPI_DISABLE_PLUGINS=1`, master/per-plugin switches) never
  load or fetch prebuilt binaries, and plugin binaries/archives/registry never sync.

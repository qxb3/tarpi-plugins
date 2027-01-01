# tarpi-git-sync

Native tarpi sync provider plugin implementing provider id `git` over the Git CLI
(SDK tag `plugin-sdk-v1.1.0`) with the `git-sync` CLI alias.

Implements `sync.prepare`, `sync.open`, `sync.head`, `sync.fetch`, `sync.commit`,
`sync.set_scope`, `sync.status`, and `sync.close`: branch/path prefix, auth modes
(`auto`, `ssh`, `token`, `helper`), token env, remote tree/blob cache, non-fast-forward
conflict handling, `.item-settings`, and API key cleaning. Preserves existing `sync.git`
configs and `remote/git*` caches/workspaces.

## Install

```sh
tarpi plugin add qxb3/tarpi-plugins   # select tarpi-git-sync in the checklist (source build default)
tarpi plugin add qxb3/tarpi-plugins:tarpi-git-sync --prebuilt  # opt-in prebuilt release archive
tarpi plugin add ./tarpi-git-sync-0.4.0-<target-triple>.tar.gz --prebuilt  # offline
```

```yaml
sync:
  use: git
  git:
    remote: https://github.com/me/tarpi-data.git
    branch: main
    path: /tarpi/data/
    auth: auto
    token_env: TARPI_GIT_TOKEN
    clean_api_keys: true
    interval_secs: 60
    max_git_history: 500   # keep at most N recent commits; 0 disables trimming
```

```sh
tarpi git-sync --status      # CLI alias registered by this plugin for provider git
tarpi sync --provider git --once
tarpi sync --provider git --set-items chat,api,formatting,system,config,preset,command_hist
tarpi connect --use git
```

Without this plugin explicit Git requests fail with guidance; background Git sync skips
with a warning while `serve`/server sync and chat continue. `tarpi serve` stays built in.

`sync.git.max_git_history` caps the branch history on the remote (default `500`);
older commits are removed with a forced lease-protected push. Set it to `0` to disable
history trimming.

## Documentation

- [docs/USAGE.md](docs/USAGE.md): configuration, token/SSH auth, sync flow, conflicts and `max_git_history`
- [docs/PROVIDER.md](docs/PROVIDER.md): worker contract and migration from built-in Git sync
- [docs/TESTING.md](docs/TESTING.md): test coverage

## Build and test

```sh
cargo test
cargo build --release
```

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

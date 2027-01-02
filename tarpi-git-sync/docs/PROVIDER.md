# Provider contract and migration

## Provider worker contract

The host calls the plugin's `worker` callback with:

- `sync.prepare -> workspace_key, warnings, writable_scope`
- `sync.open -> session_token, capabilities, interval_secs, clean_api_keys, state_dir`
- `sync.head -> revision, entries, unreadable, scope`
- `sync.fetch(paths, revision) -> blobs`
- `sync.commit(expected_revision, puts, deletes) -> committed | conflict | failed`
- optional `sync.set_scope`, `sync.status`
- `sync.close`

The host owns validation, scope filtering, scanning/hashing, planning, conflicts,
atomic local writes, base advancement, retries and session shutdown. Paths not allowed
by host scope validation are ignored or rejected; hooks cannot bypass byte/scope
validation. The plugin reports `interval_secs` (default 60, `0` disables the timer) and
`clean_api_keys` through `sync.open`.

The host also calls sync hooks: `sync.session.before/after`,
`sync.round.before/after`, `sync.plan` (filter/drop actions), `sync.pull.before/after`,
`sync.push.before/after`, `sync.delete.before/after`, `sync.conflict`,
`sync.scope.changed`, and `sync.error`. Host calls `sync.providers`, `sync.status`,
`sync.scope`, and `sync.trigger` expose provider/status/scope and trigger rounds with
completion events.

## Migration from built-in Git sync

| Before | After |
| --- | --- |
| built-in `tarpi git-sync ...` | plugin provider `git`; plugin-declared `git-sync` CLI alias |
| `sync.git:` config | unchanged raw `sync.git:` config parsed by plugin |
| `remote/git*` caches/workspaces | preserved; plugin adopts existing cache dirs |
| `connect --use git` | requires git plugin; fails with guidance if absent |
| `serve` / `connect --use server` | built into tarpi, works with `--disable-plugins` |

Repo: https://github.com/qxb3/tarpi-plugins/tree/main/tarpi-git-sync  
Provider id: `git` (version 0.4.1)

Existing `.item-settings` scope names are preserved. New plugin category names
`x.<plugin-id>.<category>` are additive; old peers ignore unknown names validly. Use
`tarpi sync --provider git --status` or `tarpi git-sync --status`.

## Prebuilt releases

- Release tag: `tarpi-git-sync-v<version>` — Prebuilt release tag is `tarpi-git-sync-v<version>` (current `tarpi-git-sync-v0.4.1`).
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
  tarpi plugin add ./tarpi-git-sync-0.4.1-<target-triple>.tar.gz --prebuilt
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

# tarpi-tool-call

Native tarpi plugin restoring the eight legacy model tools through the stable
`tarpi-plugin` worker-op contract:

`roll_dice`, `random_choice`, `tarot_draw`, `search_chat`, `search_lorebook`,
`character_info`, `get_time`, and interactive `ask`.

Pins SDK tag `plugin-sdk-v1.0.0`.

## Install

```sh
tarpi plugin add qxb3/tarpi-plugins   # select tarpi-tool-call in the checklist
tarpi plugin list
```

Without this plugin (or with `--disable-plugins`) tarpi offers no model tools.
Disable with `tarpi plugin disable qxb3/tarpi-plugins/tarpi-tool-call`.

## Documentation

- [docs/TOOLS.md](docs/TOOLS.md): tool behavior, configuration and legacy migration
- [docs/TESTING.md](docs/TESTING.md): test coverage and host integration test

## Build and test

```sh
cargo test
cargo build --release
```

## Prebuilt releases

- Release tag: `tarpi-tool-call-v<version>` — Prebuilt release tag is `tarpi-tool-call-v<version>` (current `tarpi-tool-call-v0.1.0`).
- Supported prebuilt targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`, `x86_64-pc-windows-gnu`, `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`.
- Assets: No extra `lib/` assets are declared.
- Install from the GitHub Release (no cargo/rustc; source build stays the default, no
  `--source` flag and no auto-prebuilt fallback):
  ```sh
  tarpi plugin add qxb3/tarpi-plugins:tarpi-tool-call --prebuilt
  tarpi plugin add qxb3/tarpi-plugins:tarpi-tool-call --prebuilt --rev <rev>
  ```
- Offline archive install (no clone/network):
  ```sh
  tarpi plugin add ./tarpi-tool-call-0.1.0-<target-triple>.tar.gz --prebuilt
  tarpi plugin list --json   # verify origin=prebuilt, target, release_tag, archive sha256, offline
  ```
- The release publishes one combined `prebuilt.json` (schema 1) describing plugin
  `dev.qxb3.tarpi-tool-call` version and target artifacts, plus deterministic `.tar.gz` archives
  containing `plugin.<ext>`, `lib/...`, `manifest.json`, and `build.json`. The installer
  verifies target/source commit/size/SHA-256/manifest/descriptor/declared `lib/` assets
  and extracts strictly; unsupported targets or missing entries fail with the available
  targets listed and never fall back to source. Prebuilt binaries are trusted native code;
  checksums/source-commit binding are not signatures.
- Cut a release: update `tarpi-plugin.toml` and `Cargo.toml` versions consistently,
  run `cargo test` and `cargo build --release`, bump/pin the SDK tag
  (`plugin-sdk-v1.0.0`), commit, then create and push tag `tarpi-tool-call-v<version>` to run
  `.github/workflows/release.yml` in this collection repo.
- Verify locally: `python3 scripts/prebuilt.py validate-tag --root . --tag tarpi-tool-call-v<version>`,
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

# tarpi-m2v-embed

Native tarpi embedding provider plugin for `local_m2v` Model2Vec `.m2v` files
(SDK tag `plugin-sdk-v1.0.0`). Pure Rust; user-supplied
models only, dimensions 256/384/512; AVX2/FMA, NEON, and portable fallback as provided
by the `m2v` crate.

## Install

```sh
tarpi plugin add qxb3/tarpi-plugins   # select tarpi-m2v-embed in the checklist (source build default)
tarpi plugin add qxb3/tarpi-plugins:tarpi-m2v-embed --prebuilt  # opt-in prebuilt release archive
tarpi plugin add ./tarpi-m2v-embed-0.1.0-<target-triple>.tar.gz --prebuilt  # offline
```

Saved `local_m2v` connections in `embeddings.yaml` become available when enabled; without
the plugin only `Api` is offered and saved local connections report unavailable.

## Documentation

- [docs/USAGE.md](docs/USAGE.md): model format, runtime notes, recommended models and migration
- [docs/TESTING.md](docs/TESTING.md): test coverage

## Build and test

```sh
cargo test
cargo build --release
```

## Prebuilt releases

- Release tag: `tarpi-m2v-embed-v<version>` — Prebuilt release tag is `tarpi-m2v-embed-v<version>` (current `tarpi-m2v-embed-v0.1.0`).
- Supported prebuilt targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`, `x86_64-pc-windows-gnu`, `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`.
- Assets: No extra `lib/` assets are declared; `.m2v` models are user-supplied and never packaged.
- Install from the GitHub Release (no cargo/rustc; source build stays the default, no
  `--source` flag and no auto-prebuilt fallback):
  ```sh
  tarpi plugin add qxb3/tarpi-plugins:tarpi-m2v-embed --prebuilt
  tarpi plugin add qxb3/tarpi-plugins:tarpi-m2v-embed --prebuilt --rev <rev>
  ```
- Offline archive install (no clone/network):
  ```sh
  tarpi plugin add ./tarpi-m2v-embed-0.1.0-<target-triple>.tar.gz --prebuilt
  tarpi plugin list --json   # verify origin=prebuilt, target, release_tag, archive sha256, offline
  ```
- The release publishes one combined `prebuilt.json` (schema 1) describing plugin
  `dev.qxb3.tarpi-m2v-embed` version and target artifacts, plus deterministic `.tar.gz` archives
  containing `plugin.<ext>`, `lib/...`, `manifest.json`, and `build.json`. The installer
  verifies target/source commit/size/SHA-256/manifest/descriptor/declared `lib/` assets
  and extracts strictly; unsupported targets or missing entries fail with the available
  targets listed and never fall back to source. Prebuilt binaries are trusted native code;
  checksums/source-commit binding are not signatures.
- Cut a release: update `tarpi-plugin.toml` and `Cargo.toml` versions consistently,
  run `cargo test` and `cargo build --release`, bump/pin the SDK tag
  (`plugin-sdk-v1.0.0`), commit, then create and push tag `tarpi-m2v-embed-v<version>` to run
  `.github/workflows/release.yml` in this collection repo.
- Verify locally: `python3 scripts/prebuilt.py validate-tag --root . --tag tarpi-m2v-embed-v<version>`,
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

# tarpi-tract-embed

Native tarpi embedding provider plugin: `local_onnx` runtime `tract`
(SDK tag `plugin-sdk-v1.0.0`). Pure-Rust Tract
inference with CPU and experimental tract-wgpu GPU; Termux Vulkan setup is handled by
the runtime/provider configuration. Uses `tokenizers` and user-supplied ONNX models
(`onnx/model.onnx`, `tokenizer.json`, optional config/pooling files); never downloads
models.

## Install

```sh
tarpi plugin add qxb3/tarpi-plugins   # select tarpi-tract-embed in the checklist (source build default)
tarpi plugin add qxb3/tarpi-plugins:tarpi-tract-embed --prebuilt  # opt-in prebuilt release archive
tarpi plugin add ./tarpi-tract-embed-0.1.0-<target-triple>.tar.gz --prebuilt  # offline
```

Saved `embeddings.yaml` `local_onnx` connections with runtime `tract` become available;
without the plugin they remain preserved and report unavailable with guidance.

## Documentation

- [docs/USAGE.md](docs/USAGE.md): model layout, runtime/device behavior, Termux notes and migration
- [docs/TESTING.md](docs/TESTING.md): test coverage and GPU smoke evidence

## Build and test

```sh
cargo test
cargo build --release
```

## Prebuilt releases

- Release tag: `tarpi-tract-embed-v<version>` — Prebuilt release tag is `tarpi-tract-embed-v<version>` (current `tarpi-tract-embed-v0.1.0`).
- Supported prebuilt targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`, `x86_64-pc-windows-gnu`, `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`.
- Assets: No extra `lib/` assets are declared; ONNX models/tokenizers are user-supplied.
- Install from the GitHub Release (no cargo/rustc; source build stays the default, no
  `--source` flag and no auto-prebuilt fallback):
  ```sh
  tarpi plugin add qxb3/tarpi-plugins:tarpi-tract-embed --prebuilt
  tarpi plugin add qxb3/tarpi-plugins:tarpi-tract-embed --prebuilt --rev <rev>
  ```
- Offline archive install (no clone/network):
  ```sh
  tarpi plugin add ./tarpi-tract-embed-0.1.0-<target-triple>.tar.gz --prebuilt
  tarpi plugin list --json   # verify origin=prebuilt, target, release_tag, archive sha256, offline
  ```
- The release publishes one combined `prebuilt.json` (schema 1) describing plugin
  `dev.qxb3.tarpi-tract-embed` version and target artifacts, plus deterministic `.tar.gz` archives
  containing `plugin.<ext>`, `lib/...`, `manifest.json`, and `build.json`. The installer
  verifies target/source commit/size/SHA-256/manifest/descriptor/declared `lib/` assets
  and extracts strictly; unsupported targets or missing entries fail with the available
  targets listed and never fall back to source. Prebuilt binaries are trusted native code;
  checksums/source-commit binding are not signatures.
- Cut a release: update `tarpi-plugin.toml` and `Cargo.toml` versions consistently,
  run `cargo test` and `cargo build --release`, bump/pin the SDK tag
  (`plugin-sdk-v1.0.0`), commit, then create and push tag `tarpi-tract-embed-v<version>` to run
  `.github/workflows/release.yml` in this collection repo.
- Verify locally: `python3 scripts/prebuilt.py validate-tag --root . --tag tarpi-tract-embed-v<version>`,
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

# LocalM2v (Model2Vec `.m2v`)

Native tarpi embedding provider plugin for `local_m2v` Model2Vec `.m2v` files
(SDK tag `plugin-sdk-v1.0.0`). Pure Rust; user-supplied
models only.

Install with:

```sh
tarpi plugin add qxb3/tarpi-plugins   # select tarpi-m2v-embed in the checklist
```

## Model format and runtime

A LocalM2v connection runs a Model2Vec `.m2v` file. The dimensions supported are 256,
384 and 512. The runtime uses AVX2 and FMA on x86_64, NEON on aarch64, and a portable
scalar path on 32-bit ARMv7.

Use a pre-packed Model2Vec `.m2v` file. tarpi and the plugin never download or convert
models. Only plain Model2Vec `.m2v` v1 files with 256, 384 or 512 dimensions are
supported; each file holds up to 65,535 vocabulary rows, and each input uses up to 512
tokens. Validation reports missing or corrupt files clearly, and changed files
invalidate cached vectors through the host model identity.

In `/embedding`, press `n` and choose **LocalM2v**, set **Model file** to the `.m2v`
path, and select the connection for Lorebooks and Vector memory. Model files are local
to each device and are not synced.

### Recommended models

Check each model card's licence on the linked page. tarpi does not fetch these models.

| Device | Model | Notes |
| --- | --- | --- |
| Laptop or desktop | [potion-retrieval-32M](https://huggingface.co/minishlab/potion-retrieval-32M) | 512-dimension, high-recall retrieval. About 32 MB as `.m2v`. |
| | [potion-base-32M](https://huggingface.co/minishlab/potion-base-32M) | 512-dimension, general purpose. About 32 MB as `.m2v`. |
| | [blink-code-16M](https://huggingface.co/minishlab/blink-code-16M) | 256-dimension, code and technical text. Pre-packed as `blink-code-16m-256.m2v` (17.9 MB) in [dataDaemon/m2v-models](https://huggingface.co/dataDaemon/m2v-models). |
| | [potion-base-8M](https://huggingface.co/minishlab/potion-base-8M) | 256-dimension, balanced. About 9 MB as `.m2v`. |
| ARM and Termux phones | `blink-8m-256.m2v` from [dataDaemon/m2v-models](https://huggingface.co/dataDaemon/m2v-models) | Pre-packed, 8.6 MB, 256-dimension, about 12 MB of memory. Source model: [minishlab/blink-8M](https://huggingface.co/minishlab/blink-8M). |
| | `blink-code-16m-256.m2v` | Next smallest pre-packed option at 17.9 MB. |

For 512-dimension models, copy the `.m2v` file to the phone.

## Migration from built-in LocalM2v

tarpi's base build exposes only `Api`. Saved `embeddings.yaml` connections remain
unchanged and become available when this plugin is enabled. Without the plugin, saved
`local_m2v` connections stay preserved and report unavailable with guidance. Disabling
the plugin mid-session removes its option and unavailable connections fail cleanly with
guidance.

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

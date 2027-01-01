# LocalOnnx with Tract

Native tarpi embedding provider plugin for `local_onnx` runtime `tract`
(SDK tag `plugin-sdk-v1.0.0`). Pure-Rust Tract
inference with CPU and experimental tract-wgpu GPU. It uses `tokenizers` and
user-supplied ONNX models and never downloads models.

Install with:

```sh
tarpi plugin add qxb3/tarpi-plugins   # select tarpi-tract-embed in the checklist
```

## Models

A LocalOnnx connection runs a user-supplied ONNX embedding model. LocalOnnx is heavier
and slower than LocalM2v, but supports full transformer embedding models such as GTE,
E5, BGE and MiniLM.

Point **Model file** at either a model directory or an `.onnx` file. For a directory,
the plugin picks the fastest available variant for the selected Runtime and Device:

- **Tract CPU:** `model.onnx` (f32), then `model_fp16.onnx`, then the quantized
  variants.
- **Tract GPU:** `model_fp16.onnx`, then `model.onnx`, then the quantized variants.

It searches `onnx/` and the directory itself. An explicit file path is always used
as-is, so a memory-constrained device can point directly at a smaller quantized file.
It looks for `tokenizer.json`, `config.json` and `1_Pooling/config.json` beside the
model or one directory up (the Hugging Face layout: `model/onnx/model.onnx` with
`model/tokenizer.json`).

Example layout:

```text
gte-base-en-v1.5/
  onnx/model.onnx
  tokenizer.json
  config.json
  1_Pooling/config.json
```

For example, download the ONNX files from a Hugging Face repository such as
`Alibaba-NLP/gte-base-en-v1.5` into `~/models/gte-base-en-v1.5/`, then choose
**LocalOnnx** in `/embedding`, set **Model file** to that directory, and choose
**Tract** as Runtime. The plugin reads `tokenizer.json`, pools `last_hidden_state`
with the configured pooling mode (CLS, mean, max, mean-sqrt-len, or last token),
L2-normalizes the result, and accepts any output dimension; only tokenizer configs
accepted by the Hugging Face tokenizer library and ONNX operators supported by Tract
can be loaded. A model that outputs a pooled rank-2 embedding directly is also
supported.

Inputs are truncated to 512 tokens. The first use or `t` test loads and validates the
full ONNX model; the connection status itself only reads the JSON metadata. The
runtime-specific model preference is based on measured speed: Tract's CPU kernels are
much faster on f32 than on int8/f16.

## Runtime and Device

- **Runtime = Tract:** pure Rust. CPU uses Tract's multi-threaded CPU matrix kernels
  (up to 8 threads). GPU uses tract-wgpu (experimental,
  WebGPU/Vulkan/Metal/Direct3D 12) and may fail or produce non-finite outputs for
  unsupported model operators; the plugin detects unsafe output and reports it.
- On Android/Termux, the plugin uses the temporary `tarpi-tract-wgpu` fork (published
  on crates.io) which builds wgpu Vulkan-only, and automatically puts `$PREFIX/lib` on
  the loader path once at startup when Termux's own Vulkan loader is installed.
  Android's system vendor loader needs no extra package. If a Termux loader and the
  Freedreno/Turnip ICD are installed, the plugin selects that ICD too. A device with a
  working vendor Vulkan 1.1+ driver needs no extra Termux package; on Adreno,
  `pkg install vulkan-loader-generic mesa-vulkan-icd-freedreno` provides Turnip. If
  Vulkan initialization fails, the plugin reports the error and suggests installing the
  driver; CPU remains available.

**Device = GPU** uses WebGPU (Vulkan, Metal or Direct3D 12) through Tract's GPU runtime.
A GPU choice requires a compatible device and driver; CPU always works. Model files are
local to each device and are not synced.

## Migration from built-in LocalOnnx/Tract

tarpi's base build exposes only `Api`. Saved `embeddings.yaml` connections remain
unchanged and become available when this plugin is enabled. Without the plugin, saved
`local_onnx` connections with runtime `tract` stay preserved and report unavailable
with guidance naming `qxb3/tarpi-plugins/tarpi-tract-embed`. Disabling the plugin mid-session
removes its option and unavailable connections fail cleanly with guidance. Old release
variants (`-tract`, `-onnx`, `-tract-onnx`) and per-variant AUR packages collapse to one
Api-only tarpi package plus the optional plugin collection.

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

# LocalOnnx with ONNX Runtime

Native tarpi embedding provider plugin for `local_onnx` runtime `ort` (ONNX Runtime)
(SDK tag `plugin-sdk-v1.0.0`). Supports user-supplied ONNX
model directories/files with `tokenizers`; CPU and WebGPU/CoreML where ONNX Runtime
supports them, loading bundled `onnxruntime`/Dawn libraries from the plugin install
directory (`lib/` assets) or system libraries, with clear errors when missing.

Install with:

```sh
tarpi plugin add qxb3/tarpi-plugins   # select tarpi-onnx-embed in the checklist
```

## Models

A LocalOnnx connection runs a user-supplied ONNX embedding model. LocalOnnx is heavier
and slower than LocalM2v, but supports full transformer embedding models such as GTE,
E5, BGE and MiniLM.

Point **Model file** at either a model directory or an `.onnx` file. For a directory,
the plugin picks the fastest available variant for the selected Runtime and Device:

- **ONNX Runtime CPU:** `model_int8.onnx`, then the other quantized variants, then
  f32/f16.
- **ONNX Runtime GPU:** `model_fp16.onnx`, then `model.onnx`, then quantized variants.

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
**ONNX Runtime** as Runtime. The plugin reads `tokenizer.json`, pools
`last_hidden_state` with the configured pooling mode (CLS, mean, max, mean-sqrt-len, or
last token), L2-normalizes the result, and accepts any output dimension; only tokenizer
configs accepted by the Hugging Face tokenizer library and ONNX operators supported by
the selected runtime can be loaded. A model that outputs a pooled rank-2 embedding
directly is also supported.

Inputs are truncated to 512 tokens. The first use or `t` test loads and validates the
full ONNX model; the connection status itself only reads the JSON metadata. The
runtime-specific model preference is based on measured speed: ONNX Runtime CPU runs
int8 fastest and its WebGPU provider runs f16 fastest.

## Runtime and Device

- **Runtime = ONNX Runtime:** uses the official ONNX Runtime library. CPU is mature and
  fast (especially with quantized `int8` models). GPU uses the ONNX Runtime WebGPU
  provider on supported desktop targets (x86_64 Linux, x86_64 Windows MSVC, Apple
  Silicon macOS) and is the recommended GPU path there; it is not available on
  Android/Termux because the packaged ONNX Runtime has no WebGPU provider.
- On targets that load ONNX Runtime dynamically (Android/Termux, ARMv7), the plugin
  looks for `libonnxruntime.so` in `$PREFIX/lib`, the `lib` directory beside the
  executable, the executable's own directory, and then the system loader path, or at
  `ORT_DYLIB_PATH` when that is set. On Termux, install it with
  `pkg install onnxruntime`; if loading reports a missing `libpython3.14.so` (the
  Termux 1.32.0 package links it without declaring `python` as a dependency), run
  `pkg install python` as well. The GPU choice needs a compatible driver/device and
  reports a clear error when unavailable.
- On x86_64 Linux the plugin links ONNX Runtime statically with the WebGPU provider;
  `tarpi plugin add` packages the build's `libwebgpu_dawn.so` as a `lib/` asset and the
  host preloads plugin `lib/` shared libraries before loading the plugin artifact.

**Device = GPU** uses WebGPU (Vulkan, Metal or Direct3D 12) via ONNX Runtime. A GPU
choice requires a compatible device and driver; CPU always works. Model files are
local to each device and are not synced.

## Migration from built-in LocalOnnx/ONNX Runtime

tarpi's base build exposes only `Api`. Saved `embeddings.yaml` connections remain
unchanged and become available when this plugin is enabled. Without the plugin, saved
`local_onnx` connections with runtime `ort` stay preserved and report unavailable with
guidance naming `qxb3/tarpi-plugins/tarpi-onnx-embed`. Disabling the plugin mid-session removes
its option and unavailable connections fail cleanly with guidance. Old release variants
(`-tract`, `-onnx`, `-tract-onnx`) and per-variant AUR packages collapse to one Api-only
tarpi package plus the optional plugin collection.

## Prebuilt releases

- Release tag: `tarpi-onnx-embed-v<version>` — Prebuilt release tag is `tarpi-onnx-embed-v<version>` (current `tarpi-onnx-embed-v0.1.0`). `x86_64-pc-windows-gnu` is intentionally omitted from the prebuilt target matrix (upstream ONNX Runtime Windows binaries are MSVC; build from source on Windows if needed).
- Supported prebuilt targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`, `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`.
- Assets: `manifest.assets = ["*webgpu_dawn*"]`; the Linux x86_64 build resolves and packages `libwebgpu_dawn.so` under `lib/`, while other targets may resolve zero wildcard matches. Android/ARMv7 builds load `libonnxruntime.so` dynamically from system/`$PREFIX` paths or `ORT_DYLIB_PATH`.
- Install from the GitHub Release (no cargo/rustc; source build stays the default, no
  `--source` flag and no auto-prebuilt fallback):
  ```sh
  tarpi plugin add qxb3/tarpi-plugins:tarpi-onnx-embed --prebuilt
  tarpi plugin add qxb3/tarpi-plugins:tarpi-onnx-embed --prebuilt --rev <rev>
  ```
- Offline archive install (no clone/network):
  ```sh
  tarpi plugin add ./tarpi-onnx-embed-0.1.0-<target-triple>.tar.gz --prebuilt
  tarpi plugin list --json   # verify origin=prebuilt, target, release_tag, archive sha256, offline
  ```
- The release publishes one combined `prebuilt.json` (schema 1) describing plugin
  `dev.qxb3.tarpi-onnx-embed` version and target artifacts, plus deterministic `.tar.gz` archives
  containing `plugin.<ext>`, `lib/...`, `manifest.json`, and `build.json`. The installer
  verifies target/source commit/size/SHA-256/manifest/descriptor/declared `lib/` assets
  and extracts strictly; unsupported targets or missing entries fail with the available
  targets listed and never fall back to source. Prebuilt binaries are trusted native code;
  checksums/source-commit binding are not signatures.
- Cut a release: update `tarpi-plugin.toml` and `Cargo.toml` versions consistently,
  run `cargo test` and `cargo build --release`, bump/pin the SDK tag
  (`plugin-sdk-v1.0.0`), commit, then create and push tag `tarpi-onnx-embed-v<version>` to run
  `.github/workflows/release.yml` in this collection repo.
- Verify locally: `python3 scripts/prebuilt.py validate-tag --root . --tag tarpi-onnx-embed-v<version>`,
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

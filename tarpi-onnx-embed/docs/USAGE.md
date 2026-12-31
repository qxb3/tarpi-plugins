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

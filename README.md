# tarpi-onnx-embed

Native tarpi embedding provider plugin: `local_onnx` runtime `ort` (ONNX Runtime)
(`dev.qxb3.tarpi-onnx-embed`, SDK tag `plugin-sdk-v1.0.0`). Supports user-supplied ONNX
model directories/files with `tokenizers`; CPU and WebGPU/CoreML where ONNX Runtime
supports them, loading bundled `onnxruntime`/Dawn libraries from the plugin install
directory (`lib/` assets) or system libraries, with clear errors when missing.

## Install

```sh
tarpi plugin add https://github.com/qxb3/tarpi-onnx-embed
```

Saved `embeddings.yaml` connections with runtime `ort` become available; without the
plugin they remain preserved and report unavailable. Model files are local only.

## Documentation

- [docs/USAGE.md](docs/USAGE.md): model layout, ONNX Runtime behavior, bundled Dawn library and migration
- [docs/TESTING.md](docs/TESTING.md): test coverage and GPU smoke evidence

## Build and test

```sh
cargo test
cargo build --release
```

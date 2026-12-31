# tarpi-tract-embed

Native tarpi embedding provider plugin: `local_onnx` runtime `tract`
(`dev.qxb3.tarpi-tract-embed`, SDK tag `plugin-sdk-v1.0.0`). Pure-Rust Tract
inference with CPU and experimental tract-wgpu GPU; Termux Vulkan setup is handled by
the runtime/provider configuration. Uses `tokenizers` and user-supplied ONNX models
(`onnx/model.onnx`, `tokenizer.json`, optional config/pooling files); never downloads
models.

## Install

```sh
tarpi plugin add https://github.com/qxb3/tarpi-tract-embed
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

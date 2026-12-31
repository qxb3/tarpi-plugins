# Testing

```sh
cargo test
cargo build --release
cargo test gpu_smoke -- --ignored --nocapture   # requires a GPU/WebGPU driver
```

The plugin test suite covers deterministic tiny-ONNX embedding output, normalization
and finite checks, CPU/GPU metadata validation, concurrent calls, missing/corrupt model
errors, and changed-model cache invalidation.

GPU smoke evidence: `cargo test gpu_smoke -- --ignored --nocapture` passed on an AMD
Radeon RX 6600 XT / Mesa RADV Vulkan setup (wgpu GPU path), embedding the tiny fixture
model successfully.

# AGENTS.md

- Plugin id `dev.qxb3.tarpi-onnx-embed`; pin SDK `plugin-sdk-v1.0.0`.
- Implement embedding validate/resolve/embed worker ops with ONNX Runtime, thread-safe
  model handle reuse, and host-cache-friendly model identity.
- Resolve supporting libraries from the plugin install dir then system fallback.
- Do not add ONNX Runtime dependencies back to tarpi core. Run `cargo test`.

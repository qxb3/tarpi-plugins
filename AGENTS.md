# AGENTS.md

- Plugin id `dev.qxb3.tarpi-tract-embed`; pin SDK `plugin-sdk-v1.0.0`.
- Implement `embedding.validate`, `embedding.resolve`, `embedding.embed` on worker ops.
- Keep model identity/version in replies so host vector cache keys invalidate on model
  change; reuse loaded model handles safely across concurrent calls.
- Do not move local runtime code back into tarpi core. Run `cargo test`.

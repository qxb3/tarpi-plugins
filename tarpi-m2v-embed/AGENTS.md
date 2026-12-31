# AGENTS.md

- Plugin id `dev.qxb3.tarpi-m2v-embed`; pin SDK `plugin-sdk-v1.0.0`.
- Implement embedding validate/resolve/embed worker ops with model-handle caching and
  host-compatible model identity. No downloads; validate corrupt/missing `.m2v` clearly.
- Do not move m2v back into tarpi core. Run `cargo test`.

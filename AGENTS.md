# AGENTS.md

- Plugin id `dev.qxb3.tarpi-tool-call`; pin `tarpi-plugin` tag `plugin-sdk-v1.0.0`.
- Implement `tool.start`, `tool.resume`, `tool.cancel` worker ops; keep definitions and
  result text compatible with legacy tarpi tools across OpenAI/Anthropic/Gemini formats.
- No host UI/stateful state; only worker ops and read-only tool context.
- Run `cargo test` before committing; do not vendor this source into tarpi core.

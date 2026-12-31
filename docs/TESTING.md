# Testing

```sh
cargo test
cargo build --release
```

The plugin test suite covers:

- tool execution for all eight tools;
- legacy result shape and error paths;
- interactive `ask` pause, resume, cancel and custom answer;
- argument validation and the large-result cap;
- matching definitions/results/traces across OpenAI, Anthropic and Gemini request
  formats.

tarpi's optional host integration test
(`cargo test --bin tarpi real_tarpi_tool_call_plugin -- --ignored --nocapture`) also
installs this plugin into an isolated root and verifies exact parity with the legacy
tool definitions and results.

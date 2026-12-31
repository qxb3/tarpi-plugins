# tarpi-m2v-embed

Native tarpi embedding provider plugin for `local_m2v` Model2Vec `.m2v` files
(`dev.qxb3.tarpi-m2v-embed`, SDK tag `plugin-sdk-v1.0.0`). Pure Rust; user-supplied
models only, dimensions 256/384/512; AVX2/FMA, NEON, and portable fallback as provided
by the `m2v` crate.

## Install

```sh
tarpi plugin add https://github.com/qxb3/tarpi-m2v-embed
```

Saved `local_m2v` connections in `embeddings.yaml` become available when enabled; without
the plugin only `Api` is offered and saved local connections report unavailable.

## Documentation

- [docs/USAGE.md](docs/USAGE.md): model format, runtime notes, recommended models and migration
- [docs/TESTING.md](docs/TESTING.md): test coverage

## Build and test

```sh
cargo test
cargo build --release
```

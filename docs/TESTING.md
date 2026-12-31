# Testing

```sh
cargo test
cargo build --release
```

The plugin test suite covers generated valid `.m2v` model validation, deterministic
embedding output, concurrent calls, missing/corrupt model errors, and replaced-file
version invalidation.

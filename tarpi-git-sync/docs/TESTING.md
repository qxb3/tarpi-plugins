# Testing

```sh
cargo test
cargo build --release
```

The plugin test suite covers config/auth/remote validation, workspace key/cache
adoption, provider round-trip with branch/path prefix, `.item-settings`, fetch, conflict
on stale expected revision, status and close, large blobs beyond the pipe buffer, and
`max_git_history` trimming (including `0` disabling trimming and existing over-limit
history being trimmed on head).

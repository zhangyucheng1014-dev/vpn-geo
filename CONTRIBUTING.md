# Contributing to vpn-geo

The project is a four-layer Rust workspace: `vpn-geo-domain`, `vpn-geo-app`, `vpn-geo-infra`, and `vpn-geo-cli`. Keep I/O out of the domain crate, put use cases and ports in the app crate, and implement external systems only in the infra crate. Development requires Rust 1.85 or newer; package-manager and helper integration tests run on Linux.

Run the same checks used by CI:

```bash
cargo fmt --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
cargo build --locked --workspace --release
```

Keep changes focused and explain user-visible behavior. Changes to proxy discovery, configuration validation, GeoIP parsing, mirror catalogs, package-manager edits, backup/restore, or benchmark accounting need focused tests. Never commit proxy credentials, package-manager tokens, or personal network data.

Use short, imperative commit subjects, for example `fix: skip security repositories during apt rewrites`.

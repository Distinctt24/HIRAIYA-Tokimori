# Build and run

Use the stable toolchain declared in rust-toolchain.toml. Cargo.lock intentionally pins dependency resolution. Use the locked build commands in README; use `cargo clean` only to delete local build artifacts. Build on the VPS target architecture; do not copy a Linux x86_64 binary to a different CPU/OS and assume compatibility. System build tools are needed for TLS transitive dependencies. No Node.js is required.

Ordinary startup never creates an attendance panel. The separate deploy-panel command checks the configured guild/channel, finds existing bot-owned panels by configured ID, pins, then recent history, and rejects multiple matches. Dry-run is default. No live access is needed for cargo test; tests use fixtures and localhost mock endpoints, not Discord or production HIRAIYA.

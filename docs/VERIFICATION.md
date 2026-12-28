# Verification

Offline tests must be rerun with Cargo.lock on the intended VPS platform. No real bot credentials, Discord connections, Sheets mutations, production resources or writer deployment are used in verification. Live Groups A–I remain pending. The main repository and existing TypeScript bot are preserved.

The HMAC vector is independently checked against the upstream TypeScript canonical signing implementation and Node crypto; tests also cover URL restrictions, panel/mutation contracts, correction handling, pending status, notification cards and panel ownership.

## Initial port checkpoint

Verified in Linux with Rust 1.101.0: `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` (14 passed: 11 contract/behavior tests plus 3 actual loopback HTTP tests). This is not a live Discord/Vercel validation. Re-run the locked release build on the target host.

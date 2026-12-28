# HIRAIYA · Tokimori (時守)
**Keeper of Time — Internship Attendance Assistant** · Team Takumi

Private Rust port of the Discord client of the HIRAIYA Internship Attendance Management System. It sends authenticated HTTPS requests to the HIRAIYA web API; **it is not the attendance backend or the authoritative writer**.

## Rust writer migration (offline checkpoint)
This branch contains a **non-operational** writer migration checkpoint, including transport adapters, all 20 offline mutation planner entry points and a synthetic worker alongside the existing Rust bot. See [Writer migration](docs/WRITER_RUST_MIGRATION.md). Keep the TypeScript writer authoritative until all release gates pass.

## Quick start (Linux VPS)
1. Install the stable Rust toolchain (Cargo, rustfmt and Clippy) using the official [Rust installation instructions](https://rustup.rs/). Install your distribution's C compiler/build tools (for Debian/Ubuntu: `build-essential`). Clone this private repo using your authorized GitHub access. Keep the source and credentials in a directory the service operator controls.
2. Copy the template and request the authorized bot credentials from the project administrator:
   ```sh
   cp .env.example .env
   chmod 600 .env
   # Edit .env locally. Never commit its contents.
   ```
3. From this directory:
   ```sh
   cargo fmt --all -- --check
   cargo clippy --locked --all-targets -- -D warnings
   cargo test --locked
   cargo build --release --locked
   ```
4. With the existing TypeScript bot stopped, the approved **staging** configuration set, and the authorized writer available, the operator may start:
   ```sh
   ./target/release/hiraiya-tokimori
   ```
   Stop with Ctrl+C or SIGTERM. Keep a single active bot instance. The service needs outbound HTTPS to Discord and the approved HIRAIYA API, and outbound WebSocket to Discord Gateway. No public inbound port is required.
5. Existing panel buttons retain the original custom IDs. A separate panel CLI is provided; it defaults to read-only inspection:
   ```sh
   ./target/release/deploy-panel --dry-run
   # Only after explicit approval of the staging channel:
   ./target/release/deploy-panel --apply
   ```

The panel CLI always produces a **Testing Environment** panel. Do not deploy that panel to the official production channel or remove its test label without HIRAIYA approval and a reviewed production release. A configured message ID must point to a bot-owned recognizable panel; otherwise the CLI fails closed.

## Features
Time In, Time Out, My Progress, LB, B1, B2, Break In, Session Pause, Session Resume, Request Correction, My DTR; registration review cards and approval decisions; private confirmations; bounded retry and owner-scoped pending operation lookup. All time and credit calculations are performed by the existing web API/writer. No direct access to Google Sheets or Redis.

## Documentation
- [Architecture](docs/ARCHITECTURE.md) and [API contract](docs/API_INTEGRATION.md)
- [Environment variables](docs/ENVIRONMENT_VARIABLES.md) and [Build/run](docs/BUILD_AND_RUN.md)
- [Discord configuration](docs/DISCORD_CONFIGURATION.md) and [VPS deployment](docs/VPS_DEPLOYMENT.md)
- [Attendance policies](docs/ATTENDANCE_POLICY.md) and [Troubleshooting](docs/TROUBLESHOOTING.md)
- [Security](SECURITY.md), [Changelog](CHANGELOG.md), [Verification](docs/VERIFICATION.md)

## Compatibility and release boundary
Source reference: HIRAIYA-DTR commit `09d88c96a5b06cceedc7fb487b472fa3cd3d2702`, contract `2026.12.v2.1`. Later local TypeScript hardening was **not** available through GitHub during this port; the reported HTTPS and notification deduplication safeguards were reimplemented here. This is an independent Rust client, not a byte-for-byte reproduction of TypeScript presentation. Offline tests are not a substitute for isolated Discord/Vercel live acceptance. Do not activate official attendance or provision production resources based on this repository alone.

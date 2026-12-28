# Authoritative writer — Rust migration checkpoint

**Status: OFFLINE ONLY. Not a replacement for the existing TypeScript writer.**
Source baseline: HIRAIYA-DTR `09d88c96a5b06cceedc7fb487b472fa3cd3d2702`.
The Discord bot and the future writer share this Cargo repository but must run as
separate processes with separate service identities and environment files.

## What is implemented
- Pure signed command/result verification and canonical payload hashing; wire
  shapes for the 20 upstream command types.
- Second-accurate flexible shift projection and original TypeScript golden
  fixtures (rounding, overnight shifts, pauses, breaks, overflow and legacy policy).
- Spreadsheet schema manifest, queue key/response parsing, polling and deadline
  primitives, local recovery journal and role/assignment authorization predicates.
- A fail-closed offline CLI. It never loads credentials or makes network requests.

## Try the checkpoint
From the repository root, with the pinned Rust toolchain:
```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --release --locked
./target/release/hiraiya-writer --status
python3 -c 'import json; print(json.dumps(json.load(open("tests/fixtures/writer/shift-parity.json"))[0]))' | ./target/release/hiraiya-writer --offline-project
```
Fixtures are synthetic. The 20/25/30-intern test covers independent projections,
not simultaneous network processing or quota measurements. The CLI refuses
`--run` and invocation without arguments.

## Remaining release gates
1. Port and differentially test all real mutation executors, including attendance,
   shift events, corrections, supervisor/admin operations and onboarding. Command
   enum coverage is not implementation coverage.
2. Implement Google Sheets REST client, service-account auth, exact cell mappings,
   read/write quota pacing, write invalidation, audit WAL, persistent idempotency
   and reconciliation. Do not silently infer missing legacy rows or schema.
3. Connect Upstash REST streams, consumer group restart, leases and ownership,
   pending results, deadline enforcement, shutdown, recovery and heartbeat.
   Never run two writers against one namespace or spreadsheet.
4. Check live role/account/supervisor authority from authoritative storage on
   every mutation. Confirm cross-language command/result round trips.
5. Add separate restricted service installation and persistent recovery state on
   the approved VPS, verify restart and outage behavior, and conduct isolated
   live acceptance with disposable WRITER TEST only, including 20/25/30 bursts.
6. Obtain management/production approval and complete backup/restore and pilot.

## Hosting and credentials
Keep the existing TypeScript writer as the authoritative worker for now. The
Rust Discord bot does not require writer credentials or direct Sheets access.
The future Rust writer will need its own Redis REST credentials, command signing
secret, narrowly scoped Editor service-account credentials and explicit approved
spreadsheet ID. Do not provide these yet or populate a writer environment for this
checkpoint. Use separate non-root accounts and private persistent state for the
two future services; do not grant a writer the Discord bot token. No live writer
systemd unit is supplied because the implementation cannot yet serve commands.
The existing main branch and its bot deployment guide remain valid.

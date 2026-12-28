# Authoritative writer — Rust migration checkpoint 3

**Status: OFFLINE ONLY. Not a replacement for the existing TypeScript writer.**
Source baseline: HIRAIYA-DTR `09d88c96a5b06cceedc7fb487b472fa3cd3d2702`.
The Discord bot and future writer share this Cargo repository but must run as
separate processes with separate service identities and environment files.

## Implemented across checkpoints 1–3
- Signed v1 command/result verification, canonical hashing and TypeScript golden
  shift snapshots (rounding, overnight, pauses, break overflow and legacy policy).
- Upstash HTTPS REST adapter: BUSYGROUP restart, ready=false lease acquisition and
  renewal, exact Lua owner checks, stream reads and XAUTOCLAIM, signed result read,
  conditional terminal result + acknowledgement + pruning. Loopback HTTP tests
  use synthetic tokens. The attempt counter is process-local, not a monthly
  account-wide quota tracker.
- Google Sheets adapter: RSA PKCS#8 service account JWT and token cache, explicit
  approved disposable sheet identity and title, exact schema, unformatted reads,
  separate 54/min read/write pacing, bounded read 429 retries, atomic batchUpdate
  using literal string cells. No automatic retry after a potentially committed
  write. Live Google authentication and Sheets calls are not verified.
- Offline mutation plans for seven break/pause command variants, three
  registration operations (create, notification, review), and correction
  submission. The generic legacy BREAK_OUT is deliberately rejected for v2
  shifts; explicit LB/B1/B2 variants are required. The plans include account
  validation, self-review protection, idempotency and row proposals. They are
  not connected to live storage.
- Offline planners for the remaining nine operations: Time In/Out, correction
  review, supervisor add/edit, admin create/update, holiday update and approved
  intern activation. Includes legacy session rows, flexible shift event rows,
  daily summary/progress projections, assignment checks and audit row proposals.
- Serial synthetic execution: signed results, journal-backed replay, pre-write
  EXECUTING state, expiration and global quarantine on an ambiguous write.
  Synthetic 20/25/30-intern attendance bursts use in-memory storage, not actual
  network latency or Sheets quota enforcement. This is NOT a live executor.
- Durable local recovery journal primitives and a disabled systemd draft.

## Try the checkpoint
```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --release --locked
./target/release/hiraiya-writer --status
python3 -c 'import json; print(json.dumps(json.load(open("tests/fixtures/writer/shift-parity.json"))[0]))' | ./target/release/hiraiya-writer --offline-project
```
The CLI refuses `--run` and invocation without arguments. No real credentials
or managed services are required for verification. The 20/25/30 projections
are not simultaneous network tests.

## Release gates
1. Differentially verify all 20 planners against the TypeScript mutation
   handlers, including exact response shapes and errors, RBAC, durable
   idempotency and audit/reconciliation. Admin audit rows are proposed in the
   same atomic batch, not the original multi-stage WAL behavior.
2. Resolve intentionally unsupported cases: legacy open session without shift
   events, mixed legacy/v2 summaries, and corrections changing v2 timestamps.
   Pending non-working shifts receive no credit in this Rust projection; verify
   the difference with upstream and approve the policy. Canonicalization now
   supports bounded one-decimal progress values (0–100), not every JS number.
   Complete exact response and error-code parity; current synthetic executor
   classifies only a subset. Do not treat the 20 planner entry points as 20
   production-compatible handlers.
3. Connect live executor to stream processing, heartbeat, signed results and
   recovery; implement durable quota accounting, lease renewal during writes,
   reconciliation, crash/stale lock recovery, authoritative storage RBAC,
   safe restart and shutdown. No readiness flag until these gates pass.
4. Run isolated WRITER TEST live acceptance including 20/25/30 bursts, quota
   monitoring, cross-process lease contention, recovery and zero mutations on TEST.
5. Approve production resources, management policies, backup/restore and pilot.

## VPS setup preparation
Keep the existing TypeScript writer authoritative. Follow the existing bot VPS
guide on main. The draft `deploy/systemd/hiraiya-writer.service.example` is not
installable: it has an unconditional false ExecCondition, no automatic restart,
and the writer CLI refuses `--run`. It documents future paths/non-root identity
and persistent private state only. Do not copy it to systemd or enable it.

The Rust writer and bot must use separate service accounts and environment
files. The future writer requires Redis REST credentials, command signing
secret, dedicated Google Editor service-account credentials and explicitly
approved sheet ID; it does not need a Discord bot token. Do not transfer writer
credentials or populate writer.env until the full implementation is accepted.
Never run two writers against the same namespace or spreadsheet.

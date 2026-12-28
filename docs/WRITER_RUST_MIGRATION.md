# Authoritative writer — Rust migration checkpoint 2

**Status: OFFLINE ONLY. Not a replacement for the existing TypeScript writer.**
Source baseline: HIRAIYA-DTR `09d88c96a5b06cceedc7fb487b472fa3cd3d2702`.
The Discord bot and future writer share this Cargo repository but must run as
separate processes with separate service identities and environment files.

## Implemented in this checkpoint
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
  not connected to live storage or worker execution.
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
1. Port the nine remaining operations: TIME_IN, TIME_OUT, REVIEW_CORRECTION,
   SUPERVISOR_ADD_SESSION, SUPERVISOR_EDIT_SESSION, ADMIN_CREATE_USER,
   ADMIN_UPDATE_USER, ADMIN_UPDATE_HOLIDAYS, ACTIVATE_APPROVED_INTERN.
   Include legacy sessions, daily summaries, progress, DTR and audit WAL.
2. Complete error-code parity, all holiday and legacy policy variants,
   persistent idempotency, strict input validation and cross-language
   differential fixtures for every mutation. Current command canonicalization
   rejects fractional JSON numbers; support exact JS-compatible numbers before
   emitting official progress results. Unverified variants must fail closed.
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

# Changelog

## Unreleased — Rust writer migration (offline only)
- Port wire protocol, shift projections, schema and offline queue/recovery/authorization primitives.
- Reference fixtures from the original TypeScript implementation.
- Fail-closed CLI; no live Redis or Sheets execution. No production service installation.

## 0.1.0 — initial standalone Rust port
- Source reference: HIRAIYA-DTR 09d88c96a5b06cceedc7fb487b472fa3cd3d2702.
- Rust Discord gateway, eleven-action panel, correction modal, onboarding review/notification, API HMAC v1, pending results, controlled panel CLI.
- Independent Cargo project and VPS handoff documentation.
- Initial offline release; live isolated staging and formal production approval remain required.

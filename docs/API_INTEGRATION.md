# API compatibility

Reference: HIRAIYA-DTR 09d88c96a5b06cceedc7fb487b472fa3cd3d2702. Contract 2026.12.v2.1. Keep this contract in sync with reviewed upstream API changes.

| Method and route | Purpose |
|---|---|
| POST /api/bot/time-in | discordUserId |
| POST /api/bot/time-out | discordUserId |
| POST /api/bot/shift-event | discordUserId, eventType |
| GET /api/bot/progress?discordUserId=... | Read-only status/progress |
| POST /api/bot/corrections | discordUserId, date, requestType, targetSessionId, proposed timestamps, reason |
| GET /api/bot/registrations | Pending notification queue |
| POST /api/bot/registrations | MARK_NOTIFIED or REVIEW_DECISION |
| GET /api/operations/{commandId}?discordUserId=... | Owner-scoped pending operation lookup |

Canonical HMAC v1: eight newline-separated fields: version, uppercase method, pathname, query sorted by key/value and JS encodeURIComponent, Unix timestamp seconds, fresh nonce, idempotency key (or empty), lowercase SHA-256 body digest. Sign canonical UTF-8 string with HMAC-SHA256 and the configured shared secret. Headers: x-bot-signature-version, x-bot-timestamp, x-bot-nonce, x-bot-signature and x-idempotency-key (mutation). Every retry generates a new nonce/signature while preserving exact body and idempotency key. The HTTP client rejects redirects and unsafe destinations.

HTTP 202 is pending, not persisted. Poll a bounded number of owner-scoped operation status requests with a validated command ID, never an arbitrary returned URL. If persistence remains unknown, tell the intern to view My Progress/My DTR and avoid duplicates. Error responses are not attendance success. Server RBAC remains authoritative.

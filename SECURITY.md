# Security and operations

This private client does not own attendance data. Keep Discord token, bot HMAC secret and optional Vercel automation bypass in .env with restricted permissions; do not share via GitHub, Discord chat, command-line arguments or logs. Grant hosting access only to approved personnel. Prefer coordinated credential rotation at handoff if authorized; revoke/rotate immediately on disclosure. Never operate two uncoordinated instances of the same bot token.

HTTPS is mandatory for remote HIRAIYA calls, redirects are refused, HMAC request freshness and replay enforcement remain server-side, and Discord interaction responses are ephemeral. API retries retain stable idempotency keys. Discord user IDs/role info are only sent as required; approval notifications do not include verified legal names, school details or attendance summaries. No Google Sheets or Redis credentials belong here.

Notify the HIRAIYA project owner privately of suspected misuse. Stop affected bot instance, coordinate token/HMAC rotation and retain sanitized audit evidence. Do not grant administrative permissions to work around authentication/authorization errors. Actual production attendance is subject to management sign-off and isolated live acceptance.

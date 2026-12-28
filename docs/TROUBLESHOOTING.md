# Troubleshooting

- Startup configuration failure: check variable names, numeric IDs, approved bare HTTPS URLs, token identity and channel guild. Do not paste secrets into chat.
- Forbidden in Discord: channel mismatch or missing least-privilege channel permissions. Verify server-side profile role/reviewer permission rather than granting Discord Administrator.
- 401: token/secret mismatch or restricted Vercel access. Match bot shared secret to the web API and use bypass only for the configured staging origin. Verify server clock synchronization.
- 503: writer may be offline or storage unavailable. Keep existing writer topology; contact the authoritative writer operator. Never bypass the queue.
- Pending (202): command accepted but not confirmed. Do not resubmit; check My Progress/My DTR.
- Conflicting request or duplicate click: do not retry rapidly; verify the authoritative record.
- Approval card duplicate: delivery is at-least-once with bounded deduplication. Reconcile based on the request ID and verified Admin registration state; do not approve twice.
- Cannot update existing panel: confirm message ownership/ID and permissions. Dry-run; never create a second panel to work around a known ID conflict.
- Dependency build failure: use stable Rust, Cargo.lock, required native tools and the actual VPS architecture. Check cargo version and compiler logs without credentials.

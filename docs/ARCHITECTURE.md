# Architecture

Discord Gateway (Serenity, Guilds intent only) -> scoped interactions -> Tokio async runtime -> authenticated HIRAIYA HTTPS API -> Upstash queue -> single authoritative writer -> Google Sheets. Discord messages are delivered through Discord REST v10. The bot verifies token identity and configured text channels at startup; it has no spreadsheet or Redis credentials.

Components: config validates origins and IDs; contracts centralizes canonical signing and wire identifiers; api handles signed requests, retry and pending status; handlers scope interactions and parse correction modals; panel builds messages and controls explicit deployment; formatters displays server snapshots; services runs a sequential registration notification poller. The owner-scoped API and writer—not the bot—authorize users and calculate attendance. If the Windows PC writer stops, bot availability does not imply mutation availability.

The current registration poller reuses known message IDs in memory and looks for bot-owned messages with the same request button in the last 50 channel messages. It does not send when history cannot be read. Network ambiguity and older messages outside the search window mean deduplication is best effort, not exactly-once delivery. Operators should reconcile duplicate approval cards if they occur.

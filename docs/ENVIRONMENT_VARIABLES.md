# Environment variables

Copy .env.example to .env and fill in authorized values outside Git. Existing environment values take precedence over dotenv. Restrict file permissions to the service user (0600). Never share values in logs or screenshots.

| Name | Required | Sensitive | Value/source |
|---|---|---|---|
| DISCORD_BOT_TOKEN | Yes | Yes | Existing authorized Tokimori application bot token |
| DISCORD_APPLICATION_ID | Yes | No | Existing Discord application/bot ID (numeric) |
| DISCORD_GUILD_ID | Yes | No | HIRAIYA guild ID |
| DISCORD_ATTENDANCE_CHANNEL_ID | Yes | No | Approved text attendance channel |
| DISCORD_APPROVAL_CHANNEL_ID | For onboarding | Restricted configuration | Separate restricted text approval channel |
| DISCORD_ATTENDANCE_PANEL_MESSAGE_ID | Optional | No | Existing bot-owned attendance panel; deployment CLI only |
| BOT_SHARED_API_BASE_URL | Yes | No | Bare HTTPS HIRAIYA API origin |
| APP_BASE_URL | Yes | No | Bare HTTPS user-facing web origin |
| BOT_API_SHARED_SECRET | Yes | Yes | Matching server HMAC secret, minimum 32 characters |
| VERCEL_AUTOMATION_BYPASS_SECRET | Optional | Yes | Only approved staging protection bypass; restricted to https://hiraiya-dtr-staging.vercel.app |
| BOT_API_TIMEOUT_MS | Optional | No | 15000 default, 1000–30000 |
| BOT_API_MAX_RETRIES | Optional | No | 2 default, 0–4 |
| LOG_LEVEL | Optional | No | info, debug, warn or error |

Both origins must use HTTPS (plain HTTP only for localhost, 127.0.0.1 or [::1]); credentials, query, fragments and non-root paths are disallowed. Never give the bot the web OAuth2 secret, session secret, Redis token, Sheets service account key, writer signing secret or actual attendance data. Production origin/channel/token changes require authorized coordinated cutover.

# VPS operator handoff

The teammate is responsible for their approved server. This repository does not provision a VPS, configure the main web application, or migrate the writer.

1. Install stable Rust/Cargo and build tools as a normal service user. Clone the private repository using authorized SSH or GitHub credentials (do not embed Git credentials in URLs).
2. Copy .env.example and privately fill the authorized configuration; chmod 600 .env. Use staging URLs first. Run the locked checks/build in README.
3. Stop the previous instance of the bot before starting this one. Start in foreground from repository root; check startup/Discord permissions and writer availability. A continuously online bot cannot substitute for the authoritative writer.
4. For an always-on Linux host, the operator can configure a dedicated process supervisor (e.g. systemd). Example only; choose actual user/path and do not use root:

```ini
[Unit]
Description=HIRAIYA Tokimori
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=tokimori
WorkingDirectory=/opt/HIRAIYA-Tokimori
ExecStart=/opt/HIRAIYA-Tokimori/target/release/hiraiya-tokimori
Restart=on-failure
RestartSec=5
TimeoutStopSec=30
NoNewPrivileges=true
PrivateTmp=true
UMask=0077

[Install]
WantedBy=multi-user.target
```

Only the operator should install/enable the service. Give it read-only access to the repository/binary and restricted access to its .env. Review stdout logs through the supervisor without printing environment variables. Preserve one running instance; stop before changing releases, rebuild with cargo build --release --locked, restart; keep the last known-good release for rollback. When using rollback, stop the newer bot before restoring the older runtime. No inbound listener or public port is required for this client.

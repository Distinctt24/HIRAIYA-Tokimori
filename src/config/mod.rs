use anyhow::{bail, Context, Result};
use std::env;
use url::Url;

pub const STAGING_ORIGIN: &str = "https://hiraiya-dtr-staging.vercel.app";

#[derive(Clone)]
pub struct Config {
    pub token: String,
    pub app_id: u64,
    pub guild_id: u64,
    pub attendance_channel: u64,
    pub approval_channel: Option<u64>,
    pub panel_message: Option<u64>,
    pub api_origin: Url,
    pub app_origin: Url,
    pub shared_secret: String,
    pub bypass: Option<String>,
    pub timeout_ms: u64,
    pub retries: usize,
    pub log_level: String,
}

pub fn origin(raw: &str) -> Result<Url> {
    let u = Url::parse(raw).context("invalid URL")?;
    let loopback = matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(u.scheme() == "https" || u.scheme() == "http" && loopback)
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.path() != "/"
        || u.query().is_some()
        || u.fragment().is_some()
    {
        bail!("expected bare HTTPS origin (HTTP allowed only for loopback)");
    }
    Ok(u)
}
fn required(key: &str) -> Result<String> {
    optional(key).with_context(|| format!("missing {key}"))
}
fn optional(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}
fn id(key: &str, val: String) -> Result<u64> {
    let n = val
        .parse::<u64>()
        .with_context(|| format!("invalid {key}"))?;
    if n == 0 {
        bail!("invalid {key}");
    }
    Ok(n)
}
fn optional_id(key: &str) -> Result<Option<u64>> {
    optional(key).map(|v| id(key, v)).transpose()
}
fn number<T: std::str::FromStr + PartialOrd + Copy>(
    key: &str,
    default: T,
    min: T,
    max: T,
) -> Result<T> {
    let n = optional(key)
        .map(|s| s.parse::<T>().map_err(|_| anyhow::anyhow!("invalid {key}")))
        .transpose()?
        .unwrap_or(default);
    if n < min || n > max {
        bail!("{key} outside permitted range");
    }
    Ok(n)
}
impl Config {
    pub fn load() -> Result<Self> {
        // Missing .env is allowed for systemd / environment-injected credentials.
        match dotenvy::from_path(".env") {
            Ok(_) => {}
            Err(dotenvy::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => bail!("unable to load .env; check its syntax and permissions"),
        }
        let api_origin = origin(&required("BOT_SHARED_API_BASE_URL")?)?;
        let app_origin = origin(&required("APP_BASE_URL")?)?;
        let shared_secret = required("BOT_API_SHARED_SECRET")?;
        if shared_secret.len() < 32 {
            bail!("BOT_API_SHARED_SECRET must contain at least 32 characters");
        }
        let bypass = optional("VERCEL_AUTOMATION_BYPASS_SECRET");
        if let Some(ref b) = bypass {
            if b.len() < 16
                || b.chars().any(char::is_whitespace)
                || api_origin.origin().ascii_serialization() != STAGING_ORIGIN
            {
                bail!("Vercel bypass is restricted to the authorized HTTPS staging origin and must be valid");
            }
        }
        let attendance_channel = id(
            "DISCORD_ATTENDANCE_CHANNEL_ID",
            required("DISCORD_ATTENDANCE_CHANNEL_ID")?,
        )?;
        let approval_channel = optional_id("DISCORD_APPROVAL_CHANNEL_ID")?;
        if approval_channel == Some(attendance_channel) {
            bail!("approval channel must be separate from attendance channel");
        }
        let log_level = optional("LOG_LEVEL").unwrap_or_else(|| "info".into());
        if !matches!(log_level.as_str(), "debug" | "info" | "warn" | "error") {
            bail!("invalid LOG_LEVEL");
        }
        Ok(Self {
            token: required("DISCORD_BOT_TOKEN")?,
            app_id: id(
                "DISCORD_APPLICATION_ID",
                required("DISCORD_APPLICATION_ID")?,
            )?,
            guild_id: id("DISCORD_GUILD_ID", required("DISCORD_GUILD_ID")?)?,
            attendance_channel,
            approval_channel,
            panel_message: optional_id("DISCORD_ATTENDANCE_PANEL_MESSAGE_ID")?,
            api_origin,
            app_origin,
            shared_secret,
            bypass,
            timeout_ms: number("BOT_API_TIMEOUT_MS", 15000, 1000, 30000)?,
            retries: number("BOT_API_MAX_RETRIES", 2, 0, 4)?,
            log_level,
        })
    }
}

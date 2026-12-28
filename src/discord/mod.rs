//! Discord REST transport. Token is only sent to Discord; interaction tokens are never logged.
use anyhow::{bail, Context, Result};
use reqwest::{Client, Method};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone)]
pub struct Discord {
    client: Client,
    token: String,
}
pub fn mentions() -> Value {
    json!({"parse":[],"replied_user":false})
}
impl Discord {
    pub fn new(token: &str) -> Result<Self> {
        Ok(Self {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()?,
            token: token.into(),
        })
    }
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        authenticated: bool,
    ) -> Result<Value> {
        // Callers build paths only from Discord IDs, fixed route fragments and Discord-issued interaction tokens.
        if !path.starts_with('/')
            || path.contains("..")
            || path.contains('\\')
            || path.starts_with("//")
        {
            bail!("unsafe Discord REST path");
        }
        let mut req = self
            .client
            .request(method, format!("https://discord.com/api/v10{path}"));
        if authenticated {
            req = req.header("authorization", format!("Bot {}", self.token));
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let r = req
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Discord REST request unavailable"))?;
        let status = r.status();
        if !status.is_success() {
            bail!("Discord REST request returned HTTP {}", status.as_u16());
        }
        if status.as_u16() == 204 {
            return Ok(Value::Null);
        }
        r.json::<Value>()
            .await
            .context("Discord returned invalid response")
    }
    pub async fn get(&self, path: &str) -> Result<Value> {
        self.request(Method::GET, path, None, true).await
    }
    pub async fn send(&self, channel: u64, payload: Value) -> Result<Value> {
        self.request(
            Method::POST,
            &format!("/channels/{channel}/messages"),
            Some(payload),
            true,
        )
        .await
    }
    pub async fn channel(&self, id: u64, guild: u64) -> Result<()> {
        let v = self.get(&format!("/channels/{id}")).await?;
        if v["guild_id"].as_str() != Some(&guild.to_string())
            || !matches!(v["type"].as_u64(), Some(0 | 5))
        {
            bail!("configured channel is not a text/announcement channel in the configured guild");
        }
        Ok(())
    }
    pub async fn verify_identity(&self, app: u64) -> Result<()> {
        let v = self.get("/users/@me").await?;
        if v["id"].as_str() != Some(&app.to_string()) {
            bail!("Discord token/application ID mismatch");
        }
        Ok(())
    }
    pub async fn callback(&self, id: u64, token: &str, kind: u64, data: Value) -> Result<()> {
        if token.is_empty()
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            bail!("invalid interaction token");
        }
        self.request(
            Method::POST,
            &format!("/interactions/{id}/{token}/callback"),
            Some(json!({"type":kind,"data":data})),
            false,
        )
        .await?;
        Ok(())
    }
    pub async fn edit_reply(&self, app: u64, token: &str, embed: Value) -> Result<()> {
        if token.is_empty()
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            bail!("invalid interaction token");
        }
        self.request(
            Method::PATCH,
            &format!("/webhooks/{app}/{token}/messages/@original"),
            Some(json!({"embeds":[embed],"allowed_mentions":mentions()})),
            false,
        )
        .await?;
        Ok(())
    }
}

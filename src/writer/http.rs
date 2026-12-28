//! Bounded HTTP transport shared by writer adapters. Never follows redirects,
//! never includes secrets, request URLs or response bodies in errors.
use anyhow::{ensure, Result};
use reqwest::{Client, Response};
use serde_json::Value;
use std::time::Duration;
use url::Url;

pub fn client() -> Result<Client> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .connect_timeout(Duration::from_secs(4))
        .no_proxy()
        .build()
        .map_err(|_| anyhow::anyhow!("writer HTTP client unavailable"))
}

pub fn validate_origin(url: &Url, domain: &str) -> Result<()> {
    ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path() == "/"
            && url.host_str().is_some_and(
                |h| h == domain || (domain == "upstash.io" && h.ends_with(".upstash.io"))
            ),
        "unapproved writer HTTPS origin"
    );
    Ok(())
}

pub async fn json_response(mut response: Response) -> Result<Value> {
    let limit = 16 * 1024 * 1024;
    ensure!(
        response.content_length().unwrap_or(0) <= limit,
        "oversized writer response"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("writer HTTP response interrupted"))?
    {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= limit as usize,
            "oversized writer response"
        );
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("malformed writer HTTP response"))
}

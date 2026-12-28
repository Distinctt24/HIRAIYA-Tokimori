use crate::{
    config::{Config, STAGING_ORIGIN},
    contracts::{canonical, safe_command_id, sign},
};
use reqwest::{Client, Method, StatusCode};
use serde_json::Value;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

#[derive(Clone)]
pub struct Api {
    client: Client,
    origin: Url,
    secret: String,
    bypass: Option<String>,
    retries: usize,
}
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Confirmed(Value),
    Pending {
        command: Option<String>,
        state: String,
    },
    Failed {
        status: u16,
        code: String,
        message: String,
    },
}
fn failure(status: u16, code: &str, message: &str) -> Reply {
    Reply::Failed {
        status,
        code: code.into(),
        message: message.into(),
    }
}
fn safe_text(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_owned();
    for secret in secrets.iter().filter(|s| s.len() >= 8) {
        out = out.replace(secret, "[REDACTED]");
    }
    out.chars().take(500).collect()
}
pub fn decode(status: u16, body: Value) -> Reply {
    if status == 202 {
        if body["ok"] == true {
            return Reply::Pending {
                command: body["data"]["commandId"]
                    .as_str()
                    .filter(|v| safe_command_id(v))
                    .map(str::to_owned),
                state: body["data"]["state"]
                    .as_str()
                    .unwrap_or("QUEUED")
                    .chars()
                    .take(24)
                    .collect(),
            };
        }
        return failure(
            502,
            "INVALID_RESPONSE",
            "Malformed pending response; verify My Progress before retrying.",
        );
    }
    if (200..300).contains(&status) && body["ok"] == true && body["data"].is_object() {
        return Reply::Confirmed(body["data"].clone());
    }
    if body["ok"] == false {
        return failure(
            status,
            body["error"]["code"]
                .as_str()
                .unwrap_or("STORAGE_UNAVAILABLE"),
            body["error"]["message"]
                .as_str()
                .unwrap_or("Request rejected."),
        );
    }
    failure(status,"INVALID_RESPONSE","Attendance service returned an unexpected response. Verify your attendance before retrying.")
}
impl Api {
    pub fn new(c: &Config) -> anyhow::Result<Self> {
        Ok(Self {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_millis(c.timeout_ms))
                .build()?,
            origin: c.api_origin.clone(),
            secret: c.shared_secret.clone(),
            bypass: c.bypass.clone(),
            retries: c.retries,
        })
    }
    pub async fn get(&self, path: &str) -> Reply {
        self.request(Method::GET, path, None, None).await
    }
    pub async fn post(&self, path: &str, body: Value, idem: &str) -> Reply {
        self.request(Method::POST, path, Some(body), Some(idem))
            .await
    }
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        idem: Option<&str>,
    ) -> Reply {
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.contains('\\')
            || (method == Method::POST && idem.is_none())
        {
            return failure(
                400,
                "VALIDATION_ERROR",
                "Refused unsafe API destination or missing idempotency key.",
            );
        }
        let url = match self.origin.join(path) {
            Ok(u) if u.origin() == self.origin.origin() => u,
            _ => return failure(400, "VALIDATION_ERROR", "Refused cross-origin API request."),
        };
        let raw = body
            .map(|v| serde_json::to_vec(&v).expect("JSON Value serializes"))
            .unwrap_or_default();
        for i in 0..=self.retries {
            let now = chrono::Utc::now().timestamp().to_string();
            let nonce = Uuid::new_v4().simple().to_string();
            let signature = sign(
                &self.secret,
                &canonical(method.as_str(), &url, &now, &nonce, idem, &raw),
            );
            let mut req = self
                .client
                .request(method.clone(), url.clone())
                .header("x-bot-signature-version", "v1")
                .header("x-bot-timestamp", now)
                .header("x-bot-nonce", nonce)
                .header("x-bot-signature", signature);
            if let Some(key) = idem {
                req = req.header("x-idempotency-key", key);
            }
            if let Some(b) = &self.bypass {
                if url.origin().ascii_serialization() == STAGING_ORIGIN {
                    req = req.header("x-vercel-protection-bypass", b);
                }
            }
            if method == Method::POST {
                req = req
                    .header("content-type", "application/json")
                    .body(raw.clone());
            }
            let default_delay = 200u64.saturating_mul(1 << i).min(3000);
            match req.send().await {
                Ok(r)=>{
                    let status=r.status();
                    if status.is_redirection(){return failure(status.as_u16(),"STORAGE_UNAVAILABLE","Unexpected redirect refused without forwarding credentials.");}
                    if (status==StatusCode::TOO_MANY_REQUESTS||status.is_server_error()) && i<self.retries {
                        let delay=r.headers().get("retry-after").and_then(|v|v.to_str().ok()).and_then(|s|s.parse::<u64>().ok()).map(|s|s.saturating_mul(1000).min(3000)).unwrap_or(default_delay);
                        tokio::time::sleep(Duration::from_millis(delay)).await; continue;
                    }
                    let mut reply=match r.json::<Value>().await {Ok(v)=>decode(status.as_u16(),v),Err(_)=>failure(status.as_u16(),"INVALID_RESPONSE","Invalid or unavailable attendance response. Verify My Progress before retrying.")};
                    if let Reply::Failed{message,code,..}=&mut reply {
                        let secrets=[self.secret.as_str(),self.bypass.as_deref().unwrap_or("")];
                        *message=safe_text(message,&secrets); *code=safe_text(code,&secrets);
                    }
                    return reply;
                }
                Err(_) if i<self.retries => tokio::time::sleep(Duration::from_millis(default_delay)).await,
                Err(_)=>return failure(503,"STORAGE_UNAVAILABLE","Unable to confirm the request. Check My Progress or My DTR before submitting again."),
            }
        }
        failure(
            503,
            "STORAGE_UNAVAILABLE",
            "Attendance confirmation is unavailable.",
        )
    }
    pub async fn settle(&self, mut result: Reply, user: u64) -> Reply {
        // Never trust an arbitrary status URL supplied by a response. Build our own owner-scoped path.
        let command = match &result {
            Reply::Pending {
                command: Some(id), ..
            } if safe_command_id(id) => id.clone(),
            _ => return result,
        };
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if let Reply::Confirmed(v) = self
                .get(&format!("/api/operations/{command}?discordUserId={user}"))
                .await
            {
                if v["commandId"].as_str() != Some(command.as_str()) {
                    continue;
                }
                match v["state"].as_str() {
                    Some("SUCCEEDED") if v["resultData"].is_object()=>return Reply::Confirmed(v["resultData"].clone()),
                    Some("FAILED"|"EXPIRED")=>return failure(409,"OPERATION_FAILED","The attendance operation did not complete. Check My Progress or contact your supervisor."),
                    Some("AMBIGUOUS")=>return Reply::Pending{command:Some(command),state:"AMBIGUOUS".into()},
                    Some("QUEUED"|"EXECUTING")=>result=Reply::Pending{command:Some(command.clone()),state:v["state"].as_str().unwrap().into()},
                    _=>{}
                }
            }
        }
        result
    }
}

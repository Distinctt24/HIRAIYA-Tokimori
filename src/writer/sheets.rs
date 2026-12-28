//! Isolated Google Sheets v4 adapter. No network calls on construction, and no
//! automatic retry of mutation requests that may have committed.
use super::{http, schema};
use anyhow::{ensure, Result};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use chrono::Utc;
use ring::{
    rand::SystemRandom,
    signature::{RsaKeyPair, RSA_PKCS1_SHA256},
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use url::Url;

const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const SCOPES: &str = "https://www.googleapis.com/auth/spreadsheets";
const BASE: &str = "https://sheets.googleapis.com/v4/spreadsheets";
const TITLE: &str = "HIRAIYA DTR — WRITER TEST";

pub struct Credential {
    email: String,
    key: RsaKeyPair,
}
impl Credential {
    pub fn new(email: String, pem: &str) -> Result<Self> {
        ensure!(
            email.ends_with(".iam.gserviceaccount.com") && !email.contains(char::is_whitespace),
            "invalid service account email"
        );
        let pem = pem.replace("\\n", "\n");
        let lines: Vec<_> = pem.trim().lines().collect();
        ensure!(
            lines.first() == Some(&"-----BEGIN PRIVATE KEY-----")
                && lines.last() == Some(&"-----END PRIVATE KEY-----"),
            "expected PKCS#8 service account key"
        );
        let der = STANDARD
            .decode(lines[1..lines.len() - 1].join(""))
            .map_err(|_| anyhow::anyhow!("invalid service account key encoding"))?;
        let key = RsaKeyPair::from_pkcs8(&der)
            .map_err(|_| anyhow::anyhow!("invalid RSA service account key"))?;
        Ok(Self { email, key })
    }
    pub fn assertion(&self, now: i64) -> Result<String> {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims=URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"iss":self.email,"scope":SCOPES,"aud":TOKEN_URL,"iat":now,"exp":now.checked_add(3600).ok_or_else(||anyhow::anyhow!("invalid token time"))?}))?);
        let unsigned = format!("{header}.{claims}");
        let mut signature = vec![0; self.key.public().modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                unsigned.as_bytes(),
                &mut signature,
            )
            .map_err(|_| anyhow::anyhow!("service account signing failed"))?;
        Ok(format!("{unsigned}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }
}

#[derive(Default)]
pub struct Pacer {
    reads: Mutex<VecDeque<Instant>>,
    writes: Mutex<VecDeque<Instant>>,
}
impl Pacer {
    pub async fn take(&self, write: bool, deadline: Instant) -> Result<()> {
        let queue = if write { &self.writes } else { &self.reads };
        loop {
            let mut q = queue.lock().await;
            let now = Instant::now();
            ensure!(
                now < deadline,
                "Sheets execution deadline exceeded before request"
            );
            while q
                .front()
                .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
            {
                q.pop_front();
            }
            if q.len() < 54 {
                q.push_back(now);
                return Ok(());
            }
            let wake = q[0] + Duration::from_secs(60);
            ensure!(
                wake < deadline,
                "Sheets quota wait would exceed execution deadline"
            );
            drop(q);
            tokio::time::sleep_until(wake.into()).await;
        }
    }
}

pub struct Sheets {
    http: reqwest::Client,
    sheet: String,
    credential: Credential,
    token: Mutex<Option<(String, i64)>>,
    pacer: Pacer,
}
#[derive(Clone, Debug)]
pub struct Tab {
    pub sheet_id: i64,
    pub rows: Vec<Vec<String>>,
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub tabs: BTreeMap<String, Tab>,
}
impl Snapshot {
    pub fn validate(&self) -> Result<()> {
        let headers = self
            .tabs
            .iter()
            .map(|(name, tab)| (name.clone(), tab.rows.first().cloned().unwrap_or_default()))
            .collect();
        schema::validate(&headers)
    }
    pub fn tab(&self, name: &str) -> Result<&Tab> {
        self.tabs
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("required spreadsheet tab absent"))
    }
}
#[derive(Clone, Debug)]
pub enum RowChange {
    Append {
        tab: String,
        row: Vec<String>,
    },
    Replace {
        tab: String,
        row_index: usize,
        row: Vec<String>,
    },
}
fn row_data(row: &[String]) -> Value {
    json!({"values":row.iter().map(|s|json!({"userEnteredValue":{"stringValue":s}})).collect::<Vec<_>>()})
}
/// Build atomic spreadsheets.batchUpdate request. Explicit stringValue avoids
/// formula execution even for strings beginning with =, +, -, @.
pub fn batch_body(snapshot: &Snapshot, changes: &[RowChange]) -> Result<Value> {
    snapshot.validate()?;
    ensure!(
        !changes.is_empty() && changes.len() <= 100,
        "invalid atomic batch size"
    );
    let expected = schema::expected();
    let mut requests = vec![];
    for change in changes {
        let (name, row, index) = match change {
            RowChange::Append { tab, row } => (tab, row, None),
            RowChange::Replace {
                tab,
                row_index,
                row,
            } => (tab, row, Some(*row_index)),
        };
        let tab = snapshot.tab(name)?;
        ensure!(
            expected.get(name).is_some_and(|h| h.len() == row.len()),
            "row width mismatch"
        );
        ensure!(
            row.iter().all(|s| s.len() <= 30_000),
            "cell exceeds safe length"
        );
        if let Some(index) = index {
            ensure!(
                index > 0 && index < tab.rows.len(),
                "cannot overwrite header or absent row"
            );
            requests.push(json!({"updateCells":{"start":{"sheetId":tab.sheet_id,"rowIndex":index,"columnIndex":0},"rows":[row_data(row)],"fields":"userEnteredValue"}}));
        } else {
            requests.push(json!({"appendCells":{"sheetId":tab.sheet_id,"rows":[row_data(row)],"fields":"userEnteredValue"}}));
        }
    }
    Ok(json!({"requests":requests,"includeSpreadsheetInResponse":false}))
}
impl Sheets {
    pub fn new(sheet: String, approved_test: &str, credential: Credential) -> Result<Self> {
        ensure!(
            sheet == approved_test
                && (20..=128).contains(&sheet.len())
                && sheet
                    .bytes()
                    .all(|x| x.is_ascii_alphanumeric() || x == b'-' || x == b'_'),
            "disposable spreadsheet ID not explicitly approved"
        );
        Ok(Self {
            http: http::client()?,
            sheet,
            credential,
            token: Mutex::new(None),
            pacer: Pacer::default(),
        })
    }
    async fn token(&self) -> Result<String> {
        let mut cache = self.token.lock().await;
        let now = Utc::now().timestamp();
        if let Some((token, expires)) = cache.as_ref() {
            if *expires > now + 60 {
                return Ok(token.clone());
            }
        }
        let assertion = self.credential.assertion(now)?;
        let res = self
            .http
            .post(TOKEN_URL)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", &assertion),
            ])
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Google token request failed"))?;
        ensure!(res.status().is_success(), "Google token exchange rejected");
        let value = http::json_response(res).await?;
        let token = value["access_token"]
            .as_str()
            .filter(|x| !x.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Google token absent"))?
            .to_owned();
        let expires = value["expires_in"]
            .as_i64()
            .filter(|x| *x > 60 && *x <= 3600)
            .ok_or_else(|| anyhow::anyhow!("invalid Google token expiry"))?;
        *cache = Some((token.clone(), now + expires));
        Ok(token)
    }
    async fn read(&self, url: Url, deadline: Instant) -> Result<Value> {
        for i in 0..=2 {
            let token = self.token().await?;
            self.pacer.take(false, deadline).await?;
            let res = self
                .http
                .get(url.clone())
                .bearer_auth(token)
                .send()
                .await
                .map_err(|_| anyhow::anyhow!("Google Sheets read failed"))?;
            let status = res.status();
            if status.is_success() {
                return http::json_response(res).await;
            }
            if status.as_u16() == 429 && i < 2 {
                let retry = res
                    .headers()
                    .get("retry-after")
                    .and_then(|s| s.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(2u64.pow(i + 1));
                let wait = Duration::from_secs(retry.max(1));
                ensure!(
                    Instant::now()
                        .checked_add(wait)
                        .is_some_and(|t| t < deadline),
                    "Sheets read retry exceeds deadline"
                );
                tokio::time::sleep(wait).await;
                continue;
            }
            anyhow::bail!("Google Sheets read rejected (HTTP {})", status.as_u16());
        }
        anyhow::bail!("Google Sheets read retry exhausted")
    }
    async fn metadata(&self, deadline: Instant) -> Result<BTreeMap<String, i64>> {
        let mut url = Url::parse(&format!("{BASE}/{}", self.sheet))?;
        url.query_pairs_mut().append_pair(
            "fields",
            "spreadsheetId,properties(title),sheets(properties(sheetId,title))",
        );
        let value = self.read(url, deadline).await?;
        ensure!(
            value["spreadsheetId"] == self.sheet && value["properties"]["title"] == TITLE,
            "refused non-disposable spreadsheet target"
        );
        let mut map = BTreeMap::new();
        for item in value["sheets"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("spreadsheet metadata missing tabs"))?
        {
            let p = &item["properties"];
            let name = p["title"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("tab name absent"))?;
            let id = p["sheetId"]
                .as_i64()
                .filter(|n| *n >= 0)
                .ok_or_else(|| anyhow::anyhow!("tab ID absent"))?;
            ensure!(
                map.insert(name.to_owned(), id).is_none(),
                "duplicate tab name"
            );
        }
        Ok(map)
    }
    pub async fn snapshot(&self, deadline: Instant) -> Result<Snapshot> {
        let metadata = self.metadata(deadline).await?;
        let headers = schema::expected();
        let mut url = Url::parse(&format!("{BASE}/{}/values:batchGet", self.sheet))?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("valueRenderOption", "UNFORMATTED_VALUE");
            for (name, h) in &headers {
                ensure!(metadata.contains_key(name), "missing operational tab");
                let last = (b'A' + h.len() as u8 - 1) as char;
                q.append_pair("ranges", &format!("'{name}'!A:{last}"));
            }
        }
        let value = self.read(url, deadline).await?;
        let ranges = value["valueRanges"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("missing value ranges"))?;
        ensure!(ranges.len() == headers.len(), "incomplete batch read");
        let mut tabs = BTreeMap::new();
        for ((name, _), range) in headers.iter().zip(ranges) {
            let prefix = format!("'{name}'!");
            ensure!(
                range["range"]
                    .as_str()
                    .is_some_and(|s| s.starts_with(&prefix) || s.starts_with(&format!("{name}!"))),
                "unexpected range identity"
            );
            let rows = range["values"]
                .as_array()
                .ok_or_else(|| anyhow::anyhow!("empty required tab"))?
                .iter()
                .map(|r| {
                    r.as_array()
                        .ok_or_else(|| anyhow::anyhow!("invalid cell row"))?
                        .iter()
                        .map(|c| match c {
                            Value::String(s) => Ok(s.clone()),
                            Value::Number(n) => Ok(n.to_string()),
                            Value::Bool(v) => Ok(if *v { "TRUE" } else { "FALSE" }.into()),
                            Value::Null => Ok(String::new()),
                            _ => anyhow::bail!("invalid unformatted cell"),
                        })
                        .collect::<Result<Vec<_>>>()
                })
                .collect::<Result<Vec<_>>>()?;
            tabs.insert(
                name.clone(),
                Tab {
                    sheet_id: metadata[name],
                    rows,
                },
            );
        }
        let snap = Snapshot { tabs };
        snap.validate()?;
        Ok(snap)
    }
    /// Only callable by a future gated executor; never invoked from the CLI.
    /// Returns error on all non-2xx, including 429; never retries writes.
    pub async fn apply_isolated(
        &self,
        snapshot: &Snapshot,
        changes: &[RowChange],
        deadline: Instant,
    ) -> Result<()> {
        let body = batch_body(snapshot, changes)?;
        let token = self.token().await?;
        let metadata = self.metadata(deadline).await?;
        ensure!(
            snapshot
                .tabs
                .iter()
                .all(|(name, t)| metadata.get(name) == Some(&t.sheet_id)),
            "spreadsheet schema changed; aborting mutation"
        );
        self.pacer.take(true, deadline).await?;
        let res = self
            .http
            .post(format!("{BASE}/{}:batchUpdate", self.sheet))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("ambiguous Google Sheets write; do not retry"))?;
        ensure!(
            res.status().is_success(),
            "Google Sheets mutation not confirmed; reconcile before retry"
        );
        let value = http::json_response(res).await?;
        ensure!(
            value["spreadsheetId"] == self.sheet
                && value["replies"]
                    .as_array()
                    .is_some_and(|r| r.len() == changes.len()),
            "Google Sheets write response incomplete; reconcile"
        );
        Ok(())
    }
}

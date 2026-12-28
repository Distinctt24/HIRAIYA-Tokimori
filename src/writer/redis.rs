//! Upstash REST protocol adapter. Methods are not invoked by the offline CLI.
//! An injected loopback backend is used only in module tests.
use super::{
    http,
    protocol::{SignedResult, State},
    queue::{decode_entries, Entry, Keys, GROUP},
};
use anyhow::{ensure, Result};
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

const RENEW: &str = r#"local v=redis.call('GET',KEYS[1]); if not v then return 0 end; local ok,o=pcall(cjson.decode,v); if not ok or type(o)~='table' or o.ownerId~=ARGV[1] then return 0 end; redis.call('SET',KEYS[1],ARGV[2],'PX',ARGV[3]); return 1"#;
const RELEASE: &str = r#"local v=redis.call('GET',KEYS[1]); if not v then return 0 end; local ok,o=pcall(cjson.decode,v); if not ok or type(o)~='table' or o.ownerId~=ARGV[1] then return 0 end; return redis.call('DEL',KEYS[1])"#;
// Atomic result publication + XACK + XDEL under lease ownership; no deletion of ambiguous entries.
const TERMINAL: &str = r#"local v=redis.call('GET',KEYS[1]); if not v then return 0 end; local ok,o=pcall(cjson.decode,v); if not ok or type(o)~='table' or o.ownerId~=ARGV[1] then return 0 end; redis.call('SET',KEYS[2],ARGV[2],'EX',86400); redis.call('XACK',KEYS[3],ARGV[3],ARGV[4]); redis.call('XDEL',KEYS[3],ARGV[4]); return 1"#;

pub struct Redis {
    client: reqwest::Client,
    endpoint: Url,
    token: String,
    keys: Keys,
    namespace: String,
    secret: String,
    units: AtomicU64,
    budget: u64,
}
impl Redis {
    pub fn new(endpoint: Url, token: String, namespace: &str, secret: String) -> Result<Self> {
        http::validate_origin(&endpoint, "upstash.io")?;
        ensure!(
            namespace == "staging-writer",
            "only isolated staging namespace allowed in migration"
        );
        Self::construct(endpoint, token, namespace, secret)
    }
    fn construct(endpoint: Url, token: String, namespace: &str, secret: String) -> Result<Self> {
        ensure!(
            !token.is_empty() && secret.len() >= 32,
            "missing Redis authentication settings"
        );
        Ok(Self {
            client: http::client()?,
            endpoint,
            token,
            keys: Keys::new(namespace)?,
            namespace: namespace.into(),
            secret,
            units: AtomicU64::new(0),
            budget: 450_000,
        })
    }
    pub fn units(&self) -> u64 {
        self.units.load(Ordering::SeqCst)
    }
    pub fn backoff(&self) -> bool {
        self.units() >= self.budget * 75 / 100
    }
    // Count attempts (including outages). No retries of ambiguous commands.
    async fn execute(&self, command: Value, units: u64) -> Result<Value> {
        self.units
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                n.checked_add(units)
                    .filter(|n| *n <= self.budget * 95 / 100)
            })
            .map_err(|_| anyhow::anyhow!("Redis attempt budget exhausted"))?;
        let res = self
            .client
            .post(self.endpoint.clone())
            .bearer_auth(&self.token)
            .json(&command)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Redis HTTP request failed; outcome unknown"))?;
        let status = res.status();
        let body = http::json_response(res).await?;
        if let Some(error) = body["error"].as_str() {
            if command[0] == "XGROUP" && error.contains("BUSYGROUP") {
                return Ok(json!("OK"));
            }
            anyhow::bail!("Redis command rejected (HTTP {})", status.as_u16());
        }
        ensure!(
            status.is_success() && body.get("result").is_some(),
            "Redis response rejected (HTTP {})",
            status.as_u16()
        );
        Ok(body["result"].clone())
    }
    pub async fn ensure_group(&self) -> Result<()> {
        ensure!(
            self.execute(
                json!([
                    "XGROUP",
                    "CREATE",
                    self.keys.stream(),
                    GROUP,
                    "0",
                    "MKSTREAM"
                ]),
                1
            )
            .await?
                == "OK",
            "unexpected XGROUP result"
        );
        Ok(())
    }
    fn lease_value(owner: &str, poll_ms: u64, ready: bool) -> Result<String> {
        ensure!(uuid::Uuid::parse_str(owner).is_ok(), "invalid lease owner");
        ensure!(
            (2_000..=120_000).contains(&poll_ms),
            "invalid poll interval"
        );
        Ok(json!({"ownerId":owner,"updatedAt":Utc::now().to_rfc3339_opts(SecondsFormat::Millis,true),"mode":"pc_writer","pollIntervalMs":poll_ms,"ready":ready}).to_string())
    }
    // A migration adapter must never advertise readiness. Complete executor first.
    pub async fn acquire_not_ready(&self, owner: &str, poll_ms: u64) -> Result<bool> {
        let v = Self::lease_value(owner, poll_ms, false)?;
        Ok(self
            .execute(json!(["SET", self.keys.lease(), v, "NX", "PX", 180000]), 1)
            .await?
            == "OK")
    }
    pub async fn renew_not_ready(&self, owner: &str, poll_ms: u64) -> Result<bool> {
        let v = Self::lease_value(owner, poll_ms, false)?;
        Ok(self
            .execute(
                json!(["EVAL", RENEW, 1, self.keys.lease(), owner, v, 180000]),
                3,
            )
            .await?
            == 1)
    }
    pub async fn release(&self, owner: &str) -> Result<bool> {
        ensure!(uuid::Uuid::parse_str(owner).is_ok(), "invalid lease owner");
        Ok(self
            .execute(json!(["EVAL", RELEASE, 1, self.keys.lease(), owner]), 3)
            .await?
            == 1)
    }
    pub async fn read_result(&self, id: &str) -> Result<Option<SignedResult>> {
        let v = self
            .execute(json!(["GET", self.keys.result(id)?]), 1)
            .await?;
        if v.is_null() {
            return Ok(None);
        }
        let result: SignedResult = serde_json::from_str(
            v.as_str()
                .ok_or_else(|| anyhow::anyhow!("invalid result value"))?,
        )?;
        result.verify(&self.secret, &self.namespace)?;
        ensure!(result.command_id == id, "result command identity mismatch");
        Ok(Some(result))
    }
    // Transport primitives for future orchestration; not exposed by CLI.
    pub async fn claim(&self, consumer: &str, count: u16) -> Result<Vec<Entry>> {
        ensure!((1..=20).contains(&count), "invalid batch size");
        let v = self
            .execute(
                json!([
                    "XREADGROUP",
                    "GROUP",
                    GROUP,
                    consumer,
                    "COUNT",
                    count,
                    "STREAMS",
                    self.keys.stream(),
                    ">"
                ]),
                1,
            )
            .await?;
        if v.is_null() || v.as_array().is_some_and(Vec::is_empty) {
            return Ok(vec![]);
        }
        ensure!(
            v.as_array().is_some_and(|v| v.len() == 1) && v[0][0] == self.keys.stream(),
            "unexpected stream identity"
        );
        decode_entries(&v[0][1])
    }
    pub async fn reclaim(
        &self,
        consumer: &str,
        cursor: &str,
        count: u16,
    ) -> Result<(String, Vec<Entry>)> {
        ensure!((1..=20).contains(&count), "invalid batch size");
        let v = self
            .execute(
                json!([
                    "XAUTOCLAIM",
                    self.keys.stream(),
                    GROUP,
                    consumer,
                    30000,
                    cursor,
                    "COUNT",
                    count
                ]),
                1,
            )
            .await?;
        let next = v[0]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("invalid reclaim cursor"))?
            .to_owned();
        ensure!(
            v[2].is_null() || v[2].as_array().is_some_and(Vec::is_empty),
            "pending stream entries lost; reconciliation required"
        );
        Ok((next, decode_entries(&v[1])?))
    }
    pub async fn finish(&self, owner: &str, id: &str, result: &SignedResult) -> Result<bool> {
        ensure!(uuid::Uuid::parse_str(owner).is_ok(), "invalid lease owner");
        ensure!(
            matches!(
                result.state,
                State::Succeeded | State::Failed | State::Expired
            ),
            "non-terminal result must never be pruned"
        );
        result.verify(&self.secret, &self.namespace)?;
        Ok(self
            .execute(
                json!([
                    "EVAL",
                    TERMINAL,
                    3,
                    self.keys.lease(),
                    self.keys.result(&result.command_id)?,
                    self.keys.stream(),
                    owner,
                    serde_json::to_string(result)?,
                    GROUP,
                    id
                ]),
                6,
            )
            .await?
            == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };
    fn mock(replies: Vec<(&'static str, Value)>) -> (Url, thread::JoinHandle<Vec<Value>>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}", server.local_addr().unwrap())).unwrap();
        let worker = thread::spawn(move || {
            let mut seen = vec![];
            for (status, body) in replies {
                let (mut socket, _) = server.accept().unwrap();
                let mut reader = BufReader::new(&socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with("POST / "));
                let mut len = 0;
                let mut auth = false;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            len = v.trim().parse().unwrap()
                        }
                        if k.eq_ignore_ascii_case("authorization") {
                            auth = v.trim() == "Bearer test-token"
                        }
                    }
                }
                assert!(auth);
                let mut data = vec![0; len];
                reader.read_exact(&mut data).unwrap();
                seen.push(serde_json::from_slice(&data).unwrap());
                drop(reader);
                let body = body.to_string();
                write!(socket,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
            seen
        });
        (url, worker)
    }
    fn fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../tests/fixtures/writer/protocol-parity.json"
        ))
        .unwrap()
    }
    #[tokio::test]
    async fn group_restart_lease_and_claim_wire_compatibility() {
        let f = fixture();
        let (url, worker) = mock(vec![
            (
                "400 Bad Request",
                json!({"error":"BUSYGROUP Consumer Group name already exists"}),
            ),
            ("200 OK", json!({"result":"OK"})),
            ("200 OK", json!({"result":1})),
            (
                "200 OK",
                json!({"result":[["staging-writer:write:stream",[["1-0",["envelope",f["command"].to_string()]]]]]}),
            ),
            ("200 OK", json!({"result":1})),
        ]);
        let redis = Redis::construct(
            url,
            "test-token".into(),
            "staging-writer",
            f["secret"].as_str().unwrap().into(),
        )
        .unwrap();
        let owner = uuid::Uuid::new_v4().to_string();
        redis.ensure_group().await.unwrap();
        assert!(redis.acquire_not_ready(&owner, 10000).await.unwrap());
        assert!(redis.renew_not_ready(&owner, 30000).await.unwrap());
        let claimed = redis.claim("test-consumer", 20).await.unwrap();
        assert_eq!(claimed.len(), 1);
        claimed[0]
            .command
            .verify(f["secret"].as_str().unwrap(), "staging-writer")
            .unwrap();
        assert!(redis.release(&owner).await.unwrap());
        let seen = worker.join().unwrap();
        assert_eq!(redis.units(), 9);
        assert_eq!(
            seen[0],
            json!([
                "XGROUP",
                "CREATE",
                "staging-writer:write:stream",
                GROUP,
                "0",
                "MKSTREAM"
            ])
        );
        let lease: Value = serde_json::from_str(seen[1][2].as_str().unwrap()).unwrap();
        assert_eq!(lease["ready"], false);
        assert_eq!(lease["ownerId"], owner);
        assert_eq!(
            seen[3],
            json!([
                "XREADGROUP",
                "GROUP",
                GROUP,
                "test-consumer",
                "COUNT",
                20,
                "STREAMS",
                "staging-writer:write:stream",
                ">"
            ])
        );
    }
    #[tokio::test]
    async fn signed_result_and_terminal_prune_require_verified_terminal_state() {
        let f = fixture();
        let (url, worker) = mock(vec![
            ("200 OK", json!({"result":f["result"].to_string()})),
            ("200 OK", json!({"result":1})),
        ]);
        let redis = Redis::construct(
            url,
            "test-token".into(),
            "staging-writer",
            f["secret"].as_str().unwrap().into(),
        )
        .unwrap();
        let mut result = redis
            .read_result("CMD-fixture-00000001")
            .await
            .unwrap()
            .unwrap();
        let owner = uuid::Uuid::new_v4().to_string();
        let saved = result.clone();
        result.state = State::Ambiguous;
        assert!(redis.finish(&owner, "1-0", &result).await.is_err());
        assert!(redis.finish(&owner, "1-0", &saved).await.unwrap());
        let seen = worker.join().unwrap();
        assert_eq!(seen[1][0], "EVAL");
        assert_eq!(seen[1][3], "staging-writer:writer:lease");
        assert_eq!(seen[1][6], owner);
        assert!(seen[1][1].as_str().unwrap().contains("XACK"));
    }
    #[test]
    fn reject_insecure_or_non_staging_origins() {
        let secret = "fixture-test-only-secret-32-bytes".to_owned();
        for url in [
            "http://test.upstash.io",
            "https://upstash.io.evil.invalid",
            "https://test.upstash.io/other",
            "https://test.upstash.io:8443",
        ] {
            assert!(Redis::new(
                Url::parse(url).unwrap(),
                "test-token".into(),
                "staging-writer",
                secret.clone()
            )
            .is_err());
        }
        assert!(Redis::new(
            Url::parse("https://test.upstash.io").unwrap(),
            "test-token".into(),
            "production",
            secret
        )
        .is_err());
    }
}

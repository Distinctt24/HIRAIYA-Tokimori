//! Pure queue key, admission timing and Redis response decoding helpers.
//! No live Redis connection, lease acquisition, command claim or acknowledgement.
use super::protocol::Command;
use anyhow::{ensure, Result};
use chrono::{DateTime, Datelike, Timelike, Utc};
use serde_json::Value;
pub const GROUP: &str = "hiraiya-pc-writer";
pub struct Keys(String);
impl Keys {
    pub fn new(namespace: &str) -> Result<Self> {
        ensure!(
            (2..=32).contains(&namespace.len())
                && namespace
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "unsafe namespace"
        );
        Ok(Self(namespace.into()))
    }
    pub fn stream(&self) -> String {
        format!("{}:write:stream", self.0)
    }
    pub fn lease(&self) -> String {
        format!("{}:writer:lease", self.0)
    }
    pub fn result(&self, id: &str) -> Result<String> {
        ensure!(crate::contracts::safe_command_id(id), "unsafe command id");
        Ok(format!("{}:write:result:{id}", self.0))
    }
}
pub fn poll_delay(now_ms: i64, last: Option<i64>, backoff: bool) -> Result<u64> {
    if backoff {
        return Ok(120_000);
    }
    if last.is_some_and(|x| x <= now_ms && now_ms - x <= 60_000) {
        return Ok(2000);
    }
    let manila = DateTime::<Utc>::from_timestamp_millis(
        now_ms
            .checked_add(28_800_000)
            .ok_or_else(|| anyhow::anyhow!("timestamp overflow"))?,
    )
    .ok_or_else(|| anyhow::anyhow!("invalid timestamp"))?;
    Ok(
        if manila.weekday().number_from_monday() <= 5 && (7..20).contains(&manila.hour()) {
            10_000
        } else {
            30_000
        },
    )
}
pub fn admitting(deadline_ms: i64, now_ms: i64, poll_ms: u64) -> bool {
    deadline_ms.saturating_sub(now_ms)
        > i64::try_from(poll_ms.saturating_add(5000)).unwrap_or(i64::MAX)
}
#[derive(Debug)]
pub struct Entry {
    pub id: String,
    pub command: Command,
}
pub fn decode_entries(entries: &Value) -> Result<Vec<Entry>> {
    let mut out = vec![];
    for row in entries
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("invalid entries"))?
    {
        let arr = row
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("invalid entry"))?;
        ensure!(arr.len() == 2, "bad entry length");
        let id = arr[0]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing stream id"))?;
        ensure!(
            id.split('-').count() == 2
                && id
                    .split('-')
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
            "invalid stream id"
        );
        let fields = arr[1]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("invalid fields"))?;
        ensure!(fields.len() % 2 == 0, "invalid field count");
        let envelopes: Vec<_> = fields
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|p| p[0] == "envelope")
            .collect();
        ensure!(envelopes.len() == 1, "ambiguous command envelope");
        let serialized = envelopes[0][1]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("invalid envelope"))?;
        ensure!(serialized.len() <= 1_048_576, "oversized envelope");
        out.push(Entry {
            id: id.into(),
            command: serde_json::from_str(serialized)?,
        });
    }
    Ok(out)
}

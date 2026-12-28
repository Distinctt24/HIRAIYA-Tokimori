//! Offline recovery journal primitive. Not a replacement for the existing
//! Google Sheets reconciliation logic or cross-host lease.
use super::protocol::{Operation, State};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Record {
    pub command_id: String,
    pub idempotency_key: String,
    pub scope_key: String,
    pub operation_type: Operation,
    pub actor_user_id: String,
    pub payload_sha256: String,
    pub state: State,
    pub expires_at: String,
    pub dispatched_at: Option<String>,
    pub updated_at: String,
    pub status_code: u16,
    pub result_data: Option<Value>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Disk {
    version: u8,
    updated_at: String,
    records: Vec<Record>,
}
pub struct Journal {
    path: PathBuf,
    records: BTreeMap<String, Record>,
    _lock: LocalLock,
}
struct LocalLock {
    path: PathBuf,
    token: String,
}
impl LocalLock {
    fn acquire(path: PathBuf) -> Result<Self> {
        let token = uuid::Uuid::new_v4().to_string();
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        f.write_all(token.as_bytes())?;
        f.sync_all()?;
        Ok(Self { path, token })
    }
}
impl Drop for LocalLock {
    fn drop(&mut self) {
        if fs::read_to_string(&self.path).ok().as_deref() == Some(&self.token) {
            let _ = fs::remove_file(&self.path);
        }
    }
}
impl Journal {
    /// Only use with a fresh isolated test directory; never point at production
    /// journal data or auto-delete a stale lock. Restart recovery needs an operator.
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let lock = LocalLock::acquire(dir.join("offline-rust.lock"))?;
        let path = dir.join("offline-rust-journal.json");
        let mut records = BTreeMap::new();
        if path.exists() {
            let disk: Disk = serde_json::from_reader(File::open(&path)?)?;
            ensure!(disk.version == 1, "unknown journal version");
            for rec in disk.records {
                let key = rec.idempotency_key.clone();
                ensure!(
                    records.insert(key, rec).is_none(),
                    "duplicate journal idempotency key"
                );
            }
        }
        Ok(Self {
            path,
            records,
            _lock: lock,
        })
    }
    pub fn get(&self, key: &str) -> Option<&Record> {
        self.records.get(key)
    }
    pub fn has_unresolved(&self) -> bool {
        self.records
            .values()
            .any(|r| matches!(r.state, State::Executing | State::Ambiguous))
    }
    pub fn quarantined(&self, scope: &str) -> bool {
        self.records
            .values()
            .any(|r| r.scope_key == scope && matches!(r.state, State::Executing | State::Ambiguous))
    }
    pub fn upsert(&mut self, rec: Record) -> Result<()> {
        if let Some(prev) = self.get(&rec.idempotency_key) {
            ensure!(
                prev.command_id == rec.command_id
                    && prev.actor_user_id == rec.actor_user_id
                    && prev.scope_key == rec.scope_key
                    && prev.operation_type == rec.operation_type
                    && prev.payload_sha256 == rec.payload_sha256,
                "idempotency conflict"
            );
            ensure!(
                matches!(
                    (prev.state, rec.state),
                    (State::Queued, State::Claimed)
                        | (State::Claimed, State::Executing)
                        | (
                            State::Queued | State::Claimed,
                            State::Failed | State::Expired
                        )
                        | (
                            State::Executing,
                            State::Succeeded | State::Failed | State::Ambiguous
                        )
                ),
                "invalid journal transition or terminal rewrite"
            );
        } else {
            ensure!(rec.state == State::Queued, "new record must be QUEUED");
        }
        let mut next = self.records.clone();
        next.insert(rec.idempotency_key.clone(), rec);
        let disk = Disk {
            version: 1,
            updated_at: chrono::Utc::now().to_rfc3339(),
            records: next.values().cloned().collect(),
        };
        let tmp = self
            .path
            .with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        let mut f = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
        serde_json::to_writer(&mut f, &disk)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &self.path)?;
        // Linux directory fsync so rename metadata survives power loss.
        File::open(self.path.parent().unwrap())?.sync_all()?;
        self.records = next;
        Ok(())
    }
}

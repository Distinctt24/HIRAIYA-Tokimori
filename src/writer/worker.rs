//! Serial execution lifecycle for offline/mock storage. Live stream lease and
//! publication remain intentionally disabled until cross-process parity and
//! reconciliation are demonstrated. Does not make remote requests by itself.
use super::{
    journal::{Journal, Record},
    planner,
    protocol::{epoch, Command, SignedResult, State},
    sheets::{batch_body, RowChange, Snapshot},
};
use anyhow::{ensure, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::Value;

/// Only synthetic test storage is provided. A live implementation requires
/// authoritative lease checks immediately before and after storage writes.
pub trait OfflineStorage {
    fn snapshot(&mut self) -> Result<Snapshot>;
    fn apply(&mut self, base: &Snapshot, changes: &[RowChange]) -> Result<()>;
}
#[derive(Clone)]
pub struct MemoryStorage {
    pub snapshot: Snapshot,
    pub writes: u64,
    pub fail_after_commit: bool,
}
impl OfflineStorage for MemoryStorage {
    fn snapshot(&mut self) -> Result<Snapshot> {
        Ok(self.snapshot.clone())
    }
    fn apply(&mut self, base: &Snapshot, changes: &[RowChange]) -> Result<()> {
        batch_body(base, changes)?;
        let mut next = self.snapshot.clone();
        for ch in changes {
            match ch {
                RowChange::Append { tab, row } => next
                    .tabs
                    .get_mut(tab)
                    .ok_or_else(|| anyhow::anyhow!("missing tab"))?
                    .rows
                    .push(row.clone()),
                RowChange::Replace {
                    tab,
                    row_index,
                    row,
                } => {
                    let t = next
                        .tabs
                        .get_mut(tab)
                        .ok_or_else(|| anyhow::anyhow!("missing tab"))?;
                    ensure!(
                        *row_index > 0 && *row_index < t.rows.len(),
                        "invalid row index"
                    );
                    t.rows[*row_index] = row.clone();
                }
            }
        }
        self.snapshot = next;
        self.writes += 1;
        if self.fail_after_commit {
            anyhow::bail!("simulated request outcome unknown")
        }
        Ok(())
    }
}
fn iso(ms: i64) -> Result<String> {
    Ok(DateTime::<Utc>::from_timestamp_millis(ms)
        .ok_or_else(|| anyhow::anyhow!("invalid clock"))?
        .to_rfc3339_opts(SecondsFormat::Millis, true))
}
fn record(c: &Command, now: &str) -> Record {
    Record {
        command_id: c.command_id.clone(),
        idempotency_key: c.idempotency_key.clone(),
        scope_key: c.target_scope.clone(),
        operation_type: c.operation_type,
        actor_user_id: c.actor_user_id.clone(),
        payload_sha256: c.payload_sha256.clone(),
        state: State::Queued,
        expires_at: c.expires_at.clone(),
        dispatched_at: None,
        updated_at: now.into(),
        status_code: 202,
        result_data: None,
        error_code: None,
        error_message: None,
    }
}
fn result(c: &Command, r: &Record, secret: &str, now: &str) -> Result<SignedResult> {
    let mut res = SignedResult {
        version: "v1".into(),
        command_id: c.command_id.clone(),
        idempotency_key: c.idempotency_key.clone(),
        namespace: c.namespace.clone(),
        actor_user_id: c.actor_user_id.clone(),
        operation_type: c.operation_type,
        state: r.state,
        status_code: r.status_code,
        result_data: r.result_data.clone(),
        error_code: r.error_code.clone(),
        error_message: r.error_message.clone(),
        updated_at: now.into(),
        signature: String::new(),
    };
    res.sign(secret)?;
    Ok(res)
}
fn rejected(
    c: &Command,
    secret: &str,
    now: &str,
    state: State,
    code: &str,
    status: u16,
    msg: &str,
) -> Result<SignedResult> {
    let mut r = record(c, now);
    r.state = state;
    r.status_code = status;
    r.error_code = Some(code.into());
    r.error_message = Some(msg.into());
    result(c, &r, secret, now)
}
fn classification(error: &anyhow::Error) -> (&'static str, u16) {
    let s = error.to_string();
    // Limited explicit classification only. Unknown failures fail closed.
    if s.contains("IDEMPOTENCY_CONFLICT") || s.contains("idempotency conflict") {
        ("IDEMPOTENCY_CONFLICT", 409)
    } else if s.contains("DUPLICATE_TIME_IN") {
        ("DUPLICATE_TIME_IN", 409)
    } else if s.contains("NO_ACTIVE_SESSION") {
        ("NO_ACTIVE_SESSION", 409)
    } else if s.contains("INVALID_ROUNDED_INTERVAL") {
        ("INVALID_ROUNDED_INTERVAL", 409)
    } else if s.contains("OVERLAPPING_SESSION") {
        ("OVERLAPPING_SESSION", 409)
    } else if s.contains("NO_OPEN_SHIFT") {
        ("NO_OPEN_SHIFT", 409)
    } else if s.contains("SHIFT_ALREADY_OPEN") {
        ("SHIFT_ALREADY_OPEN", 409)
    } else if s.contains("SELF_APPROVAL_FORBIDDEN") {
        ("SELF_APPROVAL_FORBIDDEN", 403)
    } else if s.contains("forbidden")
        || s.contains("permission")
        || s.contains("scope")
        || s.contains("actor")
        || s.contains("supervisor assignment")
    {
        ("FORBIDDEN", 403)
    } else if s.contains("reconciliation")
        || s.contains("schema")
        || s.contains("missing required tab")
    {
        ("STORAGE_UNAVAILABLE", 503)
    } else if s.contains("conflict") || s.contains("stale") || s.contains("duplicate") {
        ("CONFLICT", 409)
    } else {
        ("VALIDATION_ERROR", 400)
    }
}
/// Process one authenticated command against isolated synthetic storage.
/// Compare-and-sign and durable journal PREPARED/EXECUTING happen before apply.
/// Unknown write outcome quarantines every subsequent mutation, not just a
/// potentially overlapping scope. No automatic retry of ambiguous operations.
pub fn execute_offline(
    journal: &mut Journal,
    storage: &mut impl OfflineStorage,
    c: &Command,
    secret: &str,
    now_ms: i64,
) -> Result<SignedResult> {
    c.verify(secret, "staging-writer")?;
    let now = iso(now_ms)?;
    if epoch(&c.issued_at)? > now_ms {
        return rejected(
            c,
            secret,
            &now,
            State::Failed,
            "VALIDATION_ERROR",
            400,
            "Command timestamp is in the future",
        );
    }
    if let Some(old) = journal.get(&c.idempotency_key).cloned() {
        if old.payload_sha256 != c.payload_sha256
            || old.operation_type != c.operation_type
            || old.scope_key != c.target_scope
            || old.actor_user_id != c.actor_user_id
        {
            return rejected(
                c,
                secret,
                &now,
                State::Failed,
                "IDEMPOTENCY_CONFLICT",
                409,
                "Idempotency key conflicts with a previous operation",
            );
        }
        if matches!(
            old.state,
            State::Succeeded | State::Failed | State::Expired | State::Ambiguous
        ) {
            return result(c, &old, secret, &now);
        }
        if old.state == State::Executing {
            return rejected(
                c,
                secret,
                &now,
                State::Ambiguous,
                "STORAGE_UNAVAILABLE",
                503,
                "Previous write outcome unknown; reconciliation required",
            );
        }
        return rejected(
            c,
            secret,
            &now,
            State::Failed,
            "STORAGE_UNAVAILABLE",
            503,
            "Previous command was interrupted before completion; operator review required",
        );
    }
    if journal.has_unresolved() {
        return rejected(
            c,
            secret,
            &now,
            State::Failed,
            "STORAGE_UNAVAILABLE",
            503,
            "A previous write is quarantined; reconciliation required",
        );
    }
    let mut r = record(c, &now);
    journal.upsert(r.clone())?;
    if c.expired(now_ms)? {
        r.state = State::Expired;
        r.status_code = 409;
        r.error_code = Some("CONFLICT".into());
        r.error_message = Some("Accepted command expired before execution".into());
        journal.upsert(r.clone())?;
        return result(c, &r, secret, &now);
    }
    r.state = State::Claimed;
    journal.upsert(r.clone())?;
    let base = match storage.snapshot() {
        Ok(s) => s,
        Err(_) => {
            r.state = State::Failed;
            r.status_code = 503;
            r.error_code = Some("STORAGE_UNAVAILABLE".into());
            r.error_message = Some("Authoritative snapshot unavailable".into());
            journal.upsert(r.clone())?;
            return result(c, &r, secret, &now);
        }
    };
    let plan = match planner::plan(&base, c, secret, now_ms) {
        Ok(p) => p,
        Err(e) => {
            let (code, status) = classification(&e);
            r.state = State::Failed;
            r.status_code = status;
            r.error_code = Some(code.into());
            r.error_message = Some("Mutation rejected by offline validation".into());
            journal.upsert(r.clone())?;
            return result(c, &r, secret, &now);
        }
    };
    if !plan.changes.is_empty() {
        batch_body(&base, &plan.changes)?;
    }
    // Validate response signing BEFORE applying so unsupported data cannot
    // generate a committed write with an unsigned terminal result.
    let mut success = r.clone();
    success.state = State::Succeeded;
    success.status_code = plan.status;
    success.result_data = Some(plan.data);
    let signed = result(c, &success, secret, &now)?;
    r.state = State::Executing;
    r.dispatched_at = Some(now.clone());
    journal.upsert(r.clone())?;
    if !plan.changes.is_empty() && storage.apply(&base, &plan.changes).is_err() {
        r.state = State::Ambiguous;
        r.status_code = 503;
        r.error_code = Some("STORAGE_UNAVAILABLE".into());
        r.error_message = Some("Write outcome unknown; reconciliation required".into());
        journal.upsert(r.clone())?;
        return result(c, &r, secret, &now);
    }
    success.dispatched_at = r.dispatched_at;
    journal.upsert(success)?;
    Ok(signed)
}
/// Serialize a signed response as a JSON value without sending it.
pub fn response_json(result: &SignedResult) -> Result<Value> {
    Ok(serde_json::to_value(result)?)
}

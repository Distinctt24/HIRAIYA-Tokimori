//! Offline mutation planner: validated snapshot -> proposed row changes + result.
//! This module does not acquire leases, persist state, or call Sheets. A full
//! transactional executor and the remaining legacy operations are release gates.
use super::{
    authorization::{authorize_account, Account, Role},
    protocol::{epoch, Command, Operation},
    sheets::{RowChange, Snapshot},
    shift,
};
use anyhow::{ensure, Result};
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};
use std::collections::BTreeMap;
mod admin;
mod attendance;

#[derive(Debug)]
pub struct Plan {
    pub changes: Vec<RowChange>,
    pub status: u16,
    pub data: Value,
}
fn str_field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing required field {name}"))
}
fn cell(row: &[String], i: usize) -> &str {
    row.get(i).map(String::as_str).unwrap_or("")
}
fn formula(s: &str) -> bool {
    s.starts_with(['\t', '\r', '\n']) || s.trim_start().starts_with(['=', '+', '-', '@'])
}
pub fn escape(s: &str) -> String {
    if s.starts_with('\'') || formula(s) {
        format!("'{s}")
    } else {
        s.to_owned()
    }
}
pub fn unescape(s: &str) -> &str {
    if let Some(t) = s.strip_prefix('\'') {
        if t.starts_with('\'') || formula(t) {
            return t;
        }
    }
    s
}
fn account(row: &[String]) -> Result<Account> {
    Ok(Account {
        id: unescape(cell(row, 0)).into(),
        discord_id: unescape(cell(row, 1)).into(),
        role: match cell(row, 7) {
            "INTERN" => Role::Intern,
            "SUPERVISOR" => Role::Supervisor,
            "ADMIN" => Role::Admin,
            _ => anyhow::bail!("invalid account role"),
        },
        active: cell(row, 13) == "ACTIVE",
        can_edit_attendance: cell(row, 8) == "TRUE",
        onboarding_review: cell(row, 16)
            .split(',')
            .any(|s| s.trim() == "ONBOARDING_REVIEW"),
        supervisor_id: Some(unescape(cell(row, 9)).into()),
    })
}
fn actor(s: &Snapshot, c: &Command) -> Result<Account> {
    let mut rows = s
        .tab("Interns")?
        .rows
        .iter()
        .skip(1)
        .filter(|r| unescape(cell(r, 0)) == c.actor_user_id);
    let a = account(
        rows.next()
            .ok_or_else(|| anyhow::anyhow!("actor missing"))?,
    )?;
    ensure!(rows.next().is_none(), "duplicate actor identity");
    if let Some(id) = &c.actor_discord_user_id {
        ensure!(*id == a.discord_id, "actor Discord identity mismatch")
    }
    Ok(a)
}
fn stamp(c: &Command) -> Result<&str> {
    let t = c.payload["requestedAt"]
        .as_str()
        .filter(|x| !x.is_empty())
        .unwrap_or(&c.issued_at);
    epoch(t)?;
    Ok(t)
}
fn uuid(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4())
}
fn row_from(v: &Value, keys: &[&str]) -> Result<Vec<String>> {
    keys.iter()
        .map(|k| match &v[*k] {
            Value::Null => Ok(String::new()),
            Value::String(s) => Ok(escape(s)),
            Value::Number(n) => Ok(n.to_string()),
            Value::Bool(v) => Ok(if *v { "TRUE" } else { "FALSE" }.into()),
            Value::Array(a) => Ok(escape(
                &a.iter()
                    .map(|v| {
                        v.as_str()
                            .ok_or_else(|| anyhow::anyhow!("invalid array cell"))
                    })
                    .collect::<Result<Vec<_>>>()?
                    .join(","),
            )),
            _ => anyhow::bail!("unsupported cell type"),
        })
        .collect()
}
const EV: &[&str] = &[
    "eventId",
    "shiftId",
    "internId",
    "attributionDate",
    "eventType",
    "eventTimestamp",
    "resultingState",
    "source",
    "idempotencyKey",
    "notes",
    "createdAt",
    "officialTimestamp",
    "breakType",
    "policyVersion",
];
fn event(row: &[String]) -> Value {
    let mut m = serde_json::Map::new();
    for (i, k) in EV.iter().enumerate() {
        let s = unescape(cell(row, i));
        if i < 11 || !s.is_empty() {
            m.insert((*k).into(), json!(s));
        }
    }
    Value::Object(m)
}
fn holiday(s: &Snapshot, date: &str) -> Result<bool> {
    let d = NaiveDate::parse_from_str(date, "%Y-%m-%d")?;
    Ok(d.weekday().number_from_monday() > 5 || off_holiday(s, date)?)
}
fn off_holiday(s: &Snapshot, date: &str) -> Result<bool> {
    let mut found = false;
    for r in s
        .tab("Holidays")?
        .rows
        .iter()
        .skip(1)
        .filter(|r| cell(r, 0) == date)
    {
        ensure!(
            matches!(cell(r, 2), "OFF" | "WORKING"),
            "unknown holiday type"
        );
        found |= cell(r, 2) == "OFF";
    }
    Ok(found)
}
fn ordered_hash(fields: &[(&str, Value)]) -> Result<String> {
    use sha2::{Digest, Sha256};
    let text = format!(
        "{{{}}}",
        fields
            .iter()
            .map(|(k, v)| Ok(format!(
                "{}:{}",
                serde_json::to_string(k)?,
                serde_json::to_string(v)?
            )))
            .collect::<Result<Vec<_>>>()?
            .join(",")
    );
    Ok(hex::encode(Sha256::digest(text.as_bytes())))
}
fn lookup_account<'a>(s: &'a Snapshot, id: &str) -> Result<(usize, &'a Vec<String>)> {
    let mut rows = s
        .tab("Interns")?
        .rows
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| unescape(cell(r, 0)) == id);
    let hit = rows
        .next()
        .ok_or_else(|| anyhow::anyhow!("account not found"))?;
    ensure!(rows.next().is_none(), "duplicate account ID");
    Ok(hit)
}
fn rows_after(s: &Snapshot, changes: &[RowChange]) -> Result<Snapshot> {
    let mut next = s.clone();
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
    Ok(next)
}

fn shift_plan(s: &Snapshot, c: &Command, a: &Account) -> Result<Plan> {
    authorize_account(c.operation_type, a, None, None)?;
    ensure!(
        c.target_scope == format!("intern:{}", a.id),
        "invalid shift scope"
    );
    let kind = match c.operation_type {
        Operation::ShiftBreakOut => "BREAK_OUT",
        Operation::ShiftLunchBreakOut => "LUNCH_BREAK_OUT",
        Operation::ShiftBreak1Out => "BREAK_1_OUT",
        Operation::ShiftBreak2Out => "BREAK_2_OUT",
        Operation::ShiftBreakIn => "BREAK_IN",
        Operation::ShiftPause => "SESSION_PAUSE",
        Operation::ShiftResume => "SESSION_RESUME",
        _ => anyhow::bail!("not standalone shift event"),
    };
    let now = stamp(c)?;
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut replay = None;
    for row in s
        .tab("Shift Events")?
        .rows
        .iter()
        .skip(1)
        .filter(|r| r.iter().any(|x| !x.is_empty()))
    {
        let e = event(row);
        if e["idempotencyKey"] == c.idempotency_key {
            ensure!(
                replay.is_none() && e["internId"] == a.id && e["eventType"] == kind,
                "idempotency conflict"
            );
            replay = Some(e.clone());
        }
        if e["internId"] == a.id {
            groups
                .entry(str_field(&e, "shiftId")?.into())
                .or_default()
                .push(e);
        }
    }
    if let Some(e) = replay {
        let evs = &groups[str_field(&e, "shiftId")?];
        let snap = shift::reconstruct(evs, now, holiday(s, str_field(&e, "attributionDate")?)?)?
            .ok_or_else(|| anyhow::anyhow!("missing replay snapshot"))?;
        return Ok(Plan {
            changes: vec![],
            status: 200,
            data: json!({"event":e,"snapshot":snap,"idempotentReplay":true}),
        });
    }
    let mut active = None;
    for evs in groups.values() {
        let snap = shift::reconstruct(evs, now, false)?
            .ok_or_else(|| anyhow::anyhow!("shift history missing"))?;
        if snap["state"] != "CLOSED" && snap["state"] != "OFF_DUTY" {
            ensure!(active.is_none(), "multiple open shifts");
            active = Some((evs, snap));
        }
    }
    let (evs, snap) = active.ok_or_else(|| anyhow::anyhow!("NO_OPEN_SHIFT"))?;
    ensure!(
        epoch(now)? >= epoch(str_field(&snap, "lastEventTimestamp")?)?,
        "out of order shift event"
    );
    let next = shift::next_state(str_field(&snap, "state")?, kind)
        .ok_or_else(|| anyhow::anyhow!("INVALID_SHIFT_TRANSITION"))?;
    let break_type = match kind {
        "LUNCH_BREAK_OUT" => Some("LB"),
        "BREAK_1_OUT" => Some("B1"),
        "BREAK_2_OUT" => Some("B2"),
        "BREAK_OUT" => None,
        _ => None,
    };
    if snap["policyVersion"] == shift::V2 && next == "ON_BREAK" {
        let key = match break_type.unwrap_or("B1") {
            "LB" => "lbAvailable",
            "B1" => "b1Available",
            _ => "b2Available",
        };
        ensure!(snap["breakEligibility"][key] == true, "BREAK_NOT_ELIGIBLE");
        // Legacy generic BREAK_OUT semantics are ambiguous in v2; prevent
        // consuming an untracked bucket until upstream API parity is established.
        ensure!(
            kind != "BREAK_OUT",
            "legacy generic break unavailable on v2"
        );
    }
    let mut e = json!({"eventId":uuid("SEV"),"shiftId":snap["shiftId"],"internId":a.id,"attributionDate":snap["attributionDate"],"eventType":kind,"eventTimestamp":now,"resultingState":next,"source":"DISCORD","idempotencyKey":c.idempotency_key,"notes":c.payload["notes"].as_str().unwrap_or("").trim(),"createdAt":now,"policyVersion":snap["policyVersion"]});
    if let Some(b) = break_type {
        e["breakType"] = json!(b)
    }
    let mut all = evs.clone();
    all.push(e.clone());
    let updated = shift::reconstruct(&all, now, holiday(s, str_field(&e, "attributionDate")?)?)?
        .ok_or_else(|| anyhow::anyhow!("shift projection missing"))?;
    Ok(Plan {
        changes: vec![RowChange::Append {
            tab: "Shift Events".into(),
            row: row_from(&e, EV)?,
        }],
        status: 201,
        data: json!({"event":e,"snapshot":updated,"idempotentReplay":false}),
    })
}
const REG: &[&str] = &[
    "requestId",
    "discordUserId",
    "discordUsername",
    "guildNickname",
    "guildId",
    "matchedRoleIds",
    "status",
    "notificationState",
    "discordMessageId",
    "discordChannelId",
    "proposedFullName",
    "proposedTeam",
    "proposedSchool",
    "proposedCourse",
    "proposedStartDate",
    "proposedRequiredMinutes",
    "proposedSupervisorId",
    "reviewedBy",
    "reviewedAt",
    "reviewNotes",
    "createdAt",
    "updatedAt",
];
fn reg(row: &[String]) -> Result<Value> {
    let mut m = serde_json::Map::new();
    for (i, k) in REG.iter().enumerate() {
        let s = unescape(cell(row, i));
        let value = match i {
            5 => json!(s.split(',').filter(|s| !s.is_empty()).collect::<Vec<_>>()),
            15 => json!(s.parse::<u64>()?),
            8 | 9 | 17 | 18 | 19 if s.is_empty() => Value::Null,
            _ => json!(s),
        };
        m.insert((*k).into(), value);
    }
    Ok(Value::Object(m))
}
fn discord_id(s: &str) -> Result<&str> {
    ensure!(
        !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()),
        "invalid Discord ID"
    );
    Ok(s)
}
fn reg_rows(s: &Snapshot) -> Result<Vec<(usize, Value)>> {
    s.tab("Registration Requests")?
        .rows
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| r.iter().any(|x| !x.is_empty()))
        .map(|(i, r)| Ok((i, reg(r)?)))
        .collect()
}
fn registration(s: &Snapshot, c: &Command) -> Result<Plan> {
    let rows = reg_rows(s)?;
    let now = stamp(c)?;
    if c.operation_type == Operation::CreateRegistrationRequest {
        ensure!(
            c.actor_user_id == "SYSTEM-ONBOARDING",
            "system onboarding actor required"
        );
        let id = discord_id(str_field(&c.payload, "discordUserId")?)?;
        ensure!(
            c.actor_discord_user_id.as_deref() == Some(id)
                && c.target_scope == format!("registration:discord:{id}"),
            "system applicant identity mismatch"
        );
        ensure!(
            !s.tab("Interns")?
                .rows
                .iter()
                .skip(1)
                .any(|r| unescape(cell(r, 1)) == id),
            "already provisioned"
        );
        let pending: Vec<_> = rows
            .iter()
            .filter(|(_, r)| r["discordUserId"] == id && r["status"] == "PENDING")
            .collect();
        ensure!(pending.len() <= 1, "duplicate pending records");
        if let Some((_, r)) = pending.first() {
            return Ok(Plan {
                changes: vec![],
                status: 200,
                data: json!({"request":r,"created":false}),
            });
        }
        let roles = c.payload["matchedRoleIds"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("missing role IDs"))?;
        ensure!(!roles.is_empty(), "no eligible role");
        for role in roles {
            discord_id(role.as_str().unwrap_or(""))?;
        }
        let r = json!({"requestId":uuid("REG"),"discordUserId":id,"discordUsername":str_field(&c.payload,"discordUsername")?.trim().chars().take(64).collect::<String>(),"guildNickname":str_field(&c.payload,"guildNickname")?.trim().chars().take(64).collect::<String>(),"guildId":discord_id(str_field(&c.payload,"guildId")?)?,"matchedRoleIds":roles,"status":"PENDING","notificationState":"QUEUED","discordMessageId":null,"discordChannelId":null,"proposedFullName":"","proposedTeam":"","proposedSchool":"","proposedCourse":"","proposedStartDate":"","proposedRequiredMinutes":29160,"proposedSupervisorId":"","reviewedBy":null,"reviewedAt":null,"reviewNotes":null,"createdAt":now,"updatedAt":now});
        return Ok(Plan {
            changes: vec![RowChange::Append {
                tab: "Registration Requests".into(),
                row: row_from(&r, REG)?,
            }],
            status: 201,
            data: json!({"request":r,"created":true}),
        });
    }
    let id = str_field(&c.payload, "requestId")?;
    ensure!(
        c.target_scope == format!("registration:{id}"),
        "registration scope mismatch"
    );
    let matches: Vec<_> = rows.iter().filter(|(_, r)| r["requestId"] == id).collect();
    ensure!(matches.len() == 1, "missing or duplicate registration");
    let (index, existing) = matches[0];
    let mut r = existing.clone();
    let mut changes = vec![];
    if c.operation_type == Operation::MarkRegistrationNotified {
        ensure!(
            c.actor_user_id == "SYSTEM-ONBOARDING" && c.actor_discord_user_id.is_none(),
            "system notification actor required"
        );
        if r["notificationState"] == "SENT" && r["discordMessageId"].is_string() {
            return Ok(Plan {
                changes,
                status: 200,
                data: json!({"request":r}),
            });
        }
        r["notificationState"] = json!("SENT");
        r["discordMessageId"] = json!(discord_id(str_field(&c.payload, "discordMessageId")?)?);
        r["discordChannelId"] = json!(discord_id(str_field(&c.payload, "discordChannelId")?)?);
        r["updatedAt"] = json!(now);
        changes.push(RowChange::Replace {
            tab: "Registration Requests".into(),
            row_index: *index,
            row: row_from(&r, REG)?,
        });
        return Ok(Plan {
            changes,
            status: 200,
            data: json!({"request":r}),
        });
    }
    let a = actor(s, c)?;
    authorize_account(
        c.operation_type,
        &a,
        None,
        Some(str_field(existing, "discordUserId")?),
    )?;
    let decision = str_field(&c.payload, "decision")?;
    ensure!(
        matches!(decision, "APPROVED" | "DENIED"),
        "invalid registration decision"
    );
    if r["status"] != "PENDING" {
        ensure!(
            r["status"] == decision && r["reviewedBy"] == a.id,
            "registration decision conflict"
        );
        return Ok(Plan {
            changes,
            status: 200,
            data: json!({"request":r,"idempotentReplay":true}),
        });
    }
    let note = c.payload["reviewNotes"].as_str().unwrap_or("").trim();
    r["status"] = json!(decision);
    r["reviewedBy"] = json!(a.id);
    r["reviewedAt"] = json!(now);
    r["reviewNotes"] = if note.is_empty() {
        Value::Null
    } else {
        json!(note)
    };
    r["updatedAt"] = json!(now);
    let audit = vec![
        uuid("ADM-EVT"),
        uuid("REG-OP"),
        "APPLIED".into(),
        escape(&a.id),
        "REGISTRATION_REQUEST".into(),
        escape(id),
        if decision == "APPROVED" {
            "REGISTRATION_APPROVE".into()
        } else {
            "REGISTRATION_DENY".into()
        },
        json!({"status":existing["status"]}).to_string(),
        json!({"status":decision,"reviewedBy":a.id}).to_string(),
        escape(if note.is_empty() { decision } else { note }),
        escape(&c.idempotency_key),
        String::new(),
        now.into(),
    ];
    changes.push(RowChange::Append {
        tab: "Admin Audit Logs".into(),
        row: audit,
    });
    changes.push(RowChange::Replace {
        tab: "Registration Requests".into(),
        row_index: *index,
        row: row_from(&r, REG)?,
    });
    Ok(Plan {
        changes,
        status: 200,
        data: json!({"request":r,"idempotentReplay":false}),
    })
}
/// Twenty operation planners; no production or live execution permitted.
pub fn plan(snapshot: &Snapshot, cmd: &Command, secret: &str, now_ms: i64) -> Result<Plan> {
    cmd.verify(secret, "staging-writer")?;
    ensure!(!cmd.expired(now_ms)?, "expired accepted command");
    snapshot.validate()?;
    match cmd.operation_type {
        Operation::ShiftBreakOut
        | Operation::ShiftLunchBreakOut
        | Operation::ShiftBreak1Out
        | Operation::ShiftBreak2Out
        | Operation::ShiftBreakIn
        | Operation::ShiftPause
        | Operation::ShiftResume => shift_plan(snapshot, cmd, &actor(snapshot, cmd)?),
        Operation::CreateRegistrationRequest
        | Operation::MarkRegistrationNotified
        | Operation::ReviewRegistrationRequest => registration(snapshot, cmd),
        Operation::SubmitCorrection => correction(snapshot, cmd, &actor(snapshot, cmd)?),
        Operation::TimeIn | Operation::TimeOut => {
            attendance::clock(snapshot, cmd, &actor(snapshot, cmd)?)
        }
        Operation::SupervisorAddSession | Operation::SupervisorEditSession => {
            attendance::supervisor(snapshot, cmd, &actor(snapshot, cmd)?)
        }
        Operation::ReviewCorrection => attendance::review(snapshot, cmd, &actor(snapshot, cmd)?),
        Operation::AdminCreateUser
        | Operation::AdminUpdateUser
        | Operation::AdminUpdateHolidays
        | Operation::ActivateApprovedIntern => {
            admin::plan_admin(snapshot, cmd, &actor(snapshot, cmd)?)
        }
    }
}

const COR: &[&str] = &[
    "requestId",
    "internId",
    "targetSessionId",
    "attendanceDate",
    "requestType",
    "proposedStartTimestamp",
    "proposedEndTimestamp",
    "reason",
    "status",
    "reviewedBy",
    "reviewNotes",
    "idempotencyKey",
    "payloadHash",
    "reviewIdempotencyKey",
    "reviewPayloadHash",
    "createdAt",
    "reviewedAt",
];
fn correction_row(row: &[String]) -> Value {
    let mut m = serde_json::Map::new();
    for (i, k) in COR.iter().enumerate() {
        let s = unescape(cell(row, i));
        let val = if matches!(i, 2 | 5 | 6 | 9 | 10 | 12 | 13 | 14 | 16) && s.is_empty() {
            Value::Null
        } else {
            json!(s)
        };
        m.insert((*k).into(), val);
    }
    Value::Object(m)
}
fn correction(s: &Snapshot, c: &Command, a: &Account) -> Result<Plan> {
    use sha2::{Digest, Sha256};
    authorize_account(c.operation_type, a, None, None)?;
    ensure!(
        c.target_scope == format!("intern:{}", a.id),
        "invalid correction scope"
    );
    let optional = |name: &str| -> Result<Option<&str>> {
        match &c.payload[name] {
            Value::Null => Ok(None),
            Value::String(v) => Ok(Some(v)),
            _ => anyhow::bail!("invalid correction field"),
        }
    };
    let target = optional("targetSessionId")?
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let start = optional("proposedStartTimestamp")?;
    let end = optional("proposedEndTimestamp")?;
    let date = str_field(&c.payload, "attendanceDate")?;
    let kind = str_field(&c.payload, "requestType")?;
    let reason = str_field(&c.payload, "reason")?.trim();
    // The older persistent correction hash is insertion-ordered JSON.stringify,
    // not the sorted-key signed-command hash. Preserve exact upstream field order.
    let fields = [
        ("op", json!("CREATE_CORRECTION")),
        ("internId", json!(a.id)),
        ("targetSessionId", json!(target)),
        ("attendanceDate", json!(date)),
        ("requestType", json!(kind)),
        ("proposedStartTimestamp", json!(start)),
        ("proposedEndTimestamp", json!(end)),
        ("reason", json!(reason)),
    ];
    let serialized = format!(
        "{{{}}}",
        fields
            .iter()
            .map(|(k, v)| Ok(format!(
                "{}:{}",
                serde_json::to_string(k)?,
                serde_json::to_string(v)?
            )))
            .collect::<Result<Vec<_>>>()?
            .join(",")
    );
    let hash = hex::encode(Sha256::digest(serialized.as_bytes()));
    let existing: Vec<_> = s
        .tab("Correction Requests")?
        .rows
        .iter()
        .skip(1)
        .filter(|r| unescape(cell(r, 11)) == c.idempotency_key)
        .collect();
    ensure!(
        existing.len() <= 1,
        "duplicate correction idempotency records"
    );
    if let Some(row) = existing.first() {
        let r = correction_row(row);
        ensure!(
            r["internId"] == a.id && r["payloadHash"] == hash,
            "correction idempotency conflict"
        );
        return Ok(Plan {
            changes: vec![],
            status: 201,
            data: json!({"request":r,"idempotentReplay":true}),
        });
    }
    ensure!(
        (10..=500).contains(&reason.encode_utf16().count()),
        "invalid correction reason length"
    );
    ensure!(
        date.len() == 10 && NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok(),
        "invalid attendance date"
    );
    ensure!(
        matches!(
            kind,
            "ADD_MISSING_SESSION" | "EDIT_TIME" | "RESOLVE_MISSING_OUT" | "REMARK_UPDATE"
        ),
        "invalid correction request type"
    );
    let start_ms = start.map(epoch).transpose()?;
    let end_ms = end.map(epoch).transpose()?;
    if kind == "ADD_MISSING_SESSION" {
        ensure!(
            target.is_none() && start_ms.zip(end_ms).is_some_and(|(a, b)| b > a),
            "invalid missing session interval"
        );
    } else {
        let target = target.ok_or_else(|| anyhow::anyhow!("target session required"))?;
        let rows: Vec<_> = s
            .tab("Attendance Sessions")?
            .rows
            .iter()
            .skip(1)
            .filter(|r| unescape(cell(r, 0)) == target && unescape(cell(r, 1)) == a.id)
            .collect();
        ensure!(rows.len() == 1, "forbidden or duplicate target session");
        let row = rows[0];
        ensure!(
            cell(row, 2) == date && cell(row, 7) != "VOIDED",
            "invalid target session date/status"
        );
        let actual_start = epoch(cell(row, 3))?;
        let actual_end = if cell(row, 4).is_empty() {
            None
        } else {
            Some(epoch(cell(row, 4))?)
        };
        match kind {
            "REMARK_UPDATE" => ensure!(
                start.is_none() && end.is_none(),
                "remarks must not change timestamps"
            ),
            "RESOLVE_MISSING_OUT" => ensure!(
                actual_end.is_none()
                    && matches!(cell(row, 7), "ACTIVE" | "FLAGGED_MISSING_OUT")
                    && start.is_none()
                    && end_ms.is_some_and(|e| e > actual_start),
                "invalid missing-out resolution"
            ),
            "EDIT_TIME" => {
                ensure!(
                    start_ms.is_some_and(|x| x != actual_start)
                        || end_ms.is_some_and(|x| Some(x) != actual_end),
                    "no timestamp change"
                );
                let effective_start = start_ms.unwrap_or(actual_start);
                let effective_end = end_ms.or(actual_end);
                ensure!(
                    effective_end.is_none_or(|e| e > effective_start),
                    "invalid effective interval"
                );
            }
            _ => unreachable!(),
        }
    }
    let r = json!({"requestId":uuid("COR"),"internId":a.id,"targetSessionId":target,"attendanceDate":date,"requestType":kind,"proposedStartTimestamp":start,"proposedEndTimestamp":end,"reason":reason,"status":"PENDING","reviewedBy":null,"reviewNotes":null,"idempotencyKey":c.idempotency_key,"payloadHash":hash,"reviewIdempotencyKey":null,"reviewPayloadHash":null,"createdAt":stamp(c)?,"reviewedAt":null});
    Ok(Plan {
        changes: vec![RowChange::Append {
            tab: "Correction Requests".into(),
            row: row_from(&r, COR)?,
        }],
        status: 201,
        data: json!({"request":r,"idempotentReplay":false}),
    })
}

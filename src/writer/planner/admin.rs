//! Offline privileged mutation proposals with original revision token and audit
//! field ordering. No automatic reconciliation of partially applied TS WAL.
use super::*;
use chrono::{DateTime, SecondsFormat, Utc};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
const USER: &[&str] = &[
    "internId",
    "discordUserId",
    "fullName",
    "email",
    "school",
    "course",
    "team",
    "role",
    "canEditAttendance",
    "supervisorId",
    "supervisorName",
    "requiredMinutes",
    "startDate",
    "status",
    "createdAt",
    "updatedAt",
    "permissions",
];
const HOL: &[&str] = &[
    "holidayDate",
    "name",
    "type",
    "notes",
    "updatedBy",
    "updatedAt",
];
fn profile(row: &[String]) -> Result<Value> {
    let mut map = serde_json::Map::new();
    for (i, k) in USER.iter().enumerate() {
        let s = unescape(cell(row, i));
        let v = match i {
            8 => json!(s.eq_ignore_ascii_case("TRUE")),
            11 => json!(s.parse::<i64>()?),
            16 => json!(s.split(',').filter(|x| !x.is_empty()).collect::<Vec<_>>()),
            _ => json!(s),
        };
        map.insert((*k).into(), v);
    }
    Ok(Value::Object(map))
}
fn perms(v: &Value) -> Result<Vec<String>> {
    let mut list = if v.is_null() {
        vec![]
    } else {
        v.as_array()
            .ok_or_else(|| anyhow::anyhow!("invalid permissions"))?
            .iter()
            .map(|v| {
                ensure!(v == "ONBOARDING_REVIEW", "invalid permission");
                Ok("ONBOARDING_REVIEW".to_owned())
            })
            .collect::<Result<Vec<_>>>()?
    };
    ensure!(list.len() <= 4, "too many permissions");
    list.sort();
    list.dedup();
    Ok(list)
}
fn revision(v: &Value) -> Result<String> {
    let fields = [
        "internId",
        "discordUserId",
        "fullName",
        "email",
        "school",
        "course",
        "team",
        "role",
        "canEditAttendance",
        "permissions",
        "supervisorId",
        "supervisorName",
        "requiredMinutes",
        "startDate",
        "status",
        "updatedAt",
    ];
    let mut normalized = v.clone();
    normalized["permissions"] = json!(perms(&v["permissions"])?);
    Ok(ordered_hash(
        &fields
            .iter()
            .map(|k| (*k, normalized[*k].clone()))
            .collect::<Vec<_>>(),
    )?[..24]
        .into())
}
fn snapshot(v: &Value) -> Result<Value> {
    if v.is_null() {
        return Ok(Value::Null);
    }
    let mut out = json!({});
    for k in [
        "internId",
        "fullName",
        "school",
        "course",
        "team",
        "role",
        "canEditAttendance",
        "supervisorName",
        "requiredMinutes",
        "startDate",
        "status",
    ] {
        out[k] = v[k].clone();
    }
    let id = str_field(v, "discordUserId")?;
    let suffix: String = id
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    out["discordUserIdMasked"] = json!(if id.chars().count() <= 4 {
        "***".into()
    } else {
        format!("***{suffix}")
    });
    out["permissions"] = json!(perms(&v["permissions"])?);
    out["supervisorId"] = if v["supervisorId"] == "" {
        Value::Null
    } else {
        v["supervisorId"].clone()
    };
    Ok(out)
}
fn valid_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn bounded<'a>(v: &'a Value, key: &str, min: usize, max: usize) -> Result<&'a str> {
    let s = v[key]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("missing {key}"))?
        .trim();
    ensure!(
        (min..=max).contains(&s.encode_utf16().count()),
        "invalid {key} length"
    );
    Ok(s)
}
fn eligible(v: &Value) -> bool {
    v["status"] == "ACTIVE"
        && (v["role"] == "SUPERVISOR" || (v["role"] == "ADMIN" && v["canEditAttendance"] == true))
}
fn audit_rows(
    c: &Command,
    a: &Account,
    entity: (&str, &str),
    action: &str,
    snapshots: (&Value, &Value),
    metadata: (&str, &str, &str),
) -> Result<Vec<RowChange>> {
    let (hash, reason, now) = metadata;
    let op = uuid("ADM-OP");
    let before = serde_json::to_string(snapshots.0)?;
    let after = serde_json::to_string(snapshots.1)?;
    Ok(["PREPARED", "APPLIED"]
        .iter()
        .map(|state| RowChange::Append {
            tab: "Admin Audit Logs".into(),
            row: vec![
                uuid("ADM-EVT"),
                op.clone(),
                (*state).into(),
                escape(&a.id),
                entity.0.into(),
                escape(entity.1),
                action.into(),
                escape(&before),
                escape(&after),
                escape(reason),
                escape(&c.idempotency_key),
                hash.into(),
                now.into(),
            ],
        })
        .collect())
}
fn audit_replay(
    s: &Snapshot,
    c: &Command,
    a: &Account,
    entity: (&str, &str),
    hash: &str,
) -> Result<bool> {
    let prior: Vec<_> = s
        .tab("Admin Audit Logs")?
        .rows
        .iter()
        .skip(1)
        .filter(|r| unescape(cell(r, 10)) == c.idempotency_key)
        .collect();
    if prior.is_empty() {
        return Ok(false);
    }
    ensure!(
        prior.iter().all(|r| unescape(cell(r, 11)) == hash
            && unescape(cell(r, 3)) == a.id
            && cell(r, 4) == entity.0
            && unescape(cell(r, 5)) == entity.1),
        "IDEMPOTENCY_CONFLICT"
    );
    ensure!(
        prior
            .iter()
            .any(|r| matches!(cell(r, 2), "APPLIED" | "RECONCILED")),
        "incomplete admin WAL; reconciliation required"
    );
    Ok(true)
}
fn user(s: &Snapshot, c: &Command, a: &Account, payload: &Value, create: bool) -> Result<Plan> {
    let id = str_field(payload, "internId")?;
    ensure!(valid_id(id), "invalid intern ID");
    let discord = discord_id(bounded(payload, "discordUserId", 1, 64)?)?;
    let full = bounded(payload, "fullName", 2, 120)?;
    let school = bounded(payload, "school", 2, 160)?;
    let course = bounded(payload, "course", 2, 160)?;
    let team = bounded(payload, "team", 1, 80)?;
    let email = payload["email"].as_str().unwrap_or("").trim();
    ensure!(
        email.len() <= 160
            && (email.is_empty()
                || email
                    .split_once('@')
                    .is_some_and(|(l, r)| !l.is_empty() && r.contains('.'))),
        "invalid email"
    );
    let role = str_field(payload, "role")?;
    ensure!(
        matches!(role, "INTERN" | "SUPERVISOR" | "ADMIN"),
        "invalid role"
    );
    let edit = payload["canEditAttendance"]
        .as_bool()
        .ok_or_else(|| anyhow::anyhow!("invalid edit flag"))?;
    let permissions = perms(&payload["permissions"])?;
    let supervisor = payload["supervisorId"].as_str().unwrap_or("").trim();
    let required = payload["requiredMinutes"]
        .as_i64()
        .filter(|x| (60..=100000).contains(x))
        .ok_or_else(|| anyhow::anyhow!("invalid hours"))?;
    let start = str_field(payload, "startDate")?;
    ensure!(
        start.len() == 10 && NaiveDate::parse_from_str(start, "%Y-%m-%d").is_ok(),
        "invalid start date"
    );
    let status = str_field(payload, "status")?;
    ensure!(
        matches!(status, "ACTIVE" | "INACTIVE"),
        "invalid account status"
    );
    let mode = if create { "create_only" } else { "update_only" };
    let hash = ordered_hash(&[
        ("mode", json!(mode)),
        ("internId", json!(id)),
        ("discordUserId", json!(discord)),
        ("fullName", json!(full)),
        ("email", json!(email)),
        ("school", json!(school)),
        ("course", json!(course)),
        ("team", json!(team)),
        ("role", json!(role)),
        ("canEditAttendance", json!(edit)),
        ("permissions", json!(permissions)),
        ("supervisorId", json!(supervisor)),
        ("requiredMinutes", json!(required)),
        ("startDate", json!(start)),
        ("status", json!(status)),
    ])?;
    let users = s
        .tab("Interns")?
        .rows
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| r.iter().any(|s| !s.is_empty()))
        .map(|(i, r)| Ok((i, profile(r)?)))
        .collect::<Result<Vec<_>>>()?;
    let hits: Vec<_> = users.iter().filter(|(_, u)| u["internId"] == id).collect();
    ensure!(hits.len() <= 1, "duplicate account ID");
    let existing = hits.first().copied();
    if audit_replay(s, c, a, ("USER", id), &hash)? {
        let (_, v) =
            existing.ok_or_else(|| anyhow::anyhow!("completed audit but account missing"))?;
        return Ok(Plan {
            changes: vec![],
            status: 200,
            data: json!({"user":v,"userRevision":revision(v)?,"idempotentReplay":true}),
        });
    }
    ensure!(create == existing.is_none(), "create/update conflict");
    if let Some((_, v)) = existing {
        let expected_rev = payload["expectedRevision"]
            .as_str()
            .filter(|s| !s.is_empty());
        let expected_time = payload["expectedUpdatedAt"]
            .as_str()
            .filter(|s| !s.is_empty());
        let revision = revision(v)?;
        ensure!(
            expected_rev.is_some() || expected_time.is_some(),
            "missing concurrency precondition"
        );
        ensure!(
            expected_rev.is_none_or(|r| r == revision)
                && expected_time.is_none_or(|u| v["updatedAt"] == u),
            "stale account revision"
        );
    }
    ensure!(
        !users
            .iter()
            .any(|(_, u)| u["discordUserId"] == discord && u["internId"] != id),
        "duplicate Discord ID"
    );
    if id == a.id {
        ensure!(
            role == "ADMIN" && status == "ACTIVE",
            "self-deactivation/demotion prohibited"
        );
    }
    if existing.is_some_and(|(_, v)| v["role"] == "ADMIN" && v["status"] == "ACTIVE")
        && (role != "ADMIN" || status != "ACTIVE")
    {
        ensure!(
            users.iter().any(|(_, v)| v["internId"] != id
                && v["role"] == "ADMIN"
                && v["status"] == "ACTIVE"),
            "last active admin"
        );
    }
    let supervisor_name = if supervisor.is_empty() {
        ""
    } else {
        ensure!(
            valid_id(supervisor) && supervisor != id,
            "invalid supervisor"
        );
        let matches: Vec<_> = users
            .iter()
            .filter(|(_, v)| v["internId"] == supervisor && eligible(v))
            .collect();
        ensure!(matches.len() == 1, "supervisor not eligible");
        str_field(&matches[0].1, "fullName")?
    };
    let next_eligible = status == "ACTIVE" && (role == "SUPERVISOR" || (role == "ADMIN" && edit));
    if !next_eligible {
        ensure!(
            !users
                .iter()
                .any(|(_, u)| u["role"] == "INTERN" && u["supervisorId"] == id),
            "would orphan assigned interns"
        )
    }
    let now = stamp(c)?;
    let before = existing.map(|(_, v)| v.clone()).unwrap_or(Value::Null);
    let mut updated = now.to_owned();
    if before["updatedAt"] == now {
        updated = DateTime::<Utc>::from_timestamp_millis(epoch(now)? + 1)
            .ok_or_else(|| anyhow::anyhow!("timestamp overflow"))?
            .to_rfc3339_opts(SecondsFormat::Millis, true)
    }
    let v = json!({"internId":id,"discordUserId":discord,"fullName":full,"email":email,"school":school,"course":course,"team":team,"role":role,"canEditAttendance":edit,"permissions":permissions,"supervisorId":supervisor,"supervisorName":supervisor_name,"requiredMinutes":required,"startDate":start,"status":status,"createdAt":before["createdAt"].as_str().unwrap_or(now),"updatedAt":updated});
    let action = if before.is_null() {
        "USER_CREATE"
    } else if before["role"] != v["role"] {
        "ROLE_CHANGE"
    } else if before["canEditAttendance"] != v["canEditAttendance"]
        || perms(&before["permissions"])? != permissions
    {
        "PERMISSION_CHANGE"
    } else if before["status"] != v["status"] {
        "STATUS_CHANGE"
    } else if before["supervisorId"] != v["supervisorId"] {
        "SUPERVISOR_REASSIGN"
    } else if before["requiredMinutes"] != v["requiredMinutes"] {
        "REQUIRED_MINUTES_CHANGE"
    } else if before["discordUserId"] != v["discordUserId"] {
        "IDENTITY_REMAP"
    } else {
        "USER_UPDATE"
    };
    let reason = payload["reason"]
        .as_str()
        .unwrap_or(if create {
            "Administrative account creation"
        } else {
            "Administrative account update"
        })
        .trim();
    ensure!(reason.len() <= 500, "invalid reason");
    let audits = audit_rows(
        c,
        a,
        ("USER", id),
        action,
        (&snapshot(&before)?, &snapshot(&v)?),
        (&hash, reason, now),
    )?;
    let mut changes = vec![audits[0].clone()];
    let row = row_from(&v, USER)?;
    changes.push(if let Some((row_index, _)) = existing {
        RowChange::Replace {
            tab: "Interns".into(),
            row_index: *row_index,
            row,
        }
    } else {
        RowChange::Append {
            tab: "Interns".into(),
            row,
        }
    });
    if !create && role == "INTERN" && before["requiredMinutes"] != v["requiredMinutes"] {
        let next = rows_after(s, &changes)?;
        changes.extend(attendance::recalculate(&next, id, now)?.0)
    }
    changes.push(audits[1].clone());
    Ok(Plan {
        changes,
        status: if create { 201 } else { 200 },
        data: json!({"user":v,"userRevision":revision(&v)?,"idempotentReplay":false}),
    })
}
fn calendar(s: &Snapshot) -> Result<Vec<(usize, Value)>> {
    let mut seen = BTreeSet::new();
    let mut entries = s
        .tab("Holidays")?
        .rows
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| r.iter().any(|s| !s.is_empty()))
        .map(|(i, r)| {
            let v = Value::Object(
                HOL.iter()
                    .enumerate()
                    .map(|(i, k)| ((*k).into(), json!(unescape(cell(r, i)))))
                    .collect(),
            );
            ensure!(
                seen.insert(str_field(&v, "holidayDate")?.to_owned()),
                "duplicate calendar date"
            );
            Ok((i, v))
        })
        .collect::<Result<Vec<_>>>()?;
    entries.sort_by(|a, b| {
        a.1["holidayDate"]
            .as_str()
            .cmp(&b.1["holidayDate"].as_str())
    });
    Ok(entries)
}
fn calendar_json(values: &[Value], keys: &[&str]) -> Result<String> {
    let out = values
        .iter()
        .map(|v| {
            let parts = keys
                .iter()
                .map(|k| {
                    Ok(format!(
                        "{}:{}",
                        serde_json::to_string(k)?,
                        serde_json::to_string(&v[*k])?
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(format!("{{{}}}", parts.join(",")))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(format!("[{}]", out.join(",")))
}
fn calendar_revision(values: &[Value]) -> Result<String> {
    Ok(hex::encode(Sha256::digest(calendar_json(values, HOL)?.as_bytes()))[..24].into())
}
fn holidays(s: &Snapshot, c: &Command, a: &Account) -> Result<Plan> {
    let existing = calendar(s)?;
    let prior: Vec<_> = existing.iter().map(|(_, v)| v.clone()).collect();
    let version = calendar_revision(&prior)?;
    let values = c.payload["holidays"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing holiday array"))?;
    ensure!(values.len() <= 100, "too many holidays");
    let mut seen = BTreeSet::new();
    let mut next = vec![];
    let now = stamp(c)?;
    for h in values {
        let date = str_field(h, "holidayDate")?;
        ensure!(
            date.len() == 10
                && NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
                && seen.insert(date),
            "invalid/duplicate holiday date"
        );
        let name = bounded(h, "name", 1, 120)?;
        let kind = str_field(h, "type")?;
        ensure!(matches!(kind, "OFF" | "WORKING"), "invalid holiday type");
        let notes = h["notes"].as_str().unwrap_or("").trim();
        ensure!(notes.len() <= 300, "invalid notes");
        let prev = prior.iter().find(|v| v["holidayDate"] == date);
        let unchanged =
            prev.is_some_and(|v| v["name"] == name && v["type"] == kind && v["notes"] == notes);
        let mut v = json!({"holidayDate":date,"name":name,"type":kind,"notes":notes,"updatedBy":a.id,"updatedAt":now});
        if unchanged {
            let p = prev.unwrap();
            v["updatedBy"] = p["updatedBy"].clone();
            v["updatedAt"] = p["updatedAt"].clone();
        }
        next.push(v);
    }
    next.sort_by(|a, b| a["holidayDate"].as_str().cmp(&b["holidayDate"].as_str()));
    let hash = hex::encode(Sha256::digest(
        format!("{{\"holidays\":{}}}", calendar_json(&next, &HOL[..4])?).as_bytes(),
    ));
    if audit_replay(s, c, a, ("HOLIDAY_CALENDAR", "GLOBAL_CALENDAR"), &hash)? {
        return Ok(Plan {
            changes: vec![],
            status: 200,
            data: json!({"holidays":prior,"calendarVersion":version,"idempotentReplay":true}),
        });
    }
    ensure!(
        c.payload["expectedCalendarVersion"] == version,
        "stale or missing calendar precondition"
    );
    let new_version = calendar_revision(&next)?;
    let summary = |v: &[Value], ver: &str| json!({"count":v.len(),"calendarVersion":ver,"dates":v.iter().map(|h|format!("{}:{}",h["holidayDate"].as_str().unwrap_or(""),h["type"].as_str().unwrap_or(""))).collect::<Vec<_>>()});
    let reason = c.payload["reason"]
        .as_str()
        .unwrap_or("Administrative holiday calendar update")
        .trim();
    ensure!(reason.len() <= 500, "invalid reason");
    let audits = audit_rows(
        c,
        a,
        ("HOLIDAY_CALENDAR", "GLOBAL_CALENDAR"),
        "HOLIDAY_CALENDAR_REPLACE",
        (&summary(&prior, &version), &summary(&next, &new_version)),
        (&hash, reason, now),
    )?;
    let mut changes = vec![audits[0].clone()];
    for (i, v) in &existing {
        let date = v["holidayDate"].as_str().unwrap_or("");
        let replacement = next.iter().find(|h| h["holidayDate"] == date);
        changes.push(RowChange::Replace {
            tab: "Holidays".into(),
            row_index: *i,
            row: if let Some(r) = replacement {
                row_from(r, HOL)?
            } else {
                vec![String::new(); HOL.len()]
            },
        });
    }
    for v in &next {
        if !prior.iter().any(|h| h["holidayDate"] == v["holidayDate"]) {
            changes.push(RowChange::Append {
                tab: "Holidays".into(),
                row: row_from(v, HOL)?,
            })
        }
    }
    changes.push(audits[1].clone());
    Ok(Plan {
        changes,
        status: 200,
        data: json!({"holidays":next,"calendarVersion":new_version,"idempotentReplay":false}),
    })
}
fn activate(s: &Snapshot, c: &Command, a: &Account) -> Result<Plan> {
    let id = str_field(&c.payload, "requestId")?;
    ensure!(
        c.target_scope == format!("registration:{id}"),
        "invalid activation scope"
    );
    let rows = reg_rows(s)?;
    let hits: Vec<_> = rows.iter().filter(|(_, r)| r["requestId"] == id).collect();
    ensure!(hits.len() == 1, "missing/duplicate registration");
    let (i, r) = hits[0];
    ensure!(r["status"] == "APPROVED", "registration not approved");
    ensure!(
        a.discord_id != str_field(r, "discordUserId")?,
        "SELF_APPROVAL_FORBIDDEN"
    );
    let mut p = c.payload.clone();
    p["discordUserId"] = r["discordUserId"].clone();
    p["role"] = json!("INTERN");
    p["canEditAttendance"] = json!(false);
    p["permissions"] = json!([]);
    p["status"] = json!("ACTIVE");
    ensure!(
        !str_field(&p, "supervisorId")?.trim().is_empty(),
        "supervisor required"
    );
    let mut created = user(s, c, a, &p, true)?;
    let v = created.data["user"].clone();
    let mut r = r.clone();
    for (from, to) in [
        ("fullName", "proposedFullName"),
        ("team", "proposedTeam"),
        ("school", "proposedSchool"),
        ("course", "proposedCourse"),
        ("startDate", "proposedStartDate"),
        ("requiredMinutes", "proposedRequiredMinutes"),
        ("supervisorId", "proposedSupervisorId"),
    ] {
        r[to] = v[from].clone();
    }
    r["updatedAt"] = json!(stamp(c)?);
    created.changes.push(RowChange::Replace {
        tab: "Registration Requests".into(),
        row_index: *i,
        row: row_from(&r, REG)?,
    });
    created.status = 201;
    created.data = json!({"user":v,"request":r});
    Ok(created)
}
pub(super) fn plan_admin(s: &Snapshot, c: &Command, a: &Account) -> Result<Plan> {
    authorize_account(c.operation_type, a, None, None)?;
    match c.operation_type {
        Operation::AdminCreateUser | Operation::AdminUpdateUser => {
            ensure!(
                c.target_scope == "tab:interns",
                "invalid user mutation scope"
            );
            user(
                s,
                c,
                a,
                &c.payload,
                c.operation_type == Operation::AdminCreateUser,
            )
        }
        Operation::AdminUpdateHolidays => {
            ensure!(
                c.target_scope == "global:holidays",
                "invalid calendar scope"
            );
            holidays(s, c, a)
        }
        Operation::ActivateApprovedIntern => activate(s, c, a),
        _ => anyhow::bail!("invalid administrative operation"),
    }
}

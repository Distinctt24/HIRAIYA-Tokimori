//! Legacy session and flexible shift mutation proposals. Never persist directly.
use super::*;
use chrono::{DateTime, FixedOffset};
use std::collections::BTreeSet;
const SESSION: &[&str] = &[
    "sessionId",
    "internId",
    "attendanceDate",
    "startTimestamp",
    "endTimestamp",
    "durationMinutes",
    "source",
    "status",
    "remarks",
    "idempotencyKey",
    "payloadHash",
    "timeOutIdempotencyKey",
    "timeOutPayloadHash",
    "originalStartTimestamp",
    "originalEndTimestamp",
    "createdAt",
    "updatedAt",
];
const DAILY: &[&str] = &[
    "summaryId",
    "internId",
    "attendanceDate",
    "monthKey",
    "completedSessionCount",
    "pendingSessionCount",
    "flaggedSessionCount",
    "rejectedSessionCount",
    "totalRenderedMinutes",
    "pendingRenderedMinutes",
    "breakDeductionMinutes",
    "creditedMinutes",
    "excessMinutes",
    "isWeekend",
    "isHoliday",
    "dailyRemarks",
    "recalculatedAt",
];
const PROGRESS: &[&str] = &[
    "internId",
    "requiredMinutes",
    "totalCreditedMinutes",
    "remainingMinutes",
    "completionPercent",
    "completedDaysCount",
    "flaggedSessionsCount",
    "projectedCompletionDate",
    "lastActivityAt",
    "recalculatedAt",
];
const AUD: &[&str] = &[
    "logId",
    "sessionId",
    "internId",
    "relatedRequestId",
    "actionType",
    "beforeJson",
    "afterJson",
    "reason",
    "actorUserId",
    "actorName",
    "actorRole",
    "idempotencyKey",
    "payloadHash",
    "createdAt",
];
fn manila(iso: &str) -> Result<String> {
    Ok(DateTime::parse_from_rfc3339(iso)?
        .with_timezone(&FixedOffset::east_opt(28800).unwrap())
        .format("%Y-%m-%d")
        .to_string())
}
fn session(row: &[String]) -> Result<Value> {
    let mut m = serde_json::Map::new();
    for (i, k) in SESSION.iter().enumerate() {
        let s = unescape(cell(row, i));
        let v = if i == 5 {
            if s.is_empty() {
                Value::Null
            } else {
                json!(s.parse::<i64>()?)
            }
        } else if matches!(i, 4 | 9 | 10 | 11 | 12 | 13 | 14) && s.is_empty() {
            Value::Null
        } else {
            json!(s)
        };
        m.insert((*k).into(), v);
    }
    Ok(Value::Object(m))
}
fn sessions(s: &Snapshot, id: &str) -> Result<Vec<(usize, Value)>> {
    let mut ids = BTreeSet::new();
    s.tab("Attendance Sessions")?
        .rows
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| unescape(cell(r, 1)) == id)
        .map(|(i, r)| {
            let value = session(r)?;
            ensure!(
                ids.insert(str_field(&value, "sessionId")?.to_owned()),
                "duplicate session ID"
            );
            Ok((i, value))
        })
        .collect()
}
fn session_change(index: Option<usize>, v: &Value) -> Result<RowChange> {
    let row = row_from(v, SESSION)?;
    Ok(if let Some(row_index) = index {
        RowChange::Replace {
            tab: "Attendance Sessions".into(),
            row_index,
            row,
        }
    } else {
        RowChange::Append {
            tab: "Attendance Sessions".into(),
            row,
        }
    })
}
fn overlap(
    list: &[(usize, Value)],
    start: &str,
    end: Option<&str>,
    exclude: Option<&str>,
) -> Result<()> {
    let a = epoch(start)?;
    let b = end.map(epoch).transpose()?;
    ensure!(b.is_none_or(|b| b > a), "INVALID_INTERVAL");
    for (_, v) in list {
        if matches!(v["status"].as_str(), Some("VOIDED" | "REJECTED"))
            || v["sessionId"].as_str() == exclude
        {
            continue;
        }
        let x = epoch(str_field(v, "startTimestamp")?)?;
        let y = v["endTimestamp"].as_str().map(epoch).transpose()?;
        let overlaps = match (b, y) {
            (None, None) => true,
            (None, Some(y)) => a >= x && a < y,
            (Some(b), None) => b > x,
            (Some(b), Some(y)) => a < y && x < b,
        };
        ensure!(!overlaps, "OVERLAPPING_SESSION");
    }
    Ok(())
}
fn shifts(s: &Snapshot, id: &str) -> Result<BTreeMap<String, Vec<Value>>> {
    let mut m: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for r in s
        .tab("Shift Events")?
        .rows
        .iter()
        .skip(1)
        .filter(|r| unescape(cell(r, 2)) == id)
    {
        let e = event(r);
        m.entry(str_field(&e, "shiftId")?.into())
            .or_default()
            .push(e);
    }
    Ok(m)
}
fn shift_event(
    s: &Snapshot,
    c: &Command,
    id: &str,
    kind: &str,
    now: &str,
) -> Result<(Option<RowChange>, Value)> {
    let key = format!("shift:{}", c.idempotency_key);
    let groups = shifts(s, id)?;
    // Detect cross-intern key reuse too. Avoid replaying historical events with a later snapshot.
    let replays: Vec<_> = s
        .tab("Shift Events")?
        .rows
        .iter()
        .skip(1)
        .filter(|r| unescape(cell(r, 8)) == key)
        .collect();
    ensure!(replays.len() <= 1, "duplicate shift idempotency key");
    if let Some(r) = replays.first() {
        let e = event(r);
        ensure!(
            e["internId"] == id && e["eventType"] == kind,
            "shift idempotency conflict"
        );
        let evs = groups
            .get(str_field(&e, "shiftId")?)
            .ok_or_else(|| anyhow::anyhow!("shift missing"))?;
        let snapshot =
            shift::reconstruct(evs, now, holiday(s, str_field(&e, "attributionDate")?)?)?
                .ok_or_else(|| anyhow::anyhow!("shift missing"))?;
        return Ok((None, snapshot));
    }
    let mut active = None;
    let mut closed = vec![];
    for es in groups.values() {
        let sn =
            shift::reconstruct(es, now, false)?.ok_or_else(|| anyhow::anyhow!("shift missing"))?;
        if sn["state"] == "CLOSED" {
            closed.push(sn);
        } else {
            ensure!(active.is_none(), "multiple open shifts");
            active = Some((es, sn));
        }
    }
    let (mut es, shift_id, attribution, policy, state, official) = if kind == "TIME_IN" {
        ensure!(active.is_none(), "SHIFT_ALREADY_OPEN");
        let (ms, official) = shift::round(now)?;
        for sn in closed {
            if let Some(end) = sn["officialTimeOutTimestamp"].as_str() {
                ensure!(
                    ms < epoch(str_field(&sn, "officialTimeInTimestamp")?)? || ms >= epoch(end)?,
                    "INVALID_ROUNDED_INTERVAL"
                )
            }
        }
        (
            vec![],
            uuid("SHF"),
            manila(&official)?,
            shift::V2.to_owned(),
            "WORKING",
            Some(official),
        )
    } else {
        let (es, sn) = active.ok_or_else(|| anyhow::anyhow!("NO_OPEN_SHIFT"))?;
        ensure!(
            epoch(now)? >= epoch(str_field(&sn, "lastEventTimestamp")?)?,
            "out of order shift event"
        );
        let policy = str_field(&sn, "policyVersion")?.to_owned();
        let official = if policy == shift::V2 {
            let (ms, v) = shift::round(now)?;
            ensure!(
                ms >= epoch(str_field(&sn, "officialTimeInTimestamp")?)?,
                "INVALID_ROUNDED_INTERVAL"
            );
            Some(v)
        } else {
            None
        };
        (
            es.clone(),
            str_field(&sn, "shiftId")?.to_owned(),
            str_field(&sn, "attributionDate")?.to_owned(),
            policy,
            "CLOSED",
            official,
        )
    };
    let mut e = json!({"eventId":uuid("SEV"),"shiftId":shift_id,"internId":id,"attributionDate":attribution,"eventType":kind,"eventTimestamp":now,"resultingState":state,"source":"DISCORD","idempotencyKey":key,"notes":"","createdAt":now,"policyVersion":policy});
    if let Some(v) = official {
        e["officialTimestamp"] = json!(v);
    }
    es.push(e.clone());
    let snapshot = shift::reconstruct(&es, now, holiday(s, &attribution)?)?
        .ok_or_else(|| anyhow::anyhow!("failed shift reconstruction"))?;
    Ok((
        Some(RowChange::Append {
            tab: "Shift Events".into(),
            row: row_from(&e, EV)?,
        }),
        snapshot,
    ))
}

#[derive(Default)]
struct Bucket {
    credited_ms: i64,
    pending_ms: i64,
    completed: i64,
    pending: i64,
    flagged: i64,
    rejected: i64,
    v2_work: i64,
    v2_break: i64,
    v2: bool,
    legacy: bool,
    remarks: Vec<String>,
}
fn remark(b: &mut Bucket, s: &str) {
    let s = s.trim();
    if !s.is_empty() && !b.remarks.iter().any(|v| v == s) {
        b.remarks.push(s.into())
    }
}
fn upsert(s: &Snapshot, tab: &str, keys: &[&str], v: &Value, id: &str) -> Result<RowChange> {
    let indices: Vec<_> = s
        .tab(tab)?
        .rows
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| unescape(cell(r, 0)) == id)
        .map(|(i, _)| i)
        .collect();
    ensure!(indices.len() <= 1, "duplicate derived row");
    let row = row_from(v, keys)?;
    Ok(if let Some(i) = indices.first() {
        RowChange::Replace {
            tab: tab.into(),
            row_index: *i,
            row,
        }
    } else {
        RowChange::Append {
            tab: tab.into(),
            row,
        }
    })
}
pub(super) fn recalculate(
    s: &Snapshot,
    id: &str,
    now: &str,
) -> Result<(Vec<RowChange>, Vec<Value>, Value)> {
    let (_, user) = lookup_account(s, id)?;
    let list = sessions(s, id)?;
    let mut closed = vec![];
    for es in shifts(s, id)?.values() {
        let sn =
            shift::reconstruct(es, now, false)?.ok_or_else(|| anyhow::anyhow!("shift missing"))?;
        if sn["state"] == "CLOSED" && sn["policyVersion"] == shift::V2 {
            closed.push(sn);
        }
    }
    let mut buckets: BTreeMap<String, Bucket> = BTreeMap::new();
    let mut latest: Option<(i64, String)> = None;
    let mut matched = BTreeSet::new();
    for (_, v) in &list {
        let st = str_field(v, "startTimestamp")?;
        let end = v["endTimestamp"].as_str();
        let status = str_field(v, "status")?;
        let last = end.unwrap_or(st);
        let ms = epoch(last)?;
        if latest.as_ref().is_none_or(|(x, _)| ms > *x) {
            latest = Some((ms, last.into()))
        }
        if status == "VOIDED" {
            continue;
        }
        let raw_date = str_field(v, "attendanceDate")?;
        let linked: Vec<_> = closed
            .iter()
            .filter(|sh| {
                sh["timeInTimestamp"]
                    .as_str()
                    .is_some_and(|t| epoch(t).ok() == epoch(st).ok())
                    && sh["timeOutTimestamp"]
                        .as_str()
                        .is_some_and(|t| Some(epoch(t).ok()) == end.map(|t| epoch(t).ok()))
            })
            .collect();
        ensure!(linked.len() <= 1, "ambiguous shift/session link");
        let sh = linked.first().copied();
        if let Some(sh) = sh {
            matched.insert(str_field(sh, "shiftId")?.to_owned());
        }
        let date = sh
            .map(|sh| str_field(sh, "attributionDate"))
            .transpose()?
            .unwrap_or(raw_date);
        if status == "ACTIVE" {
            continue;
        }
        let b = buckets.entry(date.into()).or_default();
        remark(b, v["remarks"].as_str().unwrap_or(""));
        if status == "FLAGGED_MISSING_OUT" {
            b.flagged += 1;
            continue;
        }
        if status == "REJECTED" {
            b.rejected += 1;
            continue;
        }
        let end = end.ok_or_else(|| anyhow::anyhow!("closed session missing end"))?;
        let dur = epoch(end)? - epoch(st)?;
        ensure!(dur > 0, "invalid session duration");
        let pending = status == "PENDING_APPROVAL" || (status == "COMPLETED" && holiday(s, date)?);
        if pending {
            b.pending += 1;
            b.pending_ms += dur;
            continue;
        }
        ensure!(
            matches!(status, "ADJUSTED" | "COMPLETED"),
            "unrecognized session status"
        );
        b.completed += 1;
        if let Some(sh) = sh {
            b.v2 = true;
            b.v2_work += sh["renderedMinutes"]
                .as_i64()
                .ok_or_else(|| anyhow::anyhow!("missing shift work"))?;
            b.v2_break += sh["breakMinutes"]
                .as_i64()
                .ok_or_else(|| anyhow::anyhow!("missing shift break"))?;
            if sh["isOvernight"] == true {
                remark(b, "Overnight Shift")
            }
            if let Some(extra) = sh["excessBreakMinutes"].as_i64().filter(|x| *x > 0) {
                remark(b, &format!("Excess Break — {extra} minutes."))
            }
        } else {
            b.legacy = true;
            b.credited_ms += dur;
        }
    }
    // No silent legacy fallback when persisted v2 history cannot be reconciled.
    ensure!(
        closed
            .iter()
            .all(|sh| matched.contains(sh["shiftId"].as_str().unwrap_or(""))),
        "unmatched closed v2 shift; reconciliation required"
    );
    let mut daily = vec![];
    for (date, b) in buckets {
        ensure!(
            !(b.v2 && b.legacy),
            "mixed legacy/v2 credited sessions need policy reconciliation"
        );
        let (rendered, br, credit, excess) = if b.v2 {
            (
                b.v2_work,
                b.v2_break,
                b.v2_work.min(480),
                (b.v2_work - 480).max(0),
            )
        } else {
            let r = b.credited_ms / 60000;
            (
                r,
                if r > 0 { 60 } else { 0 },
                (r - 60).clamp(0, 480),
                (r - 540).max(0),
            )
        };
        let day = NaiveDate::parse_from_str(&date, "%Y-%m-%d")?;
        daily.push(json!({"summaryId":format!("{id}_{date}"),"internId":id,"attendanceDate":date,"monthKey":&date[..7],"completedSessionCount":b.completed,"pendingSessionCount":b.pending,"flaggedSessionCount":b.flagged,"rejectedSessionCount":b.rejected,"totalRenderedMinutes":rendered,"pendingRenderedMinutes":b.pending_ms/60000,"breakDeductionMinutes":br,"creditedMinutes":credit,"excessMinutes":excess,"isWeekend":day.weekday().number_from_monday()>5,"isHoliday":off_holiday(s,&date)?,"dailyRemarks":b.remarks.join("; "),"recalculatedAt":now}));
    }
    let required = cell(user, 11).parse::<i64>()?;
    ensure!(
        (60..=100000).contains(&required),
        "invalid required minutes"
    );
    let total: i64 = daily
        .iter()
        .map(|v| v["creditedMinutes"].as_i64().unwrap())
        .sum();
    let remaining = (required - total).max(0);
    let mut projected = None;
    if remaining > 0 {
        let mut day = NaiveDate::parse_from_str(&manila(now)?, "%Y-%m-%d")?;
        let mut left = (remaining + 479) / 480;
        for _ in 0..3660 {
            let d = day.format("%Y-%m-%d").to_string();
            if !holiday(s, &d)? {
                left -= 1;
                if left == 0 {
                    projected = Some(d);
                    break;
                }
            }
            day = day
                .succ_opt()
                .ok_or_else(|| anyhow::anyhow!("date overflow"))?;
        }
    }
    let percent = (total as f64 / required as f64 * 1000.0)
        .round()
        .min(1000.0)
        / 10.0;
    let progress = json!({"internId":id,"requiredMinutes":required,"totalCreditedMinutes":total,"remainingMinutes":remaining,"completionPercent":percent,"completedDaysCount":daily.iter().filter(|d|d["creditedMinutes"].as_i64().unwrap()>0).count(),"flaggedSessionsCount":daily.iter().map(|d|d["flaggedSessionCount"].as_i64().unwrap()).sum::<i64>(),"projectedCompletionDate":projected,"lastActivityAt":latest.map(|(_,s)|s),"recalculatedAt":now});
    let mut changes = vec![];
    for row in &daily {
        changes.push(upsert(
            s,
            "Daily Summary",
            DAILY,
            row,
            str_field(row, "summaryId")?,
        )?);
    }
    for (i, row) in s.tab("Daily Summary")?.rows.iter().enumerate().skip(1) {
        if unescape(cell(row, 1)) == id
            && !daily
                .iter()
                .any(|v| v["summaryId"] == unescape(cell(row, 0)))
        {
            changes.push(RowChange::Replace {
                tab: "Daily Summary".into(),
                row_index: i,
                row: vec![String::new(); DAILY.len()],
            });
        }
    }
    changes.push(upsert(s, "Internship Progress", PROGRESS, &progress, id)?);
    Ok((changes, daily, progress))
}
pub(super) fn clock(s: &Snapshot, c: &Command, a: &Account) -> Result<Plan> {
    authorize_account(c.operation_type, a, None, None)?;
    ensure!(
        c.target_scope == format!("intern:{}", a.id),
        "invalid attendance scope"
    );
    let now = stamp(c)?;
    let kind = c.operation_type.wire();
    let hash = ordered_hash(&[("op", json!(kind)), ("internId", json!(a.id))])?;
    let list = sessions(s, &a.id)?;
    let key_index = if c.operation_type == Operation::TimeIn {
        9
    } else {
        11
    };
    let replays: Vec<_> = s
        .tab("Attendance Sessions")?
        .rows
        .iter()
        .skip(1)
        .filter(|r| unescape(cell(r, key_index)) == c.idempotency_key)
        .collect();
    ensure!(replays.len() <= 1, "duplicate idempotency key");
    if let Some(row) = replays.first() {
        let v = session(row)?;
        let key = if key_index == 9 {
            "payloadHash"
        } else {
            "timeOutPayloadHash"
        };
        ensure!(
            v["internId"] == a.id && v[key] == hash,
            "IDEMPOTENCY_CONFLICT"
        );
        // No reconstruction from a changed or interrupted timestamp on replay.
        let expected = format!("shift:{}", c.idempotency_key);
        let events: Vec<_> = s
            .tab("Shift Events")?
            .rows
            .iter()
            .skip(1)
            .filter(|r| unescape(cell(r, 8)) == expected)
            .collect();
        ensure!(
            events.len() == 1,
            "partial clock transaction requires reconciliation"
        );
        let e = event(events[0]);
        let all = shifts(s, &a.id)?;
        let es = all.get(str_field(&e, "shiftId")?).unwrap();
        let last = es
            .iter()
            .map(|e| e["eventTimestamp"].as_str().unwrap_or(""))
            .max_by_key(|v| epoch(v).unwrap_or(i64::MIN))
            .unwrap_or(now);
        let at = if epoch(last)? > epoch(now)? {
            last
        } else {
            now
        };
        let snap = shift::reconstruct(es, at, holiday(s, str_field(&e, "attributionDate")?)?)?;
        if key_index == 9 {
            return Ok(Plan {
                changes: vec![],
                status: 200,
                data: json!({"session":v,"idempotentReplay":true,"requiresSupervisorApproval":false,"shift":snap}),
            });
        }
        let (changes, daily, progress) = recalculate(s, &a.id, at)?;
        return Ok(Plan {
            changes,
            status: 200,
            data: json!({"session":v,"dailySummaries":daily,"progress":progress,"idempotentReplay":true,"shift":snap}),
        });
    }
    if c.operation_type == Operation::TimeIn {
        ensure!(
            !list.iter().any(|(_, v)| matches!(
                v["status"].as_str(),
                Some("ACTIVE" | "FLAGGED_MISSING_OUT")
            )),
            "DUPLICATE_TIME_IN or UNRESOLVED_FLAGGED_SESSION"
        );
        overlap(&list, now, None, None)?;
        let date = manila(now)?;
        let (event_change, shift) = shift_event(s, c, &a.id, kind, now)?;
        let v = json!({"sessionId":uuid("SES"),"internId":a.id,"attendanceDate":date,"startTimestamp":now,"endTimestamp":null,"durationMinutes":null,"source":"DISCORD","status":"ACTIVE","remarks":"","idempotencyKey":c.idempotency_key,"payloadHash":hash,"timeOutIdempotencyKey":null,"timeOutPayloadHash":null,"originalStartTimestamp":now,"originalEndTimestamp":null,"createdAt":now,"updatedAt":now});
        let mut changes = vec![session_change(None, &v)?];
        changes.extend(event_change);
        return Ok(Plan {
            changes,
            status: 201,
            data: json!({"session":v,"idempotentReplay":false,"requiresSupervisorApproval":holiday(s,&date)?||shift["requiresSupervisorApproval"]==true,"shift":shift}),
        });
    }
    let active: Vec<_> = list
        .iter()
        .filter(|(_, v)| v["status"] == "ACTIVE")
        .collect();
    ensure!(
        active.len() == 1,
        "NO_ACTIVE_SESSION or multiple active sessions"
    );
    let (index, old) = active[0];
    let st = str_field(old, "startTimestamp")?;
    ensure!(epoch(now)? > epoch(st)?, "invalid Time Out timestamp");
    overlap(&list, st, Some(now), old["sessionId"].as_str())?;
    let (event_change, shift) = shift_event(s, c, &a.id, kind, now)?;
    ensure!(
        shift["timeInTimestamp"].as_str().map(epoch).transpose()? == Some(epoch(st)?),
        "legacy session and flexible shift mismatch"
    );
    let mut v = old.clone();
    v["endTimestamp"] = json!(now);
    v["durationMinutes"] = json!((epoch(now)? - epoch(st)?) / 60000);
    v["status"] = json!(if holiday(s, str_field(old, "attendanceDate")?)?
        || shift["requiresSupervisorApproval"] == true
    {
        "PENDING_APPROVAL"
    } else {
        "COMPLETED"
    });
    v["timeOutIdempotencyKey"] = json!(c.idempotency_key);
    v["timeOutPayloadHash"] = json!(hash);
    if v["originalEndTimestamp"].is_null() {
        v["originalEndTimestamp"] = json!(now)
    }
    v["updatedAt"] = json!(now);
    let mut changes = vec![session_change(Some(*index), &v)?];
    changes.extend(event_change);
    let next = rows_after(s, &changes)?;
    let (derived, daily, progress) = recalculate(&next, &a.id, now)?;
    changes.extend(derived);
    Ok(Plan {
        changes,
        status: 200,
        data: json!({"session":v,"dailySummaries":daily,"progress":progress,"idempotentReplay":false,"shift":shift}),
    })
}
fn role_name(a: &Account) -> &'static str {
    match a.role {
        Role::Intern => "INTERN",
        Role::Supervisor => "SUPERVISOR",
        Role::Admin => "ADMIN",
    }
}
struct Adjustment<'a> {
    intern: &'a str,
    target: Option<&'a str>,
    action: &'a str,
    patch: &'a Value,
    reason: &'a str,
    key: &'a str,
    related: Option<&'a str>,
    now: &'a str,
}
fn adjustment(s: &Snapshot, a: &Account, input: Adjustment<'_>) -> Result<Plan> {
    let Adjustment {
        intern,
        target,
        action,
        patch,
        reason,
        key,
        related,
        now,
    } = input;
    let (_, target_user) = lookup_account(s, intern)?;
    let target_account = account(target_user)?;
    authorize_account(
        Operation::SupervisorEditSession,
        a,
        Some(&target_account),
        None,
    )?;
    ensure!(
        (10..=500).contains(&reason.trim().encode_utf16().count()),
        "invalid adjustment reason"
    );
    ensure!(
        matches!(
            action,
            "ADD_SESSION"
                | "EDIT_SESSION"
                | "RESOLVE_FLAGGED"
                | "APPROVE_NON_WORKING_DAY"
                | "REJECT_NON_WORKING_DAY"
                | "VOID_SESSION"
        ),
        "invalid adjustment type"
    );
    ensure!(
        (action == "ADD_SESSION") == target.is_none(),
        "invalid adjustment target"
    );
    let list = sessions(s, intern)?;
    // Preserve the precise ordered JSON hash in upstream. The patch contains
    // only supplied fields in executor order (null end omitted for direct edits).
    let patch_fields = [
        "attendanceDate",
        "startTimestamp",
        "endTimestamp",
        "status",
        "remarks",
    ];
    let patch_json = format!(
        "{{{}}}",
        patch_fields
            .iter()
            .filter(|k| patch.get(**k).is_some())
            .map(|k| Ok(format!(
                "{}:{}",
                serde_json::to_string(k)?,
                serde_json::to_string(&patch[*k])?
            )))
            .collect::<Result<Vec<_>>>()?
            .join(",")
    );
    use sha2::{Digest, Sha256};
    let hash=hex::encode(Sha256::digest(format!("{{\"op\":\"SUPERVISOR_ADJUSTMENT\",\"internId\":{},\"targetSessionId\":{},\"actionType\":{},\"patch\":{},\"reason\":{}}}",serde_json::to_string(intern)?,serde_json::to_string(&target)?,serde_json::to_string(action)?,patch_json,serde_json::to_string(reason.trim())?).as_bytes()));
    let prior: Vec<_> = s
        .tab("Adjustment Logs")?
        .rows
        .iter()
        .skip(1)
        .filter(|r| unescape(cell(r, 11)) == key)
        .collect();
    ensure!(prior.len() <= 1, "duplicate adjustment audit");
    if let Some(row) = prior.first() {
        ensure!(
            unescape(cell(row, 2)) == intern
                && unescape(cell(row, 12)) == hash
                && unescape(cell(row, 8)) == a.id,
            "IDEMPOTENCY_CONFLICT"
        );
        let before: Value = serde_json::from_str(unescape(cell(row, 5)))?;
        let after: Value = serde_json::from_str(unescape(cell(row, 6)))?;
        let found = list
            .iter()
            .find(|(_, v)| v["sessionId"] == after["sessionId"]);
        let mut changes = vec![];
        match found {
            Some((_, v)) if *v == after => {}
            Some((i, v)) if *v == before => changes.push(session_change(Some(*i), &after)?),
            None if before.is_null() => changes.push(session_change(None, &after)?),
            _ => anyhow::bail!("stale adjustment WAL; manual reconciliation required"),
        }
        let next = rows_after(s, &changes)?;
        let (derived, daily, progress) = recalculate(&next, intern, now)?;
        changes.extend(derived);
        let audit: Value = Value::Object(
            AUD.iter()
                .enumerate()
                .map(|(i, k)| {
                    (
                        (*k).into(),
                        if i == 3 && cell(row, i).is_empty() {
                            Value::Null
                        } else {
                            json!(unescape(cell(row, i)))
                        },
                    )
                })
                .collect(),
        );
        return Ok(Plan {
            changes,
            status: 200,
            data: json!({"session":after,"auditLog":audit,"dailySummaries":daily,"progress":progress,"idempotentReplay":true}),
        });
    }
    let existing = target
        .map(|id| {
            list.iter()
                .find(|(_, v)| v["sessionId"] == id)
                .ok_or_else(|| anyhow::anyhow!("target session not found"))
        })
        .transpose()?;
    let before = existing.map(|(_, v)| v.clone()).unwrap_or(Value::Null);
    if !before.is_null() {
        ensure!(before["status"] != "VOIDED", "voided sessions immutable");
        match action {
            "APPROVE_NON_WORKING_DAY" | "REJECT_NON_WORKING_DAY" => ensure!(
                before["status"] == "PENDING_APPROVAL",
                "not pending approval"
            ),
            "RESOLVE_FLAGGED" => ensure!(
                before["endTimestamp"].is_null()
                    && matches!(
                        before["status"].as_str(),
                        Some("ACTIVE" | "FLAGGED_MISSING_OUT")
                    ),
                "not open or flagged"
            ),
            "EDIT_SESSION" => ensure!(
                !matches!(
                    before["status"].as_str(),
                    Some("PENDING_APPROVAL" | "REJECTED")
                ),
                "approval or rejection required"
            ),
            _ => {}
        }
    }
    let start = patch["startTimestamp"]
        .as_str()
        .or(before["startTimestamp"].as_str())
        .ok_or_else(|| anyhow::anyhow!("start required"))?;
    let end = if patch.get("endTimestamp").is_some() {
        patch["endTimestamp"].as_str()
    } else {
        before["endTimestamp"].as_str()
    };
    if action == "ADD_SESSION" {
        ensure!(end.is_some(), "manual added session must be closed");
    }
    let date = patch["attendanceDate"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or(manila(start)?);
    ensure!(
        date.len() == 10 && NaiveDate::parse_from_str(&date, "%Y-%m-%d").is_ok(),
        "invalid attendance date"
    );
    let status = match action {
        "APPROVE_NON_WORKING_DAY" => "ADJUSTED",
        "REJECT_NON_WORKING_DAY" => "REJECTED",
        "VOID_SESSION" => "VOIDED",
        _ => patch["status"].as_str().unwrap_or(if end.is_some() {
            "ADJUSTED"
        } else {
            "FLAGGED_MISSING_OUT"
        }),
    };
    let duration = end
        .map(|v| Ok::<i64, anyhow::Error>((epoch(v)? - epoch(start)?) / 60000))
        .transpose()?;
    if let Some(end) = end {
        ensure!(epoch(end)? > epoch(start)?, "invalid adjustment interval")
    } else {
        ensure!(
            !matches!(status, "ADJUSTED" | "COMPLETED"),
            "credited session requires end"
        );
    }
    if !matches!(status, "VOIDED" | "REJECTED") {
        overlap(&list, start, end, target)?;
    }
    // Existing v2 events are immutable. Edits to their physical time are
    // ambiguous unless an explicit event-adjustment policy is introduced.
    if !before.is_null()
        && (before["startTimestamp"] != start || before["endTimestamp"] != json!(end))
    {
        let all = shifts(s, intern)?;
        ensure!(
            !all.values()
                .any(|es| es.iter().any(|e| e["eventType"] == "TIME_IN"
                    && e["eventTimestamp"] == before["startTimestamp"])),
            "flexible shift timestamp correction requires explicit reconciliation"
        );
    }
    let remarks = patch["remarks"]
        .as_str()
        .or(before["remarks"].as_str())
        .unwrap_or("");
    let mut v = if before.is_null() {
        json!({"sessionId":uuid("SES"),"internId":intern,"source":if related.is_some(){"CORRECTION_APPROVAL"}else{"SUPERVISOR_MANUAL"},"idempotencyKey":key,"payloadHash":hash,"timeOutIdempotencyKey":null,"timeOutPayloadHash":null,"originalStartTimestamp":start,"originalEndTimestamp":end,"createdAt":now})
    } else {
        before.clone()
    };
    v["attendanceDate"] = json!(date);
    v["startTimestamp"] = json!(start);
    v["endTimestamp"] = json!(end);
    v["durationMinutes"] = json!(duration);
    v["status"] = json!(status);
    v["remarks"] = json!(remarks);
    v["updatedAt"] = json!(now);
    let (_, actor_row) = lookup_account(s, &a.id)?;
    let audit = json!({"logId":uuid("AUD"),"sessionId":v["sessionId"],"internId":intern,"relatedRequestId":related,"actionType":action,"beforeJson":serde_json::to_string(&before)?,"afterJson":serde_json::to_string(&v)?,"reason":reason.trim(),"actorUserId":a.id,"actorName":unescape(cell(actor_row,2)),"actorRole":role_name(a),"idempotencyKey":key,"payloadHash":hash,"createdAt":now});
    let mut changes = vec![
        RowChange::Append {
            tab: "Adjustment Logs".into(),
            row: row_from(&audit, AUD)?,
        },
        session_change(existing.map(|(i, _)| *i), &v)?,
    ];
    let next = rows_after(s, &changes)?;
    let (derived, daily, progress) = recalculate(&next, intern, now)?;
    changes.extend(derived);
    Ok(Plan {
        changes,
        status: 200,
        data: json!({"session":v,"auditLog":audit,"dailySummaries":daily,"progress":progress,"idempotentReplay":false}),
    })
}
pub(super) fn supervisor(s: &Snapshot, c: &Command, a: &Account) -> Result<Plan> {
    let intern = str_field(&c.payload, "internId")?;
    ensure!(
        c.target_scope == format!("intern:{intern}"),
        "invalid supervisor scope"
    );
    let action = str_field(&c.payload, "actionType")?;
    ensure!(
        (c.operation_type == Operation::SupervisorAddSession) == (action == "ADD_SESSION"),
        "operation/action mismatch"
    );
    let mut patch = serde_json::Map::new();
    for k in [
        "attendanceDate",
        "startTimestamp",
        "endTimestamp",
        "remarks",
    ] {
        if let Some(v) = c.payload.get(k).filter(|v| !v.is_null()) {
            ensure!(v.is_string(), "invalid patch value");
            patch.insert(k.into(), v.clone());
        }
    }
    let patch = Value::Object(patch);
    let mut p = adjustment(
        s,
        a,
        Adjustment {
            intern,
            target: c.payload["targetSessionId"].as_str(),
            action,
            patch: &patch,
            reason: str_field(&c.payload, "reason")?,
            key: &c.idempotency_key,
            related: None,
            now: stamp(c)?,
        },
    )?;
    p.status = if c.operation_type == Operation::SupervisorAddSession {
        201
    } else {
        200
    };
    Ok(p)
}
pub(super) fn review(s: &Snapshot, c: &Command, a: &Account) -> Result<Plan> {
    let id = str_field(&c.payload, "requestId")?;
    let matches: Vec<_> = s
        .tab("Correction Requests")?
        .rows
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| unescape(cell(r, 0)) == id)
        .collect();
    ensure!(
        matches.len() == 1,
        "missing or duplicate correction request"
    );
    let (i, row) = matches[0];
    let mut r = correction_row(row);
    let intern = str_field(&r, "internId")?.to_owned();
    let (_, target) = lookup_account(s, &intern)?;
    let target = account(target)?;
    ensure!(
        c.target_scope == format!("intern:{intern}"),
        "invalid correction review scope"
    );
    authorize_account(c.operation_type, a, Some(&target), None)?;
    let decision = str_field(&c.payload, "decision")?;
    let note = str_field(&c.payload, "reviewNotes")?.trim();
    ensure!(
        matches!(decision, "APPROVED" | "REJECTED")
            && (5..=500).contains(&note.encode_utf16().count()),
        "invalid review decision or notes"
    );
    let hash = ordered_hash(&[
        ("op", json!("REVIEW_CORRECTION")),
        ("requestId", json!(id)),
        ("decision", json!(decision)),
        ("reviewNotes", json!(note)),
        ("actorUserId", json!(a.id)),
    ])?;
    let prior: Vec<_> = s
        .tab("Correction Requests")?
        .rows
        .iter()
        .skip(1)
        .filter(|r| unescape(cell(r, 13)) == c.idempotency_key)
        .collect();
    ensure!(prior.len() <= 1, "duplicate review idempotency record");
    if let Some(p) = prior.first() {
        ensure!(
            unescape(cell(p, 0)) == id && unescape(cell(p, 14)) == hash,
            "IDEMPOTENCY_CONFLICT"
        );
        return Ok(Plan {
            changes: vec![],
            status: 200,
            data: json!({"request":r,"idempotentReplay":true}),
        });
    }
    ensure!(r["status"] == "PENDING", "correction already reviewed");
    let key = format!("{}:adj", c.idempotency_key);
    let prior = s
        .tab("Adjustment Logs")?
        .rows
        .iter()
        .skip(1)
        .find(|r| unescape(cell(r, 3)) == id);
    if let Some(p) = prior {
        ensure!(
            decision == "APPROVED" && cell(p, 11) == key && cell(p, 8) == a.id,
            "incomplete review requires original retry"
        );
    }
    let now = stamp(c)?;
    let mut changes = vec![];
    let mut data = json!({"idempotentReplay":prior.is_some()});
    if decision == "APPROVED" {
        let action = match r["requestType"].as_str() {
            Some("ADD_MISSING_SESSION") => "ADD_SESSION",
            Some("RESOLVE_MISSING_OUT") => "RESOLVE_FLAGGED",
            Some("EDIT_TIME" | "REMARK_UPDATE") => "EDIT_SESSION",
            _ => anyhow::bail!("invalid correction type"),
        };
        let mut patch =
            json!({"attendanceDate":r["attendanceDate"],"status":"ADJUSTED","remarks":note});
        if !r["proposedStartTimestamp"].is_null() {
            patch["startTimestamp"] = r["proposedStartTimestamp"].clone()
        }
        if !r["proposedEndTimestamp"].is_null() {
            patch["endTimestamp"] = r["proposedEndTimestamp"].clone()
        }
        let p = adjustment(
            s,
            a,
            Adjustment {
                intern: &intern,
                target: r["targetSessionId"].as_str(),
                action,
                patch: &patch,
                reason: &format!("Correction {id} approved: {note}"),
                key: &key,
                related: Some(id),
                now,
            },
        )?;
        changes.extend(p.changes);
        data["adjustment"] = p.data;
    }
    r["status"] = json!(decision);
    r["reviewedBy"] = json!(a.id);
    r["reviewNotes"] = json!(note);
    r["reviewIdempotencyKey"] = json!(c.idempotency_key);
    r["reviewPayloadHash"] = json!(hash);
    r["reviewedAt"] = json!(now);
    changes.push(RowChange::Replace {
        tab: "Correction Requests".into(),
        row_index: i,
        row: row_from(&r, COR)?,
    });
    data["request"] = r;
    Ok(Plan {
        changes,
        status: 200,
        data,
    })
}

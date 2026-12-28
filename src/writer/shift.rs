//! Pure reconstruction of the published default Tokimori v2 and legacy v1 policy.
//! No storage side effects. Compare against upstream generated fixtures before use.
use super::protocol::epoch;
use anyhow::{ensure, Result};
use chrono::{DateTime, FixedOffset, SecondsFormat, Timelike, Utc};
use serde_json::{json, Value};
pub const WORK: i64 = 28_800;
pub const V2: &str = "TOKIMORI_FLEXIBLE_V2";
pub const V1: &str = "FLEXIBLE_SHIFT_V1";
const ALLOW: [i64; 3] = [1800, 900, 900];
const LABELS: [&str; 3] = ["LB", "B1", "B2"];
fn manila(ms: i64) -> Result<DateTime<FixedOffset>> {
    Ok(DateTime::<Utc>::from_timestamp_millis(ms)
        .ok_or_else(|| anyhow::anyhow!("timestamp outside range"))?
        .with_timezone(&FixedOffset::east_opt(28800).unwrap()))
}
fn utc_iso(ms: i64) -> Result<String> {
    Ok(DateTime::<Utc>::from_timestamp_millis(ms)
        .ok_or_else(|| anyhow::anyhow!("timestamp outside range"))?
        .to_rfc3339_opts(SecondsFormat::Millis, true))
}
fn date_key(ms: i64) -> Result<String> {
    Ok(manila(ms)?.format("%Y-%m-%d").to_string())
}
fn ts(v: &Value, key: &str) -> Result<i64> {
    epoch(
        v[key]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing timestamp"))?,
    )
}
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing event field: {key}"))
}
pub fn round(iso: &str) -> Result<(i64, String)> {
    let ms = epoch(iso)?;
    let local = manila(ms)?;
    let delta = match local.minute() {
        0..=15 => 0,
        16..=44 => 30,
        _ => 60,
    };
    let base = ms
        - (i64::from(local.minute()) * 60000
            + i64::from(local.second()) * 1000
            + i64::from(local.nanosecond() / 1_000_000));
    let rounded = base + delta * 60000;
    Ok((
        rounded,
        manila(rounded)?.to_rfc3339_opts(SecondsFormat::Secs, false),
    ))
}
pub fn next_state(state: &str, event: &str) -> Option<&'static str> {
    match (state, event) {
        ("OFF_DUTY", "TIME_IN") => Some("WORKING"),
        ("WORKING", "BREAK_OUT" | "LUNCH_BREAK_OUT" | "BREAK_1_OUT" | "BREAK_2_OUT") => {
            Some("ON_BREAK")
        }
        ("WORKING", "SESSION_PAUSE") => Some("PAUSED"),
        ("ON_BREAK", "BREAK_IN") | ("PAUSED", "SESSION_RESUME") => Some("WORKING"),
        ("WORKING" | "ON_BREAK" | "PAUSED", "TIME_OUT") => Some("CLOSED"),
        _ => None,
    }
}
fn break_type(e: &Value) -> Option<usize> {
    if let Some(i) = LABELS
        .iter()
        .position(|s| Some(*s) == e["breakType"].as_str())
    {
        return Some(i);
    }
    match e["eventType"].as_str() {
        Some("LUNCH_BREAK_OUT") => Some(0),
        Some("BREAK_1_OUT") => Some(1),
        Some("BREAK_2_OUT") => Some(2),
        _ => None,
    }
}
fn duration(start: i64, end: i64) -> i64 {
    (end - start).max(0) / 1000
}
fn hms(n: i64) -> String {
    format!("{:02}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
}
fn mmss(n: i64) -> String {
    format!("{:02}:{:02}", n / 60, n % 60)
}
fn eligibility(state: &str, awaiting: bool, work: i64, rem: [i64; 3]) -> Value {
    let b1 = (3600 - work).max(0);
    let lb = (10800 - work).max(0);
    let common = match (state, awaiting) {
        ("ON_BREAK", _) => Some("Already on break. Click Break In first."),
        ("PAUSED", _) => Some("Shift is paused. Click Session Resume first."),
        ("WORKING", true) => {
            Some("Cannot start a break before the official rounded shift start time.")
        }
        ("WORKING", false) => None,
        _ => Some("No active working shift."),
    };
    let reason1 = common.map(str::to_owned).or_else(|| {
        if b1 > 0 {
            Some(format!(
                "Available after 1 hour of active work ({} remaining).",
                hms(b1)
            ))
        } else if rem[1] <= 0 {
            Some("Break 1 allowance (15:00) is fully consumed.".into())
        } else {
            None
        }
    });
    let reason2=common.map(str::to_owned).or_else(||{
        if b1>0{Some("Available after 1 hour of active work and full Break 1 consumption.".into())}
        else if rem[1]>0{Some(format!("Break 2 Currently Unavailable — You must fully consume your Break 1 allowance ({} remaining) before starting Break 2.",mmss(rem[1])))}
        else if rem[2]<=0{Some("Break 2 allowance (15:00) is fully consumed.".into())}else{None}
    });
    let reasonl = common.map(str::to_owned).or_else(|| {
        if lb > 0 {
            Some(format!(
                "Available after 3 hours of active work ({} remaining).",
                hms(lb)
            ))
        } else if rem[0] <= 0 {
            Some("Lunch Break allowance (30:00) is fully consumed.".into())
        } else {
            None
        }
    });
    json!({"b1Available":reason1.is_none(),"b1Reason":reason1,"b2Available":reason2.is_none(),"b2Reason":reason2,"lbAvailable":reasonl.is_none(),"lbReason":reasonl,"secondsUntilB1Unlock":b1,"secondsUntilLbUnlock":lb})
}
/// Exact ordered events with validated state transitions; inconsistent history
/// fails closed rather than being silently skipped. No recalculation of persisted records.
pub fn reconstruct(raw: &[Value], now_iso: &str, requires_approval: bool) -> Result<Option<Value>> {
    if raw.is_empty() {
        return Ok(None);
    }
    let now = epoch(now_iso)?;
    let mut events = raw.to_vec();
    for e in &events {
        ts(e, "eventTimestamp")?;
        field(e, "createdAt")?;
    }
    events.sort_by(|a, b| {
        ts(a, "eventTimestamp")
            .unwrap()
            .cmp(&ts(b, "eventTimestamp").unwrap())
            .then(a["createdAt"].as_str().cmp(&b["createdAt"].as_str()))
    });
    let first = &events[0];
    let detected = first["policyVersion"].as_str().unwrap_or_else(|| {
        if events.iter().any(|e| {
            e["policyVersion"] == V2
                || matches!(
                    e["eventType"].as_str(),
                    Some("LUNCH_BREAK_OUT" | "BREAK_1_OUT" | "BREAK_2_OUT")
                )
                || e["breakType"].as_str().is_some_and(|s| !s.is_empty())
                || e["officialTimestamp"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
        }) {
            V2
        } else {
            V1
        }
    });
    ensure!(matches!(detected, V2 | V1), "unsupported policy version");
    let v2 = detected == V2;
    let actual_in = field(first, "eventTimestamp")?;
    let (rounded, rounded_iso) = round(actual_in)?;
    let official_in = if v2 {
        first["officialTimestamp"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&rounded_iso)
    } else {
        actual_in
    };
    let official_ms = epoch(official_in)?;
    let attribution = first["attributionDate"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(date_key(if v2 { rounded } else { epoch(actual_in)? })?);
    let mut state = "OFF_DUTY";
    let mut intervals = Vec::new();
    let mut rem = ALLOW;
    let mut excess = 0;
    let mut all_break = 0;
    let mut paused = 0;
    let mut raw_work = 0;
    let mut active_break = None;
    let mut active_bucket = None;
    let mut active_elapsed = 0;
    let mut open: Option<(&str, &str, i64, Option<usize>)> = None;
    let mut time_out: Option<&str> = None;
    let mut official_out: Option<String> = None;
    // Collect intervals once, then account for allowances and effective work window.
    let mut segments = Vec::new();
    for event in &events {
        ensure!(
            event["shiftId"] == first["shiftId"] && event["internId"] == first["internId"],
            "mixed shift history"
        );
        let actual = field(event, "eventTimestamp")?;
        let ms = epoch(actual)?;
        ensure!(ms <= now, "future event in shift history");
        if let Some((kind, start, start_ms, bt)) = open.take() {
            segments.push((kind, start, start_ms, Some(actual), ms, bt));
        }
        let ty = field(event, "eventType")?;
        let next = next_state(state, ty)
            .ok_or_else(|| anyhow::anyhow!("invalid transition: {state} / {ty}"))?;
        ensure!(
            event["resultingState"] == next,
            "inconsistent resulting state"
        );
        state = next;
        if matches!(state, "WORKING" | "ON_BREAK" | "PAUSED") {
            open = Some((
                state,
                actual,
                ms,
                if state == "ON_BREAK" {
                    break_type(event)
                } else {
                    None
                },
            ));
        }
        if state == "CLOSED" {
            time_out = Some(actual);
            official_out = Some(if v2 {
                event["officialTimestamp"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or(round(actual)?.1)
            } else {
                actual.into()
            });
        }
    }
    if let Some((kind, start, start_ms, bt)) = open {
        segments.push((kind, start, start_ms, None, now.max(start_ms), bt));
    }
    let effective_end = if state == "CLOSED" {
        epoch(official_out.as_deref().unwrap())?
    } else {
        now.max(official_ms)
    };
    let mut nonwork = 0;
    for (kind, start, start_ms, end, end_ms, bt) in segments {
        let dur = duration(start_ms, end_ms);
        intervals.push(json!({"kind":kind,"breakType":bt.map(|b|LABELS[b]),"startTimestamp":start,"endTimestamp":end,"durationSeconds":dur}));
        if kind == "WORKING" {
            raw_work += dur;
            continue;
        }
        nonwork += duration(start_ms.max(official_ms), end_ms.min(effective_end));
        if kind == "PAUSED" {
            paused += dur;
            continue;
        }
        all_break += dur;
        if v2 {
            if let Some(b) = bt {
                let mut left = dur;
                let mut bucket = LABELS[b];
                for i in b..3 {
                    if left <= 0 {
                        break;
                    }
                    let take = left.min(rem[i]);
                    if take > 0 {
                        rem[i] -= take;
                        left -= take;
                        bucket = LABELS[i];
                    }
                }
                if left > 0 {
                    excess += left;
                    bucket = "EXCESS"
                }
                if end.is_none() {
                    active_break = Some(b);
                    active_bucket = Some(bucket);
                    active_elapsed = dur;
                }
            } else if end.is_none() {
                active_elapsed = dur;
            }
        } else if end.is_none() {
            active_elapsed = dur;
        }
    }
    let awaiting = v2 && state != "CLOSED" && now < official_ms;
    let work = if v2 {
        if awaiting {
            0
        } else {
            (duration(official_ms, effective_end) - nonwork).max(0)
        }
    } else {
        raw_work
    };
    let excess_break = if v2 {
        excess
    } else {
        (all_break - 3600).max(0)
    };
    let remaining_break = if v2 {
        rem.iter().sum()
    } else {
        (3600 - all_break).max(0)
    };
    let remaining_work = (WORK - work).max(0);
    let excess_work = (work - WORK).max(0);
    let credited = work.min(WORK);
    let mut active_remaining = 0;
    if state == "ON_BREAK" {
        active_remaining = if let Some(b) = active_break {
            rem[b..].iter().sum()
        } else {
            remaining_break
        };
    }
    let expected = if state == "WORKING" && remaining_work > 0 {
        Some(utc_iso(
            if v2 { now.max(official_ms) } else { now } + remaining_work * 1000,
        )?)
    } else {
        None
    };
    let end_key = date_key(if let Some(s) = official_out.as_deref() {
        epoch(s)?
    } else {
        now
    })?;
    Ok(Some(json!({
        "shiftId":field(first,"shiftId")?,"internId":field(first,"internId")?,"attributionDate":attribution,
        "policyVersion":detected,"state":state,"timeInTimestamp":actual_in,"officialTimeInTimestamp":official_in,
        "timeOutTimestamp":time_out,"officialTimeOutTimestamp":official_out,"lastEventTimestamp":field(events.last().unwrap(),"eventTimestamp")?,
        "isOvernight":end_key!=attribution,"awaitingOfficialStart":awaiting,"secondsUntilOfficialStart":if awaiting{(official_ms-now+999)/1000}else{0},
        "requiresSupervisorApproval":requires_approval,"activeWorkSeconds":work,"remainingWorkSeconds":remaining_work,"excessWorkSeconds":excess_work,
        "breakSeconds":all_break,"remainingBreakSeconds":remaining_break,"excessBreakSeconds":excess_break,
        "breaks":{"lbAllowanceSeconds":1800,"lbConsumedSeconds":1800-rem[0],"lbRemainingSeconds":rem[0],
            "b1AllowanceSeconds":900,"b1ConsumedSeconds":900-rem[1],"b1RemainingSeconds":rem[1],
            "b2AllowanceSeconds":900,"b2ConsumedSeconds":900-rem[2],"b2RemainingSeconds":rem[2],
            "totalAllowanceSeconds":3600,"totalConsumedSeconds":all_break,"totalRemainingSeconds":remaining_break,"excessBreakSeconds":excess_break},
        "breakEligibility":eligibility(state,awaiting,work,rem),"activeBreakType":active_break.map(|b|LABELS[b]),
        "activeOverflowBucket":active_bucket,"activeBreakElapsedSeconds":active_elapsed,"activeBreakRemainingBeforeExcessSeconds":active_remaining,
        "pausedSeconds":paused,"creditedSeconds":credited,"renderedMinutes":work/60,"breakMinutes":all_break/60,"excessBreakMinutes":excess_break/60,
        "pausedMinutes":paused/60,"creditedMinutes":credited/60,"excessWorkMinutes":excess_work/60,"targetMet":work>=WORK,"expectedCompletionTimestamp":expected,
        "intervals":intervals,"events":events
    })))
}

use hiraiya_tokimori::writer::{
    planner::{self, Plan},
    protocol::{epoch, Command, Operation},
    schema,
    sheets::{batch_body, Credential, Pacer, RowChange, Snapshot, Tab},
    shift,
};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
const SECRET: &str = "synthetic-fixture-key-never-used-live-2026";
fn snapshot() -> Snapshot {
    let tabs = schema::expected()
        .into_iter()
        .enumerate()
        .map(|(i, (name, h))| {
            (
                name,
                Tab {
                    sheet_id: i as i64,
                    rows: vec![h],
                },
            )
        })
        .collect();
    Snapshot { tabs }
}
fn put(s: &mut Snapshot, tab: &str, row: Vec<String>) {
    s.tabs.get_mut(tab).unwrap().rows.push(row);
}
fn account(id: &str, discord: &str, role: &str, permission: &str) -> Vec<String> {
    [
        id,
        discord,
        "Synthetic Name",
        "",
        "School",
        "Course",
        "Takumi",
        role,
        "TRUE",
        "",
        "",
        "29160",
        "2026-12-14",
        "ACTIVE",
        "2026-12-14T00:00:00Z",
        "2026-12-14T00:00:00Z",
        permission,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}
fn active_shift(s: &mut Snapshot) {
    put(s, "Interns", account("INT-fixture", "123", "INTERN", ""));
    put(
        s,
        "Shift Events",
        [
            "SEV-fixture",
            "SHF-fixture",
            "INT-fixture",
            "2026-12-23",
            "TIME_IN",
            "2026-12-23T07:00:00Z",
            "WORKING",
            "DISCORD",
            "start-fixture",
            "",
            "2026-12-23T07:00:00Z",
            "2026-12-23T15:00:00+08:00",
            "",
            shift::V2,
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    );
}
fn command(
    op: Operation,
    actor: &str,
    discord: Option<&str>,
    scope: &str,
    now: &str,
    payload: Value,
) -> Command {
    let mut c = Command {
        version: "v1".into(),
        command_id: "CMD-fixture-00000001".into(),
        idempotency_key: format!("fixture-{}", uuid::Uuid::new_v4()),
        namespace: "staging-writer".into(),
        operation_type: op,
        target_scope: scope.into(),
        actor_user_id: actor.into(),
        actor_discord_user_id: discord.map(str::to_owned),
        issued_at: now.into(),
        expires_at: "2026-12-24T00:00:00Z".into(),
        payload,
        payload_sha256: String::new(),
        signature: String::new(),
    };
    c.sign(SECRET).unwrap();
    c
}
fn plan(s: &Snapshot, c: &Command) -> anyhow::Result<Plan> {
    planner::plan(s, c, SECRET, epoch(&c.issued_at).unwrap())
}
fn apply(s: &mut Snapshot, p: &Plan) {
    for c in &p.changes {
        match c {
            RowChange::Append { tab, row } => put(s, tab, row.clone()),
            RowChange::Replace {
                tab,
                row_index,
                row,
            } => s.tabs.get_mut(tab).unwrap().rows[*row_index] = row.clone(),
        }
    }
}
fn shift_cmd(op: Operation, time: &str) -> Command {
    command(
        op,
        "INT-fixture",
        Some("123"),
        "intern:INT-fixture",
        time,
        json!({}),
    )
}
#[test]
fn shift_break_eligibility_and_replay() {
    let mut s = snapshot();
    active_shift(&mut s);
    assert!(plan(
        &s,
        &shift_cmd(Operation::ShiftBreak1Out, "2026-12-23T07:59:59Z")
    )
    .is_err());
    assert!(plan(
        &s,
        &shift_cmd(Operation::ShiftBreak2Out, "2026-12-23T08:00:00Z")
    )
    .is_err());
    assert!(plan(
        &s,
        &shift_cmd(Operation::ShiftLunchBreakOut, "2026-12-23T09:59:59Z")
    )
    .is_err());
    let c = shift_cmd(Operation::ShiftBreak1Out, "2026-12-23T08:00:00Z");
    let p = plan(&s, &c).unwrap();
    assert_eq!(p.status, 201);
    assert_eq!(p.data["snapshot"]["state"], "ON_BREAK");
    assert_eq!(
        batch_body(&s, &p.changes).unwrap()["requests"][0]["appendCells"]["rows"][0]["values"][4]
            ["userEnteredValue"]["stringValue"],
        "BREAK_1_OUT"
    );
    apply(&mut s, &p);
    assert!(plan(&s, &c).unwrap().changes.is_empty());
    let p = plan(
        &s,
        &shift_cmd(Operation::ShiftBreakIn, "2026-12-23T08:16:00Z"),
    )
    .unwrap();
    assert_eq!(p.data["snapshot"]["breaks"]["b2ConsumedSeconds"], 60);
    apply(&mut s, &p);
    assert!(plan(
        &s,
        &shift_cmd(Operation::ShiftBreak2Out, "2026-12-23T08:17:00Z")
    )
    .is_ok());
}
#[test]
fn pause_resume_and_foreign_scope() {
    let mut s = snapshot();
    active_shift(&mut s);
    let p = plan(
        &s,
        &shift_cmd(Operation::ShiftPause, "2026-12-23T08:00:00Z"),
    )
    .unwrap();
    apply(&mut s, &p);
    assert!(plan(
        &s,
        &shift_cmd(Operation::ShiftBreak1Out, "2026-12-23T08:30:00Z")
    )
    .is_err());
    let p = plan(
        &s,
        &shift_cmd(Operation::ShiftResume, "2026-12-23T09:00:00Z"),
    )
    .unwrap();
    assert_eq!(p.data["snapshot"]["pausedSeconds"], 3600);
    let mut c = shift_cmd(Operation::ShiftResume, "2026-12-23T09:00:00Z");
    c.target_scope = "intern:foreign".into();
    c.sign(SECRET).unwrap();
    assert!(plan(&s, &c).is_err());
}
#[test]
fn registration_system_dedupe_review_and_audit() {
    let mut s = snapshot();
    put(
        &mut s,
        "Interns",
        account("REV-fixture", "999", "INTERN", "ONBOARDING_REVIEW"),
    );
    let c = command(
        Operation::CreateRegistrationRequest,
        "SYSTEM-ONBOARDING",
        Some("123"),
        "registration:discord:123",
        "2026-12-23T08:00:00Z",
        json!({"discordUserId":"123","discordUsername":"fixture","guildNickname":"=formula","guildId":"111","matchedRoleIds":["222"]}),
    );
    let p = plan(&s, &c).unwrap();
    assert_eq!(p.status, 201);
    let id = p.data["request"]["requestId"].as_str().unwrap().to_owned();
    apply(&mut s, &p);
    assert!(plan(&s, &c).unwrap().changes.is_empty());
    assert_eq!(
        s.tab("Registration Requests").unwrap().rows[1][3],
        "'=formula"
    );
    let scope = format!("registration:{id}");
    let notify = command(
        Operation::MarkRegistrationNotified,
        "SYSTEM-ONBOARDING",
        None,
        &scope,
        "2026-12-23T08:01:00Z",
        json!({"requestId":id,"discordMessageId":"333","discordChannelId":"444"}),
    );
    let p = plan(&s, &notify).unwrap();
    apply(&mut s, &p);
    assert!(plan(&s, &notify).unwrap().changes.is_empty());
    let review = command(
        Operation::ReviewRegistrationRequest,
        "REV-fixture",
        Some("999"),
        &scope,
        "2026-12-23T08:02:00Z",
        json!({"requestId":id,"decision":"APPROVED"}),
    );
    let p = plan(&s, &review).unwrap();
    assert_eq!(p.changes.len(), 2);
    assert_eq!(
        batch_body(&s, &p.changes).unwrap()["requests"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    apply(&mut s, &p);
    assert!(plan(&s, &review).unwrap().changes.is_empty());
    let denied = command(
        Operation::ReviewRegistrationRequest,
        "REV-fixture",
        Some("999"),
        &scope,
        "2026-12-23T08:03:00Z",
        json!({"requestId":id,"decision":"DENIED"}),
    );
    assert!(plan(&s, &denied).is_err());
}
#[test]
fn unknown_executor_and_expiry_refuse_before_mutation() {
    let mut s = snapshot();
    active_shift(&mut s);
    assert!(plan(&s, &shift_cmd(Operation::TimeOut, "2026-12-23T08:00:00Z")).is_err());
    let c = shift_cmd(Operation::ShiftPause, "2026-12-23T08:00:00Z");
    assert!(planner::plan(&s, &c, SECRET, epoch(&c.expires_at).unwrap() + 1).is_err());
    assert!(planner::plan(&s, &c, "invalid-secret", epoch(&c.issued_at).unwrap()).is_err());
}
#[test]
fn batch_cannot_touch_headers_or_wrong_width_and_uses_string_values() {
    let s = snapshot();
    let width = schema::expected()["Holidays"].len();
    let mut row = vec![String::new(); width];
    row[1] = "=1+1".into();
    let p = batch_body(
        &s,
        &[RowChange::Append {
            tab: "Holidays".into(),
            row: row.clone(),
        }],
    )
    .unwrap();
    assert_eq!(
        p["requests"][0]["appendCells"]["rows"][0]["values"][1]["userEnteredValue"]["stringValue"],
        "=1+1"
    );
    assert!(batch_body(
        &s,
        &[RowChange::Replace {
            tab: "Holidays".into(),
            row_index: 0,
            row: row.clone()
        }]
    )
    .is_err());
    assert!(batch_body(
        &s,
        &[RowChange::Append {
            tab: "Holidays".into(),
            row: vec!["x".into()]
        }]
    )
    .is_err());
    assert!(Credential::new("fixture@invalid.example".into(), "not a key").is_err());
}
#[tokio::test]
async fn quota_pacer_has_independent_read_write_budgets() {
    let p = Pacer::default();
    for _ in 0..54 {
        p.take(false, Instant::now() + Duration::from_secs(1))
            .await
            .unwrap();
    }
    assert!(p
        .take(false, Instant::now() + Duration::from_secs(1))
        .await
        .is_err());
    p.take(true, Instant::now() + Duration::from_secs(1))
        .await
        .unwrap();
}

#[test]
fn correction_submission_validates_ownership_and_replay() {
    let mut s = snapshot();
    active_shift(&mut s);
    put(
        &mut s,
        "Attendance Sessions",
        [
            "SES-fixture",
            "INT-fixture",
            "2026-12-23",
            "2026-12-23T07:00:00Z",
            "2026-12-23T08:00:00Z",
            "60",
            "DISCORD",
            "COMPLETED",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    );
    let c = command(
        Operation::SubmitCorrection,
        "INT-fixture",
        Some("123"),
        "intern:INT-fixture",
        "2026-12-23T10:00:00Z",
        json!({"attendanceDate":"2026-12-23","requestType":"REMARK_UPDATE","targetSessionId":"SES-fixture","reason":"Synthetic reviewed remark"}),
    );
    let p = plan(&s, &c).unwrap();
    assert_eq!(p.data["request"]["status"], "PENDING");
    apply(&mut s, &p);
    assert!(plan(&s, &c).unwrap().changes.is_empty());
    let mut foreign = c.clone();
    foreign.idempotency_key = "new-idempotency".into();
    foreign.payload["targetSessionId"] = json!("foreign");
    foreign.sign(SECRET).unwrap();
    assert!(plan(&s, &foreign).is_err());
    let mut mismatch = c.clone();
    mismatch.payload["reason"] = json!("Different synthetic remark");
    mismatch.sign(SECRET).unwrap();
    assert!(plan(&s, &mismatch).is_err());
}

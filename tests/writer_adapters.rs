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

#[test]
fn full_time_in_out_overnight_and_replay_with_real_derived_rows() {
    let mut s = snapshot();
    put(
        &mut s,
        "Interns",
        account("INT-fixture", "123", "INTERN", ""),
    );
    let start = shift_cmd(Operation::TimeIn, "2026-12-23T12:45:00Z");
    let first = plan(&s, &start).unwrap();
    assert_eq!(first.changes.len(), 2);
    assert_eq!(
        first.data["shift"]["officialTimeInTimestamp"],
        "2026-12-23T21:00:00+08:00"
    );
    apply(&mut s, &first);
    assert!(plan(&s, &shift_cmd(Operation::TimeIn, "2026-12-23T13:00:00Z")).is_err());
    assert!(plan(&s, &start).unwrap().changes.is_empty());
    let lb = plan(
        &s,
        &shift_cmd(Operation::ShiftLunchBreakOut, "2026-12-23T16:00:00Z"),
    )
    .unwrap();
    apply(&mut s, &lb);
    let back = plan(
        &s,
        &shift_cmd(Operation::ShiftBreakIn, "2026-12-23T17:00:00Z"),
    )
    .unwrap();
    apply(&mut s, &back);
    let mut out = shift_cmd(Operation::TimeOut, "2026-12-23T22:00:00Z");
    out.sign(SECRET).unwrap();
    let p = plan(&s, &out).unwrap();
    assert_eq!(p.data["shift"]["isOvernight"], true);
    assert_eq!(p.data["progress"]["totalCreditedMinutes"], 480);
    assert_eq!(p.data["progress"]["completionPercent"], 1.6);
    assert_eq!(p.data["dailySummaries"][0]["attendanceDate"], "2026-12-23");
    assert_eq!(p.data["dailySummaries"][0]["breakDeductionMinutes"], 60);
    assert!(batch_body(&s, &p.changes).is_ok());
    apply(&mut s, &p);
    assert_eq!(s.tab("Attendance Sessions").unwrap().rows.len(), 2);
    assert_eq!(plan(&s, &out).unwrap().data["idempotentReplay"], true);
    assert!(plan(&s, &shift_cmd(Operation::TimeOut, "2026-12-23T22:01:00Z")).is_err());
    assert_eq!(
        hiraiya_tokimori::writer::protocol::canonical(&json!(1.6)).unwrap(),
        "1.6"
    );
}
#[test]
fn non_working_shift_stays_pending_and_not_credited() {
    let mut s = snapshot();
    put(
        &mut s,
        "Interns",
        account("INT-fixture", "123", "INTERN", ""),
    );
    put(
        &mut s,
        "Holidays",
        ["2026-12-23", "Fixture Holiday", "OFF", "", "", ""]
            .into_iter()
            .map(str::to_owned)
            .collect(),
    );
    let p = plan(&s, &shift_cmd(Operation::TimeIn, "2026-12-23T07:00:00Z")).unwrap();
    apply(&mut s, &p);
    let p = plan(&s, &shift_cmd(Operation::TimeOut, "2026-12-23T15:00:00Z")).unwrap();
    assert_eq!(p.data["session"]["status"], "PENDING_APPROVAL");
    assert_eq!(p.data["progress"]["totalCreditedMinutes"], 0);
    assert_eq!(p.data["dailySummaries"][0]["pendingSessionCount"], 1);
}
fn assigned(s: &mut Snapshot) {
    let mut intern = account("INT-fixture", "123", "INTERN", "");
    intern[9] = "SUP-fixture".into();
    put(s, "Interns", intern);
    put(
        s,
        "Interns",
        account("SUP-fixture", "234", "SUPERVISOR", ""),
    );
    put(s, "Interns", account("ADM-fixture", "345", "ADMIN", ""));
}
fn sup(op: Operation, payload: Value) -> Command {
    command(
        op,
        "SUP-fixture",
        None,
        "intern:INT-fixture",
        "2026-12-23T17:00:00Z",
        payload,
    )
}
#[test]
fn supervisor_add_edit_and_review_with_audit() {
    let mut s = snapshot();
    assigned(&mut s);
    let c = sup(
        Operation::SupervisorAddSession,
        json!({"internId":"INT-fixture","actionType":"ADD_SESSION","attendanceDate":"2026-12-23","startTimestamp":"2026-12-23T01:00:00Z","endTimestamp":"2026-12-23T10:00:00Z","reason":"Synthetic manual adjustment"}),
    );
    let p = plan(&s, &c).unwrap();
    assert_eq!(p.status, 201);
    assert_eq!(p.data["progress"]["totalCreditedMinutes"], 480);
    let id = p.data["session"]["sessionId"].as_str().unwrap().to_owned();
    apply(&mut s, &p);
    assert!(plan(&s, &c).unwrap().data["idempotentReplay"] == true);
    let edit = sup(
        Operation::SupervisorEditSession,
        json!({"internId":"INT-fixture","actionType":"EDIT_SESSION","targetSessionId":id,"endTimestamp":"2026-12-23T09:00:00Z","reason":"Synthetic verified shorter session"}),
    );
    let p = plan(&s, &edit).unwrap();
    assert_eq!(p.data["progress"]["totalCreditedMinutes"], 420);
    apply(&mut s, &p);
    let c = command(
        Operation::SubmitCorrection,
        "INT-fixture",
        Some("123"),
        "intern:INT-fixture",
        "2026-12-23T16:00:00Z",
        json!({"attendanceDate":"2026-12-23","targetSessionId":id,"requestType":"REMARK_UPDATE","reason":"Synthetic correction request"}),
    );
    let p = plan(&s, &c).unwrap();
    let rid = p.data["request"]["requestId"].as_str().unwrap().to_owned();
    apply(&mut s, &p);
    let c = sup(
        Operation::ReviewCorrection,
        json!({"requestId":rid,"decision":"APPROVED","reviewNotes":"Verified remarks"}),
    );
    let p = plan(&s, &c).unwrap();
    assert_eq!(p.data["request"]["status"], "APPROVED");
    assert_eq!(
        p.data["adjustment"]["session"]["remarks"],
        "Verified remarks"
    );
    apply(&mut s, &p);
    assert_eq!(s.tab("Adjustment Logs").unwrap().rows.len(), 4);
    assert!(plan(&s, &c).unwrap().changes.is_empty());
    let denied = sup(
        Operation::ReviewCorrection,
        json!({"requestId":rid,"decision":"REJECTED","reviewNotes":"Conflicting review"}),
    );
    assert!(plan(&s, &denied).is_err());
}
fn admin_cmd(op: Operation, scope: &str, payload: Value) -> Command {
    command(
        op,
        "ADM-fixture",
        None,
        scope,
        "2026-12-23T17:00:00Z",
        payload,
    )
}
fn new_profile() -> Value {
    json!({"internId":"NEW-fixture","discordUserId":"444","fullName":"Synthetic Intern","school":"School","course":"Course","team":"Takumi","role":"INTERN","canEditAttendance":false,"permissions":[],"supervisorId":"SUP-fixture","requiredMinutes":29160,"startDate":"2026-12-23","status":"ACTIVE","email":""})
}
#[test]
fn admin_create_update_optimistic_revision_and_privacy() {
    let mut s = snapshot();
    assigned(&mut s);
    let c = admin_cmd(Operation::AdminCreateUser, "tab:interns", new_profile());
    let p = plan(&s, &c).unwrap();
    assert_eq!(p.changes.len(), 3);
    assert_eq!(p.data["user"]["role"], "INTERN");
    let rev = p.data["userRevision"].clone();
    apply(&mut s, &p);
    assert_eq!(plan(&s, &c).unwrap().data["idempotentReplay"], true);
    let mut p = new_profile();
    p["status"] = json!("INACTIVE");
    p["expectedRevision"] = rev;
    let c = admin_cmd(Operation::AdminUpdateUser, "tab:interns", p.clone());
    let plan1 = plan(&s, &c).unwrap();
    apply(&mut s, &plan1);
    p["fullName"] = json!("Another Name");
    assert!(plan(&s, &admin_cmd(Operation::AdminUpdateUser, "tab:interns", p)).is_err());
    let audit =
        serde_json::from_str::<Value>(&s.tab("Admin Audit Logs").unwrap().rows[1][8]).unwrap();
    assert!(audit.get("email").is_none());
    assert!(audit.get("discordUserId").is_none());
    assert_eq!(
        s.tab("Interns").unwrap().rows.last().unwrap()[13],
        "INACTIVE"
    );
}
#[test]
fn admin_holiday_replace_and_replay() {
    use sha2::{Digest, Sha256};
    let mut s = snapshot();
    assigned(&mut s);
    let empty = hex::encode(Sha256::digest(b"[]"))[..24].to_owned();
    let c = admin_cmd(
        Operation::AdminUpdateHolidays,
        "global:holidays",
        json!({"expectedCalendarVersion":empty,"holidays":[{"holidayDate":"2026-12-25","name":"Christmas","type":"OFF"}]}),
    );
    let p = plan(&s, &c).unwrap();
    let version = p.data["calendarVersion"].clone();
    apply(&mut s, &p);
    assert!(plan(&s, &c).unwrap().changes.is_empty());
    let remove = admin_cmd(
        Operation::AdminUpdateHolidays,
        "global:holidays",
        json!({"expectedCalendarVersion":version,"holidays":[]}),
    );
    let p = plan(&s, &remove).unwrap();
    apply(&mut s, &p);
    assert!(s.tab("Holidays").unwrap().rows[1]
        .iter()
        .all(String::is_empty));
}
#[test]
fn approved_registration_activation_never_grants_admin() {
    let mut s = snapshot();
    assigned(&mut s);
    let c = command(
        Operation::CreateRegistrationRequest,
        "SYSTEM-ONBOARDING",
        Some("444"),
        "registration:discord:444",
        "2026-12-23T08:00:00Z",
        json!({"discordUserId":"444","discordUsername":"fixture","guildNickname":"fixture","guildId":"111","matchedRoleIds":["222"]}),
    );
    let p = plan(&s, &c).unwrap();
    let id = p.data["request"]["requestId"].as_str().unwrap().to_owned();
    apply(&mut s, &p);
    let scope = format!("registration:{id}");
    let c = admin_cmd(
        Operation::ReviewRegistrationRequest,
        &scope,
        json!({"requestId":id,"decision":"APPROVED"}),
    );
    let p = plan(&s, &c).unwrap();
    apply(&mut s, &p);
    let mut v = new_profile();
    v["requestId"] = json!(id);
    v["role"] = json!("ADMIN");
    v["canEditAttendance"] = json!(true);
    let c = admin_cmd(Operation::ActivateApprovedIntern, &scope, v);
    let p = plan(&s, &c).unwrap();
    assert_eq!(p.data["user"]["role"], "INTERN");
    assert_eq!(p.data["user"]["canEditAttendance"], false);
    apply(&mut s, &p);
    assert_eq!(s.tab("Interns").unwrap().rows.len(), 5);
    let p = plan(&s, &c).unwrap();
    assert_eq!(p.changes.len(), 1);
}

#[test]
fn worker_durable_replay_and_ambiguous_global_quarantine() {
    use hiraiya_tokimori::writer::{
        journal::Journal,
        protocol::State,
        worker::{execute_offline, MemoryStorage},
    };
    let dir =
        std::env::temp_dir().join(format!("tokimori-worker-fixture-{}", uuid::Uuid::new_v4()));
    let mut s = snapshot();
    put(
        &mut s,
        "Interns",
        account("INT-fixture", "123", "INTERN", ""),
    );
    let mut storage = MemoryStorage {
        snapshot: s,
        writes: 0,
        fail_after_commit: false,
    };
    let mut journal = Journal::open(&dir).unwrap();
    let c = shift_cmd(Operation::TimeIn, "2026-12-23T07:00:00Z");
    let now = epoch(&c.issued_at).unwrap();
    let r = execute_offline(&mut journal, &mut storage, &c, SECRET, now).unwrap();
    assert_eq!(r.state, State::Succeeded);
    r.verify(SECRET, "staging-writer").unwrap();
    assert_eq!(storage.writes, 1);
    drop(journal);
    let mut journal = Journal::open(&dir).unwrap();
    let mut retry = c.clone();
    retry.command_id = "CMD-retry-0000000001".into();
    retry.sign(SECRET).unwrap();
    let r = execute_offline(&mut journal, &mut storage, &retry, SECRET, now).unwrap();
    assert_eq!(r.state, State::Succeeded);
    assert_eq!(r.command_id, retry.command_id);
    assert_eq!(storage.writes, 1);
    storage.fail_after_commit = true;
    let out = shift_cmd(Operation::TimeOut, "2026-12-23T08:00:00Z");
    let now = epoch(&out.issued_at).unwrap();
    let r = execute_offline(&mut journal, &mut storage, &out, SECRET, now).unwrap();
    assert_eq!(r.state, State::Ambiguous);
    assert_eq!(storage.writes, 2);
    let r = execute_offline(&mut journal, &mut storage, &out, SECRET, now).unwrap();
    assert_eq!(r.state, State::Ambiguous);
    assert_eq!(storage.writes, 2);
    drop(journal);
    let mut journal = Journal::open(&dir).unwrap();
    let another = shift_cmd(Operation::TimeIn, "2026-12-23T08:01:00Z");
    let r = execute_offline(
        &mut journal,
        &mut storage,
        &another,
        SECRET,
        epoch(&another.issued_at).unwrap(),
    )
    .unwrap();
    assert_eq!(r.status_code, 503);
    assert_eq!(storage.writes, 2);
    drop(journal);
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn offline_worker_simultaneous_cohort_model_20_25_30_serial() {
    use hiraiya_tokimori::writer::{
        journal::Journal,
        protocol::State,
        worker::{execute_offline, MemoryStorage},
    };
    for n in [20, 25, 30] {
        let dir =
            std::env::temp_dir().join(format!("tokimori-cohort-fixture-{}", uuid::Uuid::new_v4()));
        let mut journal = Journal::open(&dir).unwrap();
        let mut s = snapshot();
        for i in 0..n {
            put(
                &mut s,
                "Interns",
                account(&format!("INT-{i}"), &format!("{}", 1000 + i), "INTERN", ""),
            );
        }
        let mut storage = MemoryStorage {
            snapshot: s,
            writes: 0,
            fail_after_commit: false,
        };
        for i in 0..n {
            let id = format!("INT-{i}");
            let c = command(
                Operation::TimeIn,
                &id,
                None,
                &format!("intern:{id}"),
                "2026-12-23T07:00:00Z",
                json!({}),
            );
            let r = execute_offline(
                &mut journal,
                &mut storage,
                &c,
                SECRET,
                epoch(&c.issued_at).unwrap(),
            )
            .unwrap();
            assert_eq!(r.state, State::Succeeded);
        }
        assert_eq!(
            storage
                .snapshot
                .tab("Attendance Sessions")
                .unwrap()
                .rows
                .len(),
            n + 1
        );
        assert_eq!(
            storage.snapshot.tab("Shift Events").unwrap().rows.len(),
            n + 1
        );
        assert_eq!(storage.writes, n as u64);
        drop(journal);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

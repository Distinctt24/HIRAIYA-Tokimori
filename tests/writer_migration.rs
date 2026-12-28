use hiraiya_tokimori::writer::{
    journal::{Journal, Record},
    protocol::{self, Command, SignedResult, State},
    queue::{self, Keys},
    schema, shift,
};
use serde_json::{json, Value};
fn protocol_fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/writer/protocol-parity.json")).unwrap()
}
fn shift_fixtures() -> Vec<Value> {
    serde_json::from_str(include_str!("fixtures/writer/shift-parity.json")).unwrap()
}
#[test]
fn signed_command_matches_real_typescript_vector() {
    let f = protocol_fixture();
    let c: Command = serde_json::from_value(f["command"].clone()).unwrap();
    assert_eq!(c.operation_type.wire(), "SHIFT_BREAK_1_OUT");
    c.verify(f["secret"].as_str().unwrap(), "staging-writer")
        .unwrap();
    assert!(!c.expired(protocol::epoch(&c.expires_at).unwrap()).unwrap());
    assert!(c
        .expired(protocol::epoch(&c.expires_at).unwrap() + 1)
        .unwrap());
}
#[test]
fn signed_result_matches_real_typescript_vector() {
    let f = protocol_fixture();
    let mut r: SignedResult = serde_json::from_value(f["result"].clone()).unwrap();
    let expected = r.signature.clone();
    r.verify(f["secret"].as_str().unwrap(), "staging-writer")
        .unwrap();
    r.sign(f["secret"].as_str().unwrap()).unwrap();
    assert_eq!(r.signature, expected);
    r.status_code = 200;
    assert!(r
        .verify(f["secret"].as_str().unwrap(), "staging-writer")
        .is_err());
}
#[test]
fn payload_tamper_namespace_and_unsafe_numbers_rejected() {
    let f = protocol_fixture();
    let mut c: Command = serde_json::from_value(f["command"].clone()).unwrap();
    let s = f["secret"].as_str().unwrap();
    assert!(c.verify(s, "production").is_err());
    c.payload["z"] = json!(999);
    assert!(c.verify(s, "staging-writer").is_err());
    assert!(protocol::canonical(&json!(1.25)).is_err());
    assert!(protocol::canonical(&json!(9007199254740992u64)).is_err());
    assert_eq!(
        protocol::canonical(&json!({"😀":1,"\u{e000}":2})).unwrap(),
        "{\"😀\":1,\"\u{e000}\":2}"
    );
}
#[test]
fn upstream_shift_snapshots_match_every_field() {
    for fixture in shift_fixtures() {
        let actual = shift::reconstruct(
            fixture["events"].as_array().unwrap(),
            fixture["now"].as_str().unwrap(),
            fixture["requiresSupervisorApproval"].as_bool().unwrap(),
        )
        .unwrap()
        .unwrap();
        let expected = &fixture["expected"];
        for (key, val) in expected.as_object().unwrap() {
            assert_eq!(&actual[key], val, "case {} field {key}", fixture["name"]);
        }
        assert_eq!(actual, *expected, "case {}", fixture["name"]);
    }
}
#[test]
fn rounded_minute_inclusive_and_midnight() {
    assert_eq!(
        shift::round("2026-12-23T15:15:59.999+08:00").unwrap().1,
        "2026-12-23T15:00:00+08:00"
    );
    assert_eq!(
        shift::round("2026-12-23T15:16:00+08:00").unwrap().1,
        "2026-12-23T15:30:00+08:00"
    );
    assert_eq!(
        shift::round("2026-12-23T23:45:00+08:00").unwrap().1,
        "2026-12-24T00:00:00+08:00"
    );
    assert_eq!(
        shift::round("2026-12-31T23:59:59.999+08:00").unwrap().1,
        "2027-01-01T00:00:00+08:00"
    );
}
#[test]
fn corrupt_history_and_invalid_shift_transitions_fail_closed() {
    let mut f = shift_fixtures().remove(0);
    f["events"][0]["resultingState"] = json!("ON_BREAK");
    assert!(shift::reconstruct(
        f["events"].as_array().unwrap(),
        f["now"].as_str().unwrap(),
        false
    )
    .is_err());
    assert_eq!(shift::next_state("ON_BREAK", "SESSION_PAUSE"), None);
    assert_eq!(shift::next_state("PAUSED", "BREAK_1_OUT"), None);
    assert_eq!(shift::next_state("CLOSED", "TIME_OUT"), None);
}
#[test]
fn schema_has_ten_tabs_and_v21_columns() {
    let mut tabs = schema::expected();
    assert_eq!(tabs.len(), 10);
    assert_eq!(
        &tabs["Shift Events"][11..],
        ["official_timestamp", "break_type", "policy_version"]
    );
    assert_eq!(tabs["Interns"][16], "permissions");
    schema::validate(&tabs).unwrap();
    tabs.get_mut("Shift Events").unwrap().swap(11, 12);
    assert!(schema::validate(&tabs).is_err());
    tabs.remove("Shift Events");
    assert!(schema::validate(&tabs).is_err());
}
#[test]
fn redis_keys_and_decode_match_v1_contract() {
    let f = protocol_fixture();
    let k = Keys::new("staging-writer").unwrap();
    assert_eq!(k.stream(), "staging-writer:write:stream");
    assert_eq!(k.lease(), "staging-writer:writer:lease");
    assert_eq!(
        k.result("CMD-fixture-00000001").unwrap(),
        "staging-writer:write:result:CMD-fixture-00000001"
    );
    assert!(k.result("../x").is_err());
    assert!(Keys::new("bad namespace").is_err());
    let stream = json!([["123-0", ["envelope", f["command"].to_string()]]]);
    let entries = queue::decode_entries(&stream).unwrap();
    assert_eq!(entries[0].id, "123-0");
    entries[0]
        .command
        .verify(f["secret"].as_str().unwrap(), "staging-writer")
        .unwrap();
    assert!(queue::decode_entries(&json!([[
        "123-0",
        [
            "envelope",
            f["command"].to_string(),
            "envelope",
            f["command"].to_string()
        ]
    ]]))
    .is_err());
}
#[test]
fn budget_backoff_cannot_admit_90_second_command() {
    let now = protocol::epoch("2026-12-23T08:00:00Z").unwrap();
    assert_eq!(queue::poll_delay(now, None, false).unwrap(), 10000);
    assert_eq!(
        queue::poll_delay(now - 12 * 3600000, None, false).unwrap(),
        30000
    );
    assert_eq!(
        queue::poll_delay(now, Some(now - 1000), false).unwrap(),
        2000
    );
    assert_eq!(queue::poll_delay(now, None, true).unwrap(), 120000);
    assert!(!queue::admitting(now + 90000, now, 120000));
    assert!(queue::admitting(now + 90000, now, 30000));
}
fn record(c: &Command) -> Record {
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
        updated_at: c.issued_at.clone(),
        status_code: 202,
        result_data: None,
        error_code: None,
        error_message: None,
    }
}
#[test]
fn local_lock_and_crash_record_survive_reopen() {
    let f = protocol_fixture();
    let c: Command = serde_json::from_value(f["command"].clone()).unwrap();
    let dir = std::env::temp_dir().join(format!(
        "tokimori-rust-writer-fixture-{}",
        uuid::Uuid::new_v4()
    ));
    let mut r = record(&c);
    {
        let mut j = Journal::open(&dir).unwrap();
        assert!(Journal::open(&dir).is_err());
        j.upsert(r.clone()).unwrap();
        r.state = State::Claimed;
        j.upsert(r.clone()).unwrap();
        r.state = State::Executing;
        j.upsert(r.clone()).unwrap();
        assert!(j.quarantined(&r.scope_key));
    }
    {
        let mut j = Journal::open(&dir).unwrap();
        assert_eq!(j.get(&r.idempotency_key).unwrap().state, State::Executing);
        let mut bad = r.clone();
        bad.payload_sha256 = "different".into();
        bad.state = State::Succeeded;
        assert!(j.upsert(bad).is_err());
        r.state = State::Ambiguous;
        j.upsert(r.clone()).unwrap();
        assert!(j.quarantined(&r.scope_key));
        r.state = State::Succeeded;
        assert!(j.upsert(r.clone()).is_err());
    }
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn synthetic_20_25_30_projection_cohorts_not_live_throughput() {
    let sample = shift_fixtures()
        .into_iter()
        .find(|f| f["name"] == "overnight")
        .unwrap();
    for n in [20, 25, 30] {
        let mut outputs = std::collections::HashSet::new();
        for i in 0..n {
            let mut events = sample["events"].as_array().unwrap().clone();
            for e in &mut events {
                e["shiftId"] = json!(format!("SHIFT-fixture-{i}"));
                e["internId"] = json!(format!("INT-fixture-{i}"));
            }
            let result = shift::reconstruct(&events, sample["now"].as_str().unwrap(), false)
                .unwrap()
                .unwrap();
            assert_eq!(result["creditedMinutes"], 480);
            assert!(outputs.insert(result["internId"].as_str().unwrap().to_owned()));
        }
        assert_eq!(outputs.len(), n);
    }
}
#[test]
fn cli_refuses_live_start() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hiraiya-writer"))
        .arg("--run")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Live writer not implemented"));
}
#[test]
fn all_twenty_operations_have_exact_wire_names() {
    use protocol::Operation::*;
    let ops = [
        TimeIn,
        TimeOut,
        ShiftBreakOut,
        ShiftLunchBreakOut,
        ShiftBreak1Out,
        ShiftBreak2Out,
        ShiftBreakIn,
        ShiftPause,
        ShiftResume,
        SubmitCorrection,
        ReviewCorrection,
        SupervisorAddSession,
        SupervisorEditSession,
        AdminCreateUser,
        AdminUpdateUser,
        AdminUpdateHolidays,
        CreateRegistrationRequest,
        ReviewRegistrationRequest,
        MarkRegistrationNotified,
        ActivateApprovedIntern,
    ];
    for op in ops {
        let json = serde_json::to_value(op).unwrap();
        assert_eq!(json, op.wire());
        assert_eq!(
            serde_json::from_value::<protocol::Operation>(json).unwrap(),
            op
        );
    }
}
#[test]
fn role_and_onboarding_predicates_fail_closed() {
    use hiraiya_tokimori::writer::authorization::{authorize_account, Account, Role};
    use protocol::Operation::*;
    let mut a = Account {
        id: "INT-fixture".into(),
        discord_id: "123".into(),
        role: Role::Intern,
        active: true,
        can_edit_attendance: false,
        onboarding_review: false,
        supervisor_id: None,
    };
    assert!(authorize_account(TimeIn, &a, Some(&a), None).is_ok());
    assert!(authorize_account(AdminCreateUser, &a, None, None).is_err());
    assert!(authorize_account(ReviewRegistrationRequest, &a, None, Some("456")).is_err());
    a.onboarding_review = true;
    assert!(authorize_account(ReviewRegistrationRequest, &a, None, Some("456")).is_ok());
    assert!(authorize_account(ReviewRegistrationRequest, &a, None, Some("123")).is_err());
    assert!(authorize_account(MarkRegistrationNotified, &a, None, None).is_err());
    a.active = false;
    assert!(authorize_account(TimeIn, &a, Some(&a), None).is_err());
    let mut supervisor = a.clone();
    supervisor.active = true;
    supervisor.role = Role::Supervisor;
    supervisor.id = "SUP-fixture".into();
    supervisor.can_edit_attendance = true;
    assert!(authorize_account(SupervisorAddSession, &supervisor, Some(&a), None).is_err());
    a.supervisor_id = Some(supervisor.id.clone());
    assert!(authorize_account(SupervisorAddSession, &supervisor, Some(&a), None).is_ok());
    supervisor.can_edit_attendance = false;
    assert!(authorize_account(SupervisorAddSession, &supervisor, Some(&a), None).is_err());
}

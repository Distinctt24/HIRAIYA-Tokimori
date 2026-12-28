use hiraiya_tokimori::{
    api::{decode, Reply},
    config::origin,
    contracts::{canonical, canonical_query, safe_command_id, shift_event, sign},
    formatters,
    handlers::correction_body,
    panel,
};
use serde_json::json;
use url::Url;

#[test]
fn canonical_and_sign_match_typescript_fixture() {
    let u = Url::parse("https://example.org/api/bot/time-in?z=x+y&a=2&a=1").unwrap();
    let c = canonical(
        "POST",
        &u,
        "1798000000",
        "abcdef0123456789",
        Some("discord:42"),
        br#"{"discordUserId":"123"}"#,
    );
    assert_eq!(c,"v1\nPOST\n/api/bot/time-in\na=1&a=2&z=x%20y\n1798000000\nabcdef0123456789\ndiscord:42\n91a8d35960a0f30691e5e39dde8db4a45faf1f4a433b8b041a1cf6be24e10364");
    assert_eq!(
        sign("fixture-test-key-only", &c),
        "dd93c66defdb577bee5b820ce5ddb901ff148370970f57f698d917fcb9122b4c"
    );
}
#[test]
fn query_js_encoding() {
    let u = Url::parse("https://example.org/?q=a+b&k=%21%27%28%29%2A%7E&k=%C3%A9&empty=").unwrap();
    assert_eq!(canonical_query(&u), "empty=&k=!'()*~&k=%C3%A9&q=a%20b");
}
#[test]
fn https_and_loopback_only() {
    assert!(origin("https://example.com").is_ok());
    assert!(origin("http://localhost:3000").is_ok());
    for u in [
        "http://example.com",
        "https://user:pass@example.com",
        "https://example.com/api",
        "https://example.com?x=1",
        "https://example.com#p",
        "file:///tmp/x",
    ] {
        assert!(origin(u).is_err(), "{u}")
    }
}
#[test]
fn panel_has_eleven_actions_and_no_mentions() {
    let p = panel::attendance(&Url::parse("https://example.org").unwrap());
    let rows = p["components"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    let buttons: Vec<_> = rows
        .iter()
        .flat_map(|r| r["components"].as_array().unwrap())
        .collect();
    assert_eq!(buttons.len(), 11);
    assert_eq!(buttons.iter().filter(|b| b["style"] == 5).count(), 1);
    assert_eq!(
        buttons.last().unwrap()["url"],
        "https://example.org/intern/dtr"
    );
    assert_eq!(p["allowed_mentions"]["parse"], json!([]));
    assert!(buttons
        .iter()
        .any(|b| b["custom_id"] == "hiraiya:v1:attendance:break_2_out"));
}
#[test]
fn all_shift_events_and_legacy_id() {
    for (action, expected) in [
        ("break_out", "BREAK_OUT"),
        ("lunch_break_out", "LUNCH_BREAK_OUT"),
        ("break_1_out", "BREAK_1_OUT"),
        ("break_2_out", "BREAK_2_OUT"),
        ("break_in", "BREAK_IN"),
        ("session_pause", "SESSION_PAUSE"),
        ("session_resume", "SESSION_RESUME"),
    ] {
        assert_eq!(shift_event(action), Some(expected))
    }
    assert_eq!(shift_event("admin"), None)
}
#[test]
fn pending_is_never_success() {
    let r = decode(
        202,
        json!({"ok":true,"data":{"commandId":"CMD-12345678","state":"QUEUED","statusUrl":"https://untrusted.example"}}),
    );
    assert_eq!(
        r,
        Reply::Pending {
            command: Some("CMD-12345678".into()),
            state: "QUEUED".into()
        }
    );
    assert_eq!(
        formatters::response("time_in", r)["title"],
        "Pending confirmation"
    );
}
#[test]
fn malformed_and_forbidden_responses_not_confirmed() {
    assert!(matches!(
        decode(200, json!({"ok":true,"data":null})),
        Reply::Failed { .. }
    ));
    assert!(matches!(
        decode(
            403,
            json!({"ok":false,"error":{"code":"FORBIDDEN","message":"denied"}})
        ),
        Reply::Failed { status: 403, .. }
    ));
    assert!(matches!(
        decode(202, json!({"ok":true,"data":{"state":"QUEUED"}})),
        Reply::Pending { command: None, .. }
    ));
}
#[test]
fn validate_command_id() {
    assert!(safe_command_id("CMD-abcdef12-345"));
    assert!(!safe_command_id("CMD-../../api"));
    assert!(!safe_command_id("CMD-a"));
}
fn modal(date: &str, kind: &str, times: &str) -> serde_json::Value {
    json!([{"components":[{"custom_id":"attendance_date","value":date}]},{"components":[{"custom_id":"request_type","value":kind}]},{"components":[{"custom_id":"target_session_id","value":"SES-1"}]},{"components":[{"custom_id":"proposed_times","value":times}]},{"components":[{"custom_id":"reason","value":"Verified correction request"}]}])
}
#[test]
fn correction_mappings() {
    let b = correction_body(123, &modal("2026-12-23", "ADD_MISSING", "09:00 - 18:00")).unwrap();
    assert_eq!(b["targetSessionId"], json!(null));
    assert_eq!(b["requestType"], "ADD_MISSING_SESSION");
    assert_eq!(b["proposedStartTimestamp"], "2026-12-23T09:00:00+08:00");
    let b = correction_body(123, &modal("2026-12-23", "MISSING_OUT", "18:00")).unwrap();
    assert_eq!(b["proposedStartTimestamp"], json!(null));
    assert_eq!(b["proposedEndTimestamp"], "2026-12-23T18:00:00+08:00");
    assert!(correction_body(123, &modal("2026-02-30", "EDIT_TIME", "09:00 - 18:00")).is_err());
    assert!(correction_body(123, &modal("2026-12-23", "EDIT_TIME", "35:00 - 18:00")).is_err());
}
#[test]
fn approved_registration_card_no_legal_name() {
    let v = json!({"requestId":"REG-1234","discordUserId":"123","guildNickname":"Fixture","fullName":"Not included"});
    let card = panel::registration(&v).unwrap();
    assert!(!card.to_string().contains("Not included"));
    assert!(card.to_string().contains("hiraiya:v1:reg_approve:REG-1234"));
    assert!(!panel::registration(&json!({"requestId":"invalid/route"})).is_some());
}
#[test]
fn old_panel_must_be_bot_owned() {
    let p = json!({"author":{"id":"42"},"embeds":[{"title":panel::LEGACY_TITLE}]});
    assert!(panel::matches_panel(&p, 42));
    assert!(!panel::matches_panel(&p, 43));
}

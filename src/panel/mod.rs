use crate::{
    contracts::{APPROVE, DENY, MODAL, PREFIX},
    discord::mentions,
};
use serde_json::{json, Value};
use url::Url;

pub const TITLE: &str = "Tokimori · 時守 — HIRAIYA Intern Attendance";
pub const LEGACY_TITLE: &str = "HIRAIYA · Intern Attendance Tracker";
fn button(action: &str, label: &str, style: u8) -> Value {
    json!({"type":2,"style":style,"label":label,"custom_id":format!("{PREFIX}{action}")})
}
fn row(components: Vec<Value>) -> Value {
    json!({"type":1,"components":components})
}
pub fn attendance(origin: &Url) -> Value {
    let dtr = origin.join("/intern/dtr").expect("valid configured origin");
    json!({"allowed_mentions":mentions(),
      "embeds":[{"title":TITLE,"color":0x354d5c,
        "description":"**Testing Environment — not an official internship record.**\n\n**Asia/Manila (UTC+8)** · 8 hours active work from official rounded Time In. Actual and official timestamps are preserved.\n**B1 (15m)** unlocks after 1h active work; **B2 (15m)** after B1 is exhausted; **LB (30m)** after 3h work. Unused allowance stays available. LB → B1 → B2 → excess; short breaks never consume lunch. Pause freezes active work; midnight does not reset the shift. All attendance confirmations are private. Policies remain subject to management approval.",
        "footer":{"text":"Tokimori · 時守 (Keeper of Time) · HIRAIYA Team Takumi"}}],
      "components":[row(vec![button("time_in","Time In",3),button("time_out","Time Out",4),button("my_progress","My Progress",2)]),
        row(vec![button("lunch_break_out","LB · 30m",1),button("break_1_out","B1 · 15m",1),button("break_2_out","B2 · 15m",1),button("break_in","Break In",3)]),
        row(vec![button("session_pause","Session Pause",2),button("session_resume","Session Resume",1)]),
        row(vec![button("request_correction","Request Correction",2),json!({"type":2,"style":5,"label":"My DTR","url":dtr.as_str()})])]})
}
pub fn matches_panel(v: &Value, app: u64) -> bool {
    if v["author"]["id"].as_str() != Some(&app.to_string()) {
        return false;
    }
    v["embeds"].as_array().is_some_and(|a| {
        a.iter()
            .any(|e| matches!(e["title"].as_str(), Some(TITLE | LEGACY_TITLE)))
    }) || v["components"].as_array().is_some_and(|a| {
        a.iter().any(|r| {
            r["components"].as_array().is_some_and(|c| {
                c.iter()
                    .any(|b| b["custom_id"].as_str() == Some("hiraiya:v1:attendance:time_in"))
            })
        })
    })
}
fn input(
    id: &str,
    label: &str,
    style: u8,
    required: bool,
    min: usize,
    max: usize,
    placeholder: &str,
) -> Value {
    row(vec![
        json!({"type":4,"custom_id":id,"label":label,"style":style,"required":required,"min_length":min,"max_length":max,"placeholder":placeholder}),
    ])
}
pub fn correction_modal() -> Value {
    json!({"title":"Request Attendance Correction","custom_id":MODAL,"components":[
      input("attendance_date","Attendance Date (YYYY-MM-DD)",1,true,10,10,"2027-01-18"),
      input("request_type","Type (EDIT_TIME / ADD_MISSING / MISSING_OUT)",1,true,4,32,"REMARK_UPDATE"),
      input("target_session_id","Session ID (Optional)",1,false,0,64,"SES-..."),
      input("proposed_times","Proposed Times (Manila, Optional)",1,false,0,32,"08:00 - 17:00"),
      input("reason","Reason (Min 10 characters)",2,true,10,500,"Explain what needs supervisor review.")
    ]})
}
pub fn valid_request_id(s: &str) -> bool {
    (4..=100 - APPROVE.len().max(DENY.len())).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn short(s: &str) -> String {
    s.chars().take(200).collect()
}
pub fn registration(v: &Value) -> Option<Value> {
    let id = v["requestId"].as_str()?;
    if !valid_request_id(id) {
        return None;
    }
    let nickname = v["guildNickname"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| v["discordUsername"].as_str())
        .unwrap_or("Guild member");
    Some(
        json!({"allowed_mentions":mentions(),"embeds":[{"title":"New Intern Registration Request","color":0xf47721,
        "description":"An eligible HIRAIYA member is awaiting onboarding review. Approval records the review; a verified Admin profile is still required before activation.",
        "fields":[{"name":"Request ID","value":id,"inline":true},{"name":"Server Nickname","value":short(nickname),"inline":true},
          {"name":"Discord User ID","value":v["discordUserId"].as_str().unwrap_or("Unknown"),"inline":true}],
        "footer":{"text":"Tokimori · HIRAIYA Onboarding · Authorized Reviewers Only"}}],
      "components":[row(vec![json!({"type":2,"style":3,"label":"Approve","custom_id":format!("{APPROVE}{id}")}),json!({"type":2,"style":4,"label":"Deny","custom_id":format!("{DENY}{id}")})])]}),
    )
}
pub fn registration_matches(v: &Value, app: u64, id: &str) -> bool {
    v["author"]["id"].as_str() == Some(&app.to_string())
        && v["components"].as_array().is_some_and(|rows| {
            rows.iter().any(|r| {
                r["components"].as_array().is_some_and(|buttons| {
                    buttons
                        .iter()
                        .any(|b| b["custom_id"].as_str() == Some(&format!("{APPROVE}{id}")))
                })
            })
        })
}

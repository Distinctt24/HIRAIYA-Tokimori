//! Render returned server fields only; unknown values remain unknown, never compute official credit.
use crate::api::Reply;
use serde_json::{json, Value};

fn strval(v: &Value) -> String {
    match v {
        Value::String(s) if !s.is_empty() => s.chars().take(700).collect(),
        Value::Number(n) => n.to_string(),
        _ => "—".into(),
    }
}
fn first(values: &[&Value]) -> String {
    values
        .iter()
        .find_map(|v| v.as_str().filter(|s| !s.is_empty()))
        .map(str::to_owned)
        .unwrap_or_else(|| "—".into())
}
fn seconds(v: &Value) -> String {
    v.as_u64()
        .map(|n| format!("{:02}:{:02}:{:02}", n / 3600, n % 3600 / 60, n % 60))
        .unwrap_or("—".into())
}
fn hours(v: &Value) -> String {
    v.as_f64()
        .map(|n| format!("{:.2} h", n / 60.0))
        .unwrap_or("—".into())
}
fn field(name: &str, value: String) -> Value {
    json!({"name":name,"value":value.chars().take(1000).collect::<String>(),"inline":true})
}
pub fn notice(title: &str, description: &str) -> Value {
    json!({"title":title,"description":description,"color":0x354d5c,"footer":{"text":"Tokimori · 時守 · HIRAIYA Private Confirmation"}})
}
fn shift_fields(s: &Value, fields: &mut Vec<Value>) {
    if !s.is_object() {
        return;
    }
    let b = &s["breaks"];
    fields.extend([
        field("Shift state", strval(&s["state"])),
        field("Active work", seconds(&s["activeWorkSeconds"])),
        field("Remaining work", seconds(&s["remainingWorkSeconds"])),
        field(
            "Estimated completion",
            strval(&s["expectedCompletionTimestamp"]),
        ),
        field("LB remaining", seconds(&b["lbRemainingSeconds"])),
        field("B1 remaining", seconds(&b["b1RemainingSeconds"])),
        field("B2 remaining", seconds(&b["b2RemainingSeconds"])),
        field(
            "LB / B1 / B2 consumed",
            format!(
                "{} / {} / {}",
                seconds(&b["lbConsumedSeconds"]),
                seconds(&b["b1ConsumedSeconds"]),
                seconds(&b["b2ConsumedSeconds"])
            ),
        ),
        field("Excess break", seconds(&s["excessBreakSeconds"])),
        field("Paused duration", seconds(&s["pausedSeconds"])),
        field("Credited work (server)", hours(&s["creditedMinutes"])),
    ]);
}
pub fn response(action: &str, r: Reply) -> Value {
    match r {
      Reply::Pending{command,state}=>notice("Pending confirmation",&format!("{action} has not been confirmed as persisted. State: {state}. Operation: {}. Do not submit a duplicate; check My Progress or My DTR.",command.as_deref().unwrap_or("unavailable"))),
      Reply::Failed{code,message,..}=>notice("Request not confirmed",&format!("{code}: {message}")),
      Reply::Confirmed(v)=>{
        let mut fields=vec![];
        let (title,desc)=match action{
          "time_in"|"time_out"=>{
            let s=&v["session"];let sh=&v["shift"];
            if !s.is_object(){return notice("Confirmation unavailable","Unexpected attendance response. Check My Progress before retrying.");}
            fields.extend([
                field("Session ID",strval(&s["sessionId"])),
                field("Attendance date",first(&[&sh["attributionDate"],&s["attendanceDate"]])),
                field("Actual Time In",first(&[&sh["timeInTimestamp"],&s["originalStartTimestamp"],&s["startTimestamp"]])),
                field("Official Time In",first(&[&sh["officialTimeInTimestamp"],&s["startTimestamp"]])),
                field("Status",strval(&s["status"])),
            ]);
            if action=="time_out"{
                fields.extend([field("Actual Time Out",first(&[&sh["timeOutTimestamp"],&s["originalEndTimestamp"],&s["endTimestamp"]])),field("Official Time Out",first(&[&sh["officialTimeOutTimestamp"],&s["endTimestamp"]])),field("Legacy duration (minutes)",strval(&s["durationMinutes"]))]);
            }
            if action == "time_out" && !sh.is_object() {
                if let Some(day) = v["dailySummaries"].as_array().and_then(|days| days.iter().find(|d| d["attendanceDate"] == s["attendanceDate"])) {
                    fields.extend([field("Daily rendered",hours(&day["totalRenderedMinutes"])),field("Daily break",hours(&day["breakDeductionMinutes"])),field("Daily credited",hours(&day["creditedMinutes"]))]);
                }
            }
            shift_fields(sh,&mut fields);
            let desc=if v["requiresSupervisorApproval"]==true||s["status"]=="PENDING_APPROVAL" {"Pending supervisor approval; not yet included in credited work."}else if sh["awaitingOfficialStart"]==true {"Recorded. Active countdown starts at the official rounded Time In."}else{"Authoritative operation confirmed."};
            (if action=="time_in"{"Time In Recorded"}else{"Time Out Recorded"},desc)
          },
          "my_progress"=>{
            let p=&v["progress"];
            if !v["internId"].is_string(){return notice("Progress unavailable","Unexpected server response.");}
            if p.is_object(){fields.extend([
              field("Required hours",hours(&p["requiredMinutes"])),field("Credited hours",hours(&p["totalCreditedMinutes"])),
              field("Remaining hours",hours(&p["remainingMinutes"])),field("Completion",p["completionPercent"].as_f64().map(|n|format!("{n:.1}%")).unwrap_or("—".into())),
              field("Projected completion",strval(&p["projectedCompletionDate"])),field("Flagged sessions",strval(&p["flaggedSessionsCount"])),
            ]);}
            fields.push(field("Active since",strval(&v["activeSession"]["startTimestamp"])));
            shift_fields(&v["openShift"],&mut fields);
            ("My Internship Progress",if p.is_null() {"No completed attendance summaries recorded yet."}else{"Authoritative attendance overview."})
          },
          "correction"|"review"=>{
            let req=&v["request"]; if !req.is_object(){return notice("Confirmation unavailable","Unexpected response. Check the web portal before retrying.")}
            fields.extend([field("Request ID",strval(&req["requestId"])),field("Status",strval(&req["status"])),field("Reviewed by",strval(&req["reviewedBy"]))]);
            (if action=="review"{"Registration Review Recorded"}else{"Correction Request Recorded"},if action=="review"{"A separate verified profile activation is still required."}else{"Your request is subject to supervisor review."})
          },
          _=>{
            if !v["snapshot"].is_object()||!v["event"].is_object(){return notice("Confirmation unavailable","Unexpected shift response. Check My Progress.");}
            fields.push(field("Event",strval(&v["event"]["eventType"])));
            fields.push(field("Event time",strval(&v["event"]["eventTimestamp"])));
            shift_fields(&v["snapshot"],&mut fields);
            ("Shift Event Recorded","Authoritative operation confirmed.")
          }
        };
        let mut embed=notice(title,desc);embed["fields"]=json!(fields);embed["color"]=json!(0x1f7a4c);embed
      }
    }
}

use crate::{
    api::Api,
    config::Config,
    contracts::{self, APPROVE, DENY, MODAL, PREFIX},
    discord::{mentions, Discord},
    formatters, panel,
};
use anyhow::{bail, Result};
use chrono::{NaiveDate, NaiveTime};
use serde_json::{json, Value};
use serenity::all::{Context, EventHandler, Interaction, Ready};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

type GateMap = Arc<Mutex<HashMap<(u64, String), (bool, Instant)>>>;
#[derive(Clone)]
pub struct Handler {
    pub config: Config,
    pub api: Api,
    pub discord: Discord,
    gate: GateMap,
}
struct Permit {
    gate: GateMap,
    key: (u64, String),
}
impl Drop for Permit {
    fn drop(&mut self) {
        if let Ok(mut m) = self.gate.lock() {
            m.insert(self.key.clone(), (false, Instant::now()));
        }
    }
}
impl Handler {
    pub fn new(config: Config, api: Api, discord: Discord) -> Self {
        Self {
            config,
            api,
            discord,
            gate: Default::default(),
        }
    }
    fn acquire(&self, user: u64, action: &str) -> Option<Permit> {
        let mut m = self.gate.lock().ok()?;
        m.retain(|_, (busy, t)| *busy || t.elapsed() < Duration::from_secs(3));
        let key = (user, action.into());
        if m.contains_key(&key) {
            return None;
        }
        m.insert(key.clone(), (true, Instant::now()));
        Some(Permit {
            gate: self.gate.clone(),
            key,
        })
    }
    async fn immediate(&self, id: u64, token: &str, title: &str, message: &str) -> Result<()> {
        self.discord.callback(id,token,4,json!({"flags":64,"embeds":[formatters::notice(title,message)],"allowed_mentions":mentions()})).await
    }
    pub async fn handle(&self, interaction: Interaction) -> Result<()> {
        let (id, token, user, guild, channel, custom, modal) = match interaction {
            Interaction::Component(c) => (
                c.id.get(),
                c.token,
                c.user.id.get(),
                c.guild_id.map(|x| x.get()),
                c.channel_id.get(),
                c.data.custom_id,
                None,
            ),
            Interaction::Modal(m) => {
                // Model serializes Discord text input component rows; use only known IDs.
                let data = serde_json::to_value(&m.data.components).unwrap_or(Value::Null);
                (
                    m.id.get(),
                    m.token,
                    m.user.id.get(),
                    m.guild_id.map(|x| x.get()),
                    m.channel_id.get(),
                    m.data.custom_id,
                    Some(data),
                )
            }
            _ => return Ok(()),
        };
        let review = custom
            .strip_prefix(APPROVE)
            .map(|s| (s, "APPROVED"))
            .or_else(|| custom.strip_prefix(DENY).map(|s| (s, "DENIED")));
        let action = custom.strip_prefix(PREFIX).filter(|a| {
            matches!(
                *a,
                "time_in" | "time_out" | "my_progress" | "request_correction"
            ) || contracts::shift_event(a).is_some()
        });
        if review.is_none() && action.is_none() && custom != MODAL {
            return Ok(());
        }
        let allowed = guild == Some(self.config.guild_id)
            && if review.is_some() {
                self.config.approval_channel == Some(channel)
            } else {
                channel == self.config.attendance_channel
            };
        if !allowed {
            return self
                .immediate(
                    id,
                    &token,
                    "Forbidden",
                    "Use the configured HIRAIYA attendance or approval channel.",
                )
                .await;
        }
        let Some(_permit) = self.acquire(user, &custom) else {
            return self
                .immediate(
                    id,
                    &token,
                    "Please wait",
                    "This action is already being processed or was just submitted.",
                )
                .await;
        };
        if action == Some("request_correction") && modal.is_none() {
            return self
                .discord
                .callback(id, &token, 9, panel::correction_modal())
                .await;
        }
        let prepared = if let Some((req, decision)) = review {
            if modal.is_some() || !panel::valid_request_id(req) {
                Err(anyhow::anyhow!("Invalid registration request ID."))
            } else {
                Ok((
                    "review",
                    "/api/bot/registrations".to_owned(),
                    Some(
                        json!({"action":"REVIEW_DECISION","requestId":req,"reviewerDiscordUserId":user.to_string(),"decision":decision}),
                    ),
                ))
            }
        } else if custom == MODAL {
            match modal {
                Some(rows) => correction_body(user, &rows)
                    .map(|body| ("correction", "/api/bot/corrections".into(), Some(body))),
                None => Err(anyhow::anyhow!("Expected correction modal.")),
            }
        } else if let (Some(action), None) = (action, modal) {
            match action {
                "time_in" => Ok((
                    action,
                    "/api/bot/time-in".into(),
                    Some(json!({"discordUserId":user.to_string()})),
                )),
                "time_out" => Ok((
                    action,
                    "/api/bot/time-out".into(),
                    Some(json!({"discordUserId":user.to_string()})),
                )),
                "my_progress" => Ok((
                    action,
                    format!("/api/bot/progress?discordUserId={user}"),
                    None,
                )),
                _ => contracts::shift_event(action)
                    .map(|ev| {
                        (
                            action,
                            "/api/bot/shift-event".into(),
                            Some(json!({"discordUserId":user.to_string(),"eventType":ev})),
                        )
                    })
                    .ok_or_else(|| anyhow::anyhow!("Unknown action.")),
            }
        } else {
            Err(anyhow::anyhow!("Invalid interaction type."))
        };
        let (label, path, body) = match prepared {
            Ok(v) => v,
            Err(e) => {
                return self
                    .immediate(id, &token, "Invalid request", &e.to_string())
                    .await
            }
        };
        // Acknowledge privately before making a potentially slow API call. If Discord acknowledgement fails, do not dispatch a mutation.
        self.discord
            .callback(id, &token, 5, json!({"flags":64}))
            .await?;
        let reply = match body {
            Some(body) => self.api.post(&path, body, &format!("discord:{id}")).await,
            None => self.api.get(&path).await,
        };
        let reply = self.api.settle(reply, user).await;
        self.discord
            .edit_reply(
                self.config.app_id,
                &token,
                formatters::response(label, reply),
            )
            .await
    }
}
#[serenity::async_trait]
impl EventHandler for Handler {
    async fn ready(&self, _ctx: Context, ready: Ready) {
        tracing::info!(bot_id=%ready.user.id,"Tokimori connected");
    }
    async fn interaction_create(&self, _ctx: Context, interaction: Interaction) {
        if self.handle(interaction).await.is_err() {
            tracing::warn!("Interaction could not be completed; inspect Discord permissions and service health.");
        }
    }
}
fn find_input<'a>(v: &'a Value, id: &str) -> Option<&'a str> {
    if v["custom_id"].as_str() == Some(id) {
        return v["value"].as_str();
    }
    if let Some(a) = v.as_array() {
        return a.iter().find_map(|v| find_input(v, id));
    }
    v["components"]
        .as_array()
        .and_then(|a| a.iter().find_map(|v| find_input(v, id)))
}
pub fn correction_body(user: u64, rows: &Value) -> Result<Value> {
    let field = |name| find_input(rows, name).unwrap_or("").trim();
    let date = field("attendance_date");
    if date.len() != 10 || NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() {
        bail!("Use a valid attendance date YYYY-MM-DD.")
    }
    let kind = match field("request_type").to_ascii_uppercase().as_str() {
        "EDIT_TIME" | "EDIT" => "EDIT_TIME",
        "ADD_MISSING_SESSION" | "ADD_MISSING" | "MISSING_SESSION" => "ADD_MISSING_SESSION",
        "RESOLVE_MISSING_OUT" | "MISSING_OUT" => "RESOLVE_MISSING_OUT",
        "REMARK_UPDATE" | "REMARK" => "REMARK_UPDATE",
        _ => bail!("Use EDIT_TIME, ADD_MISSING_SESSION, RESOLVE_MISSING_OUT or REMARK_UPDATE."),
    };
    let target = field("target_session_id");
    if target.chars().count() > 64 {
        bail!("Session ID must contain at most 64 characters.")
    }
    let reason = field("reason");
    if !(10..=500).contains(&reason.chars().count()) {
        bail!("Reason must contain 10 to 500 characters.")
    }
    let times = field("proposed_times");
    let parse_time = |x: &str| -> Result<String> {
        let t = x.trim();
        if t.len() != 5 || NaiveTime::parse_from_str(t, "%H:%M").is_err() {
            bail!("Use 24-hour HH:MM times, using Manila time.")
        }
        Ok(format!("{date}T{t}:00+08:00"))
    };
    let (start, end) = if kind == "REMARK_UPDATE" || times.is_empty() {
        (None, None)
    } else if kind == "RESOLVE_MISSING_OUT" && !times.contains('-') {
        (None, Some(parse_time(times)?))
    } else {
        let Some((a, b)) = times.split_once('-') else {
            bail!("Use HH:MM - HH:MM (Manila).")
        };
        let a = parse_time(a)?;
        let b = parse_time(b)?;
        (
            if kind == "RESOLVE_MISSING_OUT" {
                None
            } else {
                Some(a)
            },
            Some(b),
        )
    };
    Ok(
        json!({"discordUserId":user.to_string(),"targetSessionId":if target.is_empty()||kind=="ADD_MISSING_SESSION"{None}else{Some(target)},
      "attendanceDate":date,"requestType":kind,"proposedStartTimestamp":start,"proposedEndTimestamp":end,"reason":reason}),
    )
}

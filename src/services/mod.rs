//! Registration notifications: at-least-once with bounded best-effort deduplication.
//! Single sequential polling loop; no duplicate sends on known ack failures.
use crate::{
    api::{Api, Reply},
    config::Config,
    discord::Discord,
    panel,
};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

pub async fn run_poller(c: Config, api: Api, discord: Discord) {
    let Some(channel) = c.approval_channel else {
        return;
    };
    let mut delivered: HashMap<String, String> = HashMap::new();
    loop {
        if let Reply::Confirmed(v) = api.get("/api/bot/registrations").await {
            if let Some(queue) = v["queued"].as_array() {
                let current: HashSet<_> = queue
                    .iter()
                    .filter_map(|r| r["requestId"].as_str())
                    .collect();
                delivered.retain(|id, _| current.contains(id.as_str()));
                if !queue.is_empty() {
                    // Fail closed when recent history cannot be read; do not blindly post duplicates.
                    if let Ok(history) = discord
                        .get(&format!("/channels/{channel}/messages?limit=50"))
                        .await
                    {
                        if let Some(messages) = history.as_array() {
                            for req in queue {
                                let Some(id) = req["requestId"]
                                    .as_str()
                                    .filter(|s| panel::valid_request_id(s))
                                else {
                                    continue;
                                };
                                if req["guildId"].as_str() != Some(&c.guild_id.to_string()) {
                                    continue;
                                }
                                let message = if let Some(existing) = delivered.get(id) {
                                    Some(existing.clone())
                                } else if let Some(m) = messages
                                    .iter()
                                    .find(|m| panel::registration_matches(m, c.app_id, id))
                                {
                                    m["id"].as_str().map(str::to_owned)
                                } else if let Some(payload) = panel::registration(req) {
                                    discord
                                        .send(channel, payload)
                                        .await
                                        .ok()
                                        .and_then(|m| m["id"].as_str().map(str::to_owned))
                                } else {
                                    None
                                };
                                if let Some(message) = message {
                                    delivered.insert(id.into(), message.clone());
                                    if !matches!(api.post("/api/bot/registrations",json!({"action":"MARK_NOTIFIED","requestId":id,"discordMessageId":message,"discordChannelId":channel.to_string()}),&format!("notify:{id}")).await,Reply::Confirmed(_)){
                                        tracing::warn!("Notification acknowledgement pending; will reuse known message next poll.");
                                    }
                                }
                            }
                        }
                    } else {
                        tracing::warn!(
                            "Approval channel history unavailable; notification poll skipped."
                        );
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

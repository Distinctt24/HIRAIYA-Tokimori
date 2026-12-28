//! Explicit panel CLI. Default dry-run; use --apply only on the authorized test channel.
use anyhow::{bail, Result};
use hiraiya_tokimori::{config::Config, discord::Discord, panel};
use reqwest::Method;
use serde_json::Value;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.iter().any(|s| s != "--apply" && s != "--dry-run")
        || args.iter().any(|s| s == "--apply") && args.iter().any(|s| s == "--dry-run")
    {
        bail!("use --dry-run or --apply")
    }
    let apply = args.iter().any(|s| s == "--apply");
    let c = Config::load()?;
    let discord = Discord::new(&c.token)?;
    discord.verify_identity(c.app_id).await?;
    discord.channel(c.attendance_channel, c.guild_id).await?;
    let base = format!("/channels/{}", c.attendance_channel);
    let mut found = None;
    if let Some(id) = c.panel_message {
        // Fail closed if explicit ID cannot be verified; operator can clear a deleted ID.
        let message = discord.get(&format!("{base}/messages/{id}")).await?;
        if !panel::matches_panel(&message, c.app_id) {
            bail!("Configured panel message is not the expected bot-owned panel.")
        }
        found = Some(id.to_string());
    }
    if found.is_none() {
        let pins = match discord.get(&format!("{base}/messages/pins?limit=50")).await {
            Ok(v) => {
                if v["has_more"] == true {
                    bail!("More pinned messages exist; configure the exact panel message ID.")
                }
                let items = v["items"]
                    .as_array()
                    .ok_or_else(|| anyhow::anyhow!("Unexpected pinned response"))?;
                Value::Array(items.iter().map(|item| item["message"].clone()).collect())
            }
            Err(_) => discord.get(&format!("{base}/pins")).await?,
        };
        let history = discord.get(&format!("{base}/messages?limit=50")).await?;
        let mut matches: Vec<String> = Vec::new();
        for v in [pins, history] {
            let rows = v
                .as_array()
                .ok_or_else(|| anyhow::anyhow!("Unexpected Discord message response"))?;
            for message in rows {
                if panel::matches_panel(message, c.app_id) {
                    if let Some(id) = message["id"].as_str().filter(|s| s.parse::<u64>().is_ok()) {
                        if !matches.contains(&id.to_owned()) {
                            matches.push(id.to_owned());
                        }
                    }
                }
            }
        }
        if matches.len() > 1 {
            bail!("Multiple bot-owned panels found. Configure the intended message ID before proceeding.")
        }
        found = matches.pop();
    }
    if !apply {
        println!(
            "DRY RUN: {}",
            found
                .map(|id| format!("would update existing panel {id}"))
                .unwrap_or("would create panel".into())
        );
        return Ok(());
    }
    let payload = panel::attendance(&c.app_origin);
    let response: Value = match found {
        Some(id) => {
            discord
                .request(
                    Method::PATCH,
                    &format!("{base}/messages/{id}"),
                    Some(payload),
                    true,
                )
                .await?
        }
        None => discord.send(c.attendance_channel, payload).await?,
    };
    println!(
        "Panel deployed. Record DISCORD_ATTENDANCE_PANEL_MESSAGE_ID={}",
        response["id"].as_str().unwrap_or("unknown")
    );
    Ok(())
}

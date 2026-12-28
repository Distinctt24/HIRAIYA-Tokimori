use anyhow::{Context, Result};
use hiraiya_tokimori::{api::Api, config::Config, discord::Discord, handlers::Handler, services};
use serenity::{all::GatewayIntents, Client};
use tracing_subscriber::EnvFilter;

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        if let Ok(mut term) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! {_ = tokio::signal::ctrl_c()=>{},_ = term.recv()=>{}}
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
#[tokio::main]
async fn main() -> Result<()> {
    let config = Config::load()?;
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(format!(
            "warn,hiraiya_tokimori={}",
            config.log_level
        )))
        .init();
    // Verify scoped channels without posting any messages. A wrong token or guild fails closed.
    let discord = Discord::new(&config.token)?;
    discord.verify_identity(config.app_id).await?;
    discord
        .channel(config.attendance_channel, config.guild_id)
        .await?;
    if let Some(channel) = config.approval_channel {
        discord.channel(channel, config.guild_id).await?;
    }
    let api = Api::new(&config)?;
    let handler = Handler::new(config.clone(), api.clone(), discord.clone());
    let mut client = Client::builder(&config.token, GatewayIntents::GUILDS)
        .event_handler(handler)
        .await
        .map_err(|_| anyhow::anyhow!("Discord client initialization failed"))?;
    let shards = client.shard_manager.clone();
    let poll = tokio::spawn(services::run_poller(config, api, discord));
    let result = tokio::select! {
        r=client.start()=>r.map_err(|_|anyhow::anyhow!("Discord gateway stopped unexpectedly")),
        _=shutdown_signal()=>{shards.shutdown_all().await;Ok(())}
    };
    poll.abort();
    result.context("Tokimori stopped")
}

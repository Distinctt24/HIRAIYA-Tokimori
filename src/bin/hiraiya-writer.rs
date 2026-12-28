//! Offline migration executable. Live mode is intentionally unavailable.
use anyhow::{bail, Result};
use hiraiya_tokimori::writer::{self, shift};
use serde_json::Value;
use std::io::Read;
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice(){
        [arg] if arg=="--status"=>{
            println!("Rust writer migration checkpoint; live writes disabled; upstream {}",writer::UPSTREAM_COMMIT);
            Ok(())
        },
        [arg] if arg=="--offline-project"=>{
            let mut input=String::new();std::io::stdin().take(1_048_577).read_to_string(&mut input)?;
            if input.len()>1_048_576{bail!("fixture too large")}
            let fixture:Value=serde_json::from_str(&input)?;
            let events=fixture["events"].as_array().ok_or_else(||anyhow::anyhow!("missing events"))?;
            let now=fixture["now"].as_str().ok_or_else(||anyhow::anyhow!("missing now"))?;
            let approval=fixture["requiresSupervisorApproval"].as_bool().unwrap_or(false);
            println!("{}",serde_json::to_string_pretty(&shift::reconstruct(events,now,approval)?)?);
            Ok(())
        },
        _=>bail!("Live writer not implemented or approved. No credentials loaded, no network calls made, no lease acquired. Use --status or --offline-project with synthetic JSON."),
    }
}

//! Schema v2.1 strict header validation; no spreadsheet access or migration.
use anyhow::{ensure, Result};
use std::collections::BTreeMap;
pub fn expected() -> BTreeMap<String, Vec<String>> {
    serde_json::from_str(include_str!("../../tests/fixtures/writer/schema-v2.1.json"))
        .expect("static schema")
}
pub fn validate(tabs: &BTreeMap<String, Vec<String>>) -> Result<()> {
    for (name, headers) in expected() {
        let actual = tabs
            .get(&name)
            .ok_or_else(|| anyhow::anyhow!("missing required tab: {name}"))?;
        ensure!(*actual == headers, "header mismatch: {name}");
    }
    Ok(())
}

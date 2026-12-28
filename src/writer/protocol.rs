//! Wire-compatible v1 signed envelopes, separate from Discord HTTP HMAC.
use anyhow::{bail, ensure, Result};
use chrono::DateTime;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Operation {
    TimeIn,
    TimeOut,
    ShiftBreakOut,
    ShiftLunchBreakOut,
    #[serde(rename = "SHIFT_BREAK_1_OUT")]
    ShiftBreak1Out,
    #[serde(rename = "SHIFT_BREAK_2_OUT")]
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
}
impl Operation {
    pub fn wire(self) -> &'static str {
        match self {
            Self::TimeIn => "TIME_IN",
            Self::TimeOut => "TIME_OUT",
            Self::ShiftBreakOut => "SHIFT_BREAK_OUT",
            Self::ShiftLunchBreakOut => "SHIFT_LUNCH_BREAK_OUT",
            Self::ShiftBreak1Out => "SHIFT_BREAK_1_OUT",
            Self::ShiftBreak2Out => "SHIFT_BREAK_2_OUT",
            Self::ShiftBreakIn => "SHIFT_BREAK_IN",
            Self::ShiftPause => "SHIFT_PAUSE",
            Self::ShiftResume => "SHIFT_RESUME",
            Self::SubmitCorrection => "SUBMIT_CORRECTION",
            Self::ReviewCorrection => "REVIEW_CORRECTION",
            Self::SupervisorAddSession => "SUPERVISOR_ADD_SESSION",
            Self::SupervisorEditSession => "SUPERVISOR_EDIT_SESSION",
            Self::AdminCreateUser => "ADMIN_CREATE_USER",
            Self::AdminUpdateUser => "ADMIN_UPDATE_USER",
            Self::AdminUpdateHolidays => "ADMIN_UPDATE_HOLIDAYS",
            Self::CreateRegistrationRequest => "CREATE_REGISTRATION_REQUEST",
            Self::ReviewRegistrationRequest => "REVIEW_REGISTRATION_REQUEST",
            Self::MarkRegistrationNotified => "MARK_REGISTRATION_NOTIFIED",
            Self::ActivateApprovedIntern => "ACTIVATE_APPROVED_INTERN",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    Queued,
    Claimed,
    Executing,
    Succeeded,
    Failed,
    Expired,
    Ambiguous,
}
impl State {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Queued => "QUEUED",
            Self::Claimed => "CLAIMED",
            Self::Executing => "EXECUTING",
            Self::Succeeded => "SUCCEEDED",
            Self::Failed => "FAILED",
            Self::Expired => "EXPIRED",
            Self::Ambiguous => "AMBIGUOUS",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Command {
    pub version: String,
    pub command_id: String,
    pub idempotency_key: String,
    pub namespace: String,
    pub operation_type: Operation,
    pub target_scope: String,
    pub actor_user_id: String,
    pub actor_discord_user_id: Option<String>,
    pub issued_at: String,
    pub expires_at: String,
    pub payload: Value,
    pub payload_sha256: String,
    pub signature: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedResult {
    pub version: String,
    pub command_id: String,
    pub idempotency_key: String,
    pub namespace: String,
    pub actor_user_id: String,
    pub operation_type: Operation,
    pub state: State,
    pub status_code: u16,
    pub result_data: Option<Value>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub updated_at: String,
    pub signature: String,
}
/// Canonicalize JSON exactly for supported integer payloads. Fractional numbers and
/// integers outside JS safe range are explicitly rejected, not silently re-signed.
pub fn canonical(value: &Value) -> Result<String> {
    Ok(match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            let mut result = Vec::new();
            for key in keys {
                result.push(format!(
                    "{}:{}",
                    serde_json::to_string(key)?,
                    canonical(&map[key])?
                ));
            }
            format!("{{{}}}", result.join(","))
        }
        Value::Array(list) => format!(
            "[{}]",
            list.iter()
                .map(canonical)
                .collect::<Result<Vec<_>>>()?
                .join(",")
        ),
        Value::Number(n) => {
            let i = n.as_i64().or_else(|| {
                n.as_f64()
                    .filter(|x| x.fract() == 0.0 && x.abs() <= 9_007_199_254_740_991.0)
                    .map(|x| x as i64)
            });
            if i.is_none() {
                // Upstream progress exposes one decimal place in [0,100].
                // Do not silently approximate arbitrary signed JSON fractions.
                let f = n
                    .as_f64()
                    .ok_or_else(|| anyhow::anyhow!("invalid number"))?;
                let tenths = (f * 10.0).round();
                ensure!(
                    (0.0..=100.0).contains(&f) && tenths / 10.0 == f,
                    "unsupported non-integer JSON number"
                );
                return Ok(format!("{}.{:01}", tenths as i64 / 10, tenths as i64 % 10));
            }
            let i = i.unwrap();
            ensure!(
                (-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&i),
                "unsafe JS integer"
            );
            i.to_string()
        }
        _ => serde_json::to_string(value)?,
    })
}
pub fn sha(value: &Value) -> Result<String> {
    Ok(hex::encode(Sha256::digest(canonical(value)?.as_bytes())))
}
fn mac(secret: &str, msg: &str) -> Result<Hmac<Sha256>> {
    ensure!(secret.len() >= 32, "writer signing secret too short");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(msg.as_bytes());
    Ok(mac)
}
fn check_signature(secret: &str, msg: &str, sig: &str) -> Result<()> {
    ensure!(sig.len() == 64, "invalid signature length");
    mac(secret, msg)?
        .verify_slice(&hex::decode(sig)?)
        .map_err(|_| anyhow::anyhow!("invalid writer HMAC"))
}
fn fields_safe(fields: &[&str]) -> Result<()> {
    ensure!(
        fields
            .iter()
            .all(|x| !x.contains('\n') && !x.contains('\r')),
        "invalid canonical field separator"
    );
    Ok(())
}
pub fn epoch(iso: &str) -> Result<i64> {
    Ok(DateTime::parse_from_rfc3339(iso)?.timestamp_millis())
}
impl Command {
    pub fn signing_string(&self) -> Result<String> {
        let fields = [
            self.version.as_str(),
            "CMD",
            &self.namespace,
            &self.command_id,
            &self.idempotency_key,
            self.operation_type.wire(),
            &self.target_scope,
            &self.actor_user_id,
            self.actor_discord_user_id.as_deref().unwrap_or(""),
            &self.issued_at,
            &self.expires_at,
            &self.payload_sha256,
        ];
        fields_safe(&fields)?;
        Ok(fields.join("\n"))
    }
    pub fn verify(&self, secret: &str, namespace: &str) -> Result<()> {
        ensure!(
            self.version == "v1" && self.namespace == namespace,
            "writer version/namespace mismatch"
        );
        ensure!(self.payload.is_object(), "payload must be object");
        ensure!(
            sha(&self.payload)? == self.payload_sha256,
            "payload hash mismatch"
        );
        ensure!(
            !self.command_id.is_empty()
                && !self.idempotency_key.is_empty()
                && !self.target_scope.is_empty()
                && !self.actor_user_id.is_empty(),
            "missing identity"
        );
        ensure!(
            epoch(&self.expires_at)? >= epoch(&self.issued_at)?,
            "inverted command deadline"
        );
        check_signature(secret, &self.signing_string()?, &self.signature)
    }
    /// Signs a locally constructed envelope (used by offline parity tests).
    pub fn sign(&mut self, secret: &str) -> Result<()> {
        self.payload_sha256 = sha(&self.payload)?;
        self.signature = hex::encode(
            mac(secret, &self.signing_string()?)?
                .finalize()
                .into_bytes(),
        );
        Ok(())
    }
    pub fn expired(&self, now_ms: i64) -> Result<bool> {
        Ok(now_ms > epoch(&self.expires_at)?)
    }
}
impl SignedResult {
    pub fn signing_string(&self) -> Result<String> {
        let hash = sha(self.result_data.as_ref().unwrap_or(&serde_json::json!({})))?;
        let status = self.status_code.to_string();
        let fields = [
            self.version.as_str(),
            "RES",
            &self.namespace,
            &self.command_id,
            &self.idempotency_key,
            &self.actor_user_id,
            self.operation_type.wire(),
            self.state.wire(),
            &status,
            &hash,
            self.error_code.as_deref().unwrap_or(""),
            self.error_message.as_deref().unwrap_or(""),
            &self.updated_at,
        ];
        // Error messages may legitimately contain newlines in the original v1
        // protocol; don't alter them when verifying the signed result.
        Ok(fields.join("\n"))
    }
    pub fn verify(&self, secret: &str, namespace: &str) -> Result<()> {
        if self.version != "v1" || self.namespace != namespace {
            bail!("result version/namespace mismatch")
        }
        check_signature(secret, &self.signing_string()?, &self.signature)
    }
    pub fn sign(&mut self, secret: &str) -> Result<()> {
        self.signature = hex::encode(
            mac(secret, &self.signing_string()?)?
                .finalize()
                .into_bytes(),
        );
        Ok(())
    }
}

//! Versioned wire contract only. Attendance calculations and authorization remain server-side.
use hmac::{Hmac, Mac};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use sha2::{Digest, Sha256};
use url::Url;

pub const API_COMPATIBILITY: &str = "2026.12.v2.1";
pub const SOURCE_COMMIT: &str = "09d88c96a5b06cceedc7fb487b472fa3cd3d2702";
// JS encodeURIComponent leaves these unescaped. Sort by UTF-16 code units like JS.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');
pub fn canonical_query(url: &Url) -> String {
    let mut pairs: Vec<_> = url.query_pairs().into_owned().collect();
    pairs.sort_by(|a, b| {
        a.0.encode_utf16()
            .cmp(b.0.encode_utf16())
            .then_with(|| a.1.encode_utf16().cmp(b.1.encode_utf16()))
    });
    pairs
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                utf8_percent_encode(k, COMPONENT),
                utf8_percent_encode(v, COMPONENT)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}
pub fn canonical(
    method: &str,
    url: &Url,
    timestamp: &str,
    nonce: &str,
    idem: Option<&str>,
    body: &[u8],
) -> String {
    format!(
        "v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        method.trim().to_uppercase(),
        url.path(),
        canonical_query(url),
        timestamp.trim(),
        nonce.trim(),
        idem.unwrap_or("").trim(),
        hex::encode(Sha256::digest(body))
    )
}
pub fn sign(secret: &str, message: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC supports all key lengths");
    mac.update(message.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}
pub const PREFIX: &str = "hiraiya:v1:attendance:";
pub const APPROVE: &str = "hiraiya:v1:reg_approve:";
pub const DENY: &str = "hiraiya:v1:reg_deny:";
pub const MODAL: &str = "hiraiya:v1:modal:correction_request";
pub fn shift_event(action: &str) -> Option<&'static str> {
    Some(match action {
        "break_out" => "BREAK_OUT",
        "lunch_break_out" => "LUNCH_BREAK_OUT",
        "break_1_out" => "BREAK_1_OUT",
        "break_2_out" => "BREAK_2_OUT",
        "break_in" => "BREAK_IN",
        "session_pause" => "SESSION_PAUSE",
        "session_resume" => "SESSION_RESUME",
        _ => return None,
    })
}
pub fn safe_command_id(s: &str) -> bool {
    s.strip_prefix("CMD-").is_some_and(|v| {
        (8..=64).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

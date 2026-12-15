//! Support attachments: disk layout + HMAC-signed download tokens.
//!
//! Files live under `<data_root>/support/files/<channel>/<connector>/<message>/`
//! and are never served by path: every download goes through
//! `GET /api/support/files/{token}` where the token is
//! `base64url(payload) "." hex(hmac_sha256(payload))` with a short TTL.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::channels::error::ChannelsError;
use crate::channels::support::connectors::crypto::SecretStore;

pub const TOKEN_TTL: Duration = Duration::from_secs(600);
const MAX_FILENAME_CHARS: usize = 120;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedFile {
    /// Local `channel_messages.id` the attachment belongs to.
    pub m: String,
    /// Stored file name (already sanitized).
    pub f: String,
    /// Expiry, unix seconds.
    pub e: u64,
}

fn sign_key(store: &SecretStore) -> Hmac<Sha256> {
    let key = store.derive_key("support-attachment-v1");
    Hmac::<Sha256>::new_from_slice(&key).expect("hmac accepts any key length")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Keep only safe characters and cap the length; never returns empty.
pub fn sanitize_filename(raw: &str) -> String {
    let name = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let out = out.trim_matches('.').to_string();
    let out: String = out.chars().take(MAX_FILENAME_CHARS).collect();
    if out.is_empty() {
        "attachment.bin".to_string()
    } else {
        out
    }
}

pub fn store(
    data_root: &Path,
    channel_id: &str,
    connector_id: &str,
    message_id: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<(String, PathBuf), ChannelsError> {
    let filename = sanitize_filename(filename);
    let dir = data_root
        .join("support")
        .join("files")
        .join(sanitize_segment(channel_id))
        .join(sanitize_segment(connector_id))
        .join(sanitize_segment(message_id));
    std::fs::create_dir_all(&dir)
        .map_err(|error| ChannelsError::internal(format!("attachment dir: {error}")))?;
    let path = dir.join(&filename);
    std::fs::write(&path, bytes)
        .map_err(|error| ChannelsError::internal(format!("attachment write: {error}")))?;
    Ok((filename, path))
}

pub fn path_for(
    data_root: &Path,
    channel_id: &str,
    connector_id: &str,
    message_id: &str,
    filename: &str,
) -> PathBuf {
    data_root
        .join("support")
        .join("files")
        .join(sanitize_segment(channel_id))
        .join(sanitize_segment(connector_id))
        .join(sanitize_segment(message_id))
        .join(sanitize_filename(filename))
}

fn sanitize_segment(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' { ch } else { '_' })
        .collect()
}

pub fn signed_token(store: &SecretStore, message_id: &str, filename: &str) -> String {
    let expires = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        + TOKEN_TTL.as_secs();
    let payload = SignedFile {
        m: message_id.to_string(),
        f: sanitize_filename(filename),
        e: expires,
    };
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap_or_default());
    let mut mac = sign_key(store);
    mac.update(encoded.as_bytes());
    let signature = hex(&mac.finalize().into_bytes());
    format!("{encoded}.{signature}")
}

pub fn verify_token(store: &SecretStore, token: &str) -> Option<SignedFile> {
    let (encoded, signature) = token.rsplit_once('.')?;
    let mut mac = sign_key(store);
    mac.update(encoded.as_bytes());
    let expected = hex(&mac.finalize().into_bytes());
    if signature != expected {
        return None;
    }
    let payload = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let signed: SignedFile = serde_json::from_slice(&payload).ok()?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if signed.e < now {
        return None;
    }
    Some(signed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> SecretStore {
        SecretStore::from_key_bytes([3u8; 32])
    }

    #[test]
    fn tokens_round_trip_and_reject_tampering() {
        let secret = store();
        let token = signed_token(&secret, "msg_1", "../evil name.pdf");
        let signed = verify_token(&secret, &token).unwrap();
        assert_eq!(signed.m, "msg_1");
        assert_eq!(signed.f, "evil name.pdf", "path separators are stripped");

        assert!(verify_token(&secret, "not-a-token").is_none());
        assert!(verify_token(&SecretStore::from_key_bytes([4u8; 32]), &token).is_none());

        let (payload, signature) = token.rsplit_once('.').unwrap();
        let mut chars: Vec<char> = signature.chars().collect();
        chars[0] = if chars[0] == 'a' { 'b' } else { 'a' };
        let flipped: String = chars.into_iter().collect();
        assert!(verify_token(&secret, &format!("{payload}.{flipped}")).is_none());
        let other_payload = URL_SAFE_NO_PAD.encode(b"{\"m\":\"msg_2\",\"f\":\"x\",\"e\":9999999999}");
        assert!(verify_token(&secret, &format!("{other_payload}.{signature}")).is_none());
    }

    #[test]
    fn filenames_are_safe() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(sanitize_filename(""), "attachment.bin");
        assert_eq!(sanitize_filename(&"x".repeat(300)).len(), MAX_FILENAME_CHARS);
    }
}

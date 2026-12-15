//! Credential encryption and redaction.
//!
//! `connectors.secrets` is stored as `v1:<base64(nonce||ciphertext)>` with
//! XChaCha20-Poly1305 and the connector id as AAD, so a ciphertext cannot be
//! copied onto another connector row. The key comes from
//! `ACTFORCE_SECRET_KEY` (base64, 32 bytes) or `<data_root>/secrets.key`
//! (generated on first use, mode 0600).

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use once_cell::sync::Lazy;
use rand::RngCore;
use serde_json::Value;
use tracing::warn;

use crate::channels::error::ChannelsError;

const PREFIX: &str = "v1:";
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;

#[derive(Clone)]
pub struct SecretStore {
    key: [u8; KEY_LEN],
}

impl SecretStore {
    pub fn from_key_bytes(key: [u8; KEY_LEN]) -> Self {
        Self { key }
    }

    /// Process-wide store: env → data dir file → generated.
    pub fn global() -> Self {
        static KEY: Lazy<[u8; KEY_LEN]> = Lazy::new(|| match load_key() {
            Ok(key) => key,
            Err(error) => {
                warn!(error = %error, "connector secret key unavailable; using an ephemeral key (secrets will not survive a restart)");
                let mut key = [0u8; KEY_LEN];
                rand::thread_rng().fill_bytes(&mut key);
                key
            }
        });
        Self { key: *KEY }
    }

    /// Derive a purpose-specific key from the master key (HMAC signing etc.).
    pub fn derive_key(&self, label: &str) -> [u8; KEY_LEN] {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(self.key);
        hasher.update(label.as_bytes());
        let digest = hasher.finalize();
        let mut key = [0u8; KEY_LEN];
        key.copy_from_slice(&digest[..KEY_LEN]);
        key
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new((&self.key).into())
    }

    pub fn encrypt_json(
        &self,
        connector_id: &str,
        value: &Value,
    ) -> Result<String, ChannelsError> {
        let plaintext = serde_json::to_vec(value)
            .map_err(|error| ChannelsError::internal(format!("secrets encode: {error}")))?;
        let mut nonce = [0u8; NONCE_LEN];
        rand::thread_rng().fill_bytes(&mut nonce);
        let ciphertext = self
            .cipher()
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &plaintext,
                    aad: connector_id.as_bytes(),
                },
            )
            .map_err(|_| ChannelsError::internal("secrets encryption failed"))?;
        let mut blob = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ciphertext);
        Ok(format!("{PREFIX}{}", STANDARD.encode(blob)))
    }

    pub fn decrypt_json(
        &self,
        connector_id: &str,
        stored: &str,
    ) -> Result<Value, ChannelsError> {
        let stored = stored.trim();
        if stored.is_empty() {
            return Ok(Value::Object(Default::default()));
        }
        let Some(encoded) = stored.strip_prefix(PREFIX) else {
            // Legacy / empty plaintext rows (`{}`) written before encryption.
            return Ok(serde_json::from_str(stored).unwrap_or_else(|_| Value::Object(Default::default())));
        };
        let blob = STANDARD
            .decode(encoded)
            .map_err(|_| ChannelsError::internal("stored secrets are not valid base64"))?;
        if blob.len() <= NONCE_LEN {
            return Err(ChannelsError::internal("stored secrets are truncated"));
        }
        let (nonce, ciphertext) = blob.split_at(NONCE_LEN);
        let plaintext = self
            .cipher()
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad: connector_id.as_bytes(),
                },
            )
            .map_err(|_| ChannelsError::internal("stored secrets cannot be decrypted"))?;
        serde_json::from_slice(&plaintext)
            .map_err(|error| ChannelsError::internal(format!("stored secrets decode: {error}")))
    }
}

/// Replace every secret value with `***` while keeping the key shape.
pub fn redact_secrets(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), redact_value(value)))
                .collect(),
        ),
        other => redact_value(other),
    }
}

fn redact_value(value: &Value) -> Value {
    match value {
        Value::Object(_) | Value::Array(_) => redact_secrets(value),
        Value::String(text) if !text.is_empty() => Value::String("***".to_string()),
        other => other.clone(),
    }
}

/// Best-effort masking for error strings that might echo a credential.
pub fn redact_error(message: &str) -> String {
    let mut masked = Vec::new();
    for token in message.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if (lower.contains("password") || lower.contains("passwd") || lower.contains("secret"))
            && token.contains('=')
        {
            let key = token.split('=').next().unwrap_or_default();
            masked.push(format!("{key}=***"));
        } else {
            masked.push(token.to_string());
        }
    }
    let joined = masked.join(" ");
    if joined.chars().count() > 300 {
        joined.chars().take(300).collect::<String>() + "…"
    } else {
        joined
    }
}

fn load_key() -> Result<[u8; KEY_LEN], String> {
    if let Ok(value) = std::env::var("ACTFORCE_SECRET_KEY") {
        let value = value.trim();
        if value.is_empty() {
            return Err("ACTFORCE_SECRET_KEY is empty".to_string());
        }
        let bytes = STANDARD
            .decode(value)
            .map_err(|_| "ACTFORCE_SECRET_KEY must be base64".to_string())?;
        return key_from_bytes(&bytes);
    }

    let path = crate::config::CONFIG.data_root.join("secrets.key");
    if path.exists() {
        let data = std::fs::read(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if data.len() == KEY_LEN {
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(&data);
            return Ok(key);
        }
        let text = String::from_utf8_lossy(&data);
        let bytes = STANDARD
            .decode(text.trim())
            .map_err(|_| format!("{} must contain 32 raw bytes or base64", path.display()))?;
        return key_from_bytes(&bytes);
    }

    let mut key = [0u8; KEY_LEN];
    rand::thread_rng().fill_bytes(&mut key);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    write_key_file(&path, &key)?;
    Ok(key)
}

fn write_key_file(path: &std::path::Path, key: &[u8; KEY_LEN]) -> Result<(), String> {
    std::fs::write(path, STANDARD.encode(key))
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)
            .map_err(|error| format!("cannot stat {}: {error}", path.display()))?
            .permissions();
        permissions.set_mode(0o600);
        std::fs::set_permissions(path, permissions)
            .map_err(|error| format!("cannot chmod {}: {error}", path.display()))?;
    }
    Ok(())
}

fn key_from_bytes(bytes: &[u8]) -> Result<[u8; KEY_LEN], String> {
    if bytes.len() != KEY_LEN {
        return Err(format!("secret key must be {KEY_LEN} bytes, got {}", bytes.len()));
    }
    let mut key = [0u8; KEY_LEN];
    key.copy_from_slice(bytes);
    Ok(key)
}

//! Persistence for connectors: CRUD, credential encryption, account keys.

use serde_json::{json, Value};
use sqlx::FromRow;

use crate::channels::error::ChannelsError;
use crate::channels::store::{is_unique_violation, now_iso, parse_ts, parse_ts_opt};
use crate::channels::support::connectors::crypto::{
    redact_error, redact_secrets, SecretStore,
};
use crate::channels::support::connectors::models::{
    Connector, ConnectorCreateRequest, ConnectorDirection, ConnectorUpdateRequest,
};
use crate::channels::support::connectors::{
    ConnectorAuth, ConnectorError, Cursor, Outbound, Receipt, Registry, TestReport,
};
use crate::database::DbPool;

#[derive(Debug, FromRow)]
pub(crate) struct ConnectorRecord {
    pub id: String,
    pub provider: String,
    pub direction: String,
    pub account_key: Option<String>,
    pub display_name: String,
    pub enabled: i64,
    pub config: String,
    pub secrets: String,
    pub status: String,
    pub last_inbound_at: Option<String>,
    pub last_outbound_at: Option<String>,
    pub last_error: Option<String>,
    pub consecutive_failures: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl ConnectorRecord {
    pub(crate) fn into_view(self, store: &SecretStore) -> Connector {
        let secrets = store
            .decrypt_json(&self.id, &self.secrets)
            .unwrap_or_else(|_| json!({}));
        let direction = ConnectorDirection::parse(&self.direction)
            .unwrap_or(ConnectorDirection::Both);
        Connector {
            id: self.id,
            provider: self.provider,
            direction,
            account_key: self.account_key,
            display_name: self.display_name,
            enabled: self.enabled != 0,
            config: serde_json::from_str(&self.config).unwrap_or_else(|_| json!({})),
            secrets: redact_secrets(&secrets),
            status: self.status,
            last_inbound_at: parse_ts_opt(self.last_inbound_at.as_deref()),
            last_outbound_at: parse_ts_opt(self.last_outbound_at.as_deref()),
            last_error: self.last_error,
            consecutive_failures: self.consecutive_failures,
            created_at: parse_ts(&self.created_at),
            updated_at: parse_ts(&self.updated_at),
        }
    }

    pub(crate) fn config_value(&self) -> Value {
        serde_json::from_str(&self.config).unwrap_or_else(|_| json!({}))
    }

    pub(crate) fn direction(&self) -> ConnectorDirection {
        ConnectorDirection::parse(&self.direction).unwrap_or(ConnectorDirection::Both)
    }
}

fn map_validation(error: ConnectorError) -> ChannelsError {
    match error {
        ConnectorError::Config(message) => {
            ChannelsError::bad_request("invalid_config", redact_error(&message))
        }
        other => ChannelsError::bad_request(other.code(), redact_error(&other.safe_message())),
    }
}

struct NewConnectorRow<'a> {
    id: &'a str,
    provider: &'a str,
    direction: ConnectorDirection,
    account_key: Option<&'a str>,
    display_name: &'a str,
    enabled: bool,
    config: &'a Value,
    stored_secrets: &'a str,
}

async fn insert(pool: &DbPool, row: NewConnectorRow<'_>) -> Result<(), ChannelsError> {
    let now = now_iso();
    let inserted = sqlx::query(
        r#"
        INSERT INTO connectors
            (id, provider, direction, account_key, display_name, enabled, config, secrets,
             status, consecutive_failures, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'pending', 0, ?, ?)
        "#,
    )
    .bind(row.id)
    .bind(row.provider)
    .bind(row.direction.as_str())
    .bind(row.account_key)
    .bind(row.display_name)
    .bind(row.enabled as i64)
    .bind(serde_json::to_string(row.config).unwrap_or_else(|_| "{}".into()))
    .bind(row.stored_secrets)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await;

    match inserted {
        Ok(_) => Ok(()),
        Err(error) if is_unique_violation(&error) => Err(ChannelsError::conflict(
            "mailbox_already_bound",
            "this account already has a connector",
        )),
        Err(error) => Err(error.into()),
    }
}

/// All connectors in the workspace (global credential list).
pub async fn list(
    pool: &DbPool,
    store: &SecretStore,
) -> Result<Vec<Connector>, ChannelsError> {
    let rows: Vec<ConnectorRecord> = sqlx::query_as(
        "SELECT * FROM connectors ORDER BY created_at ASC, id ASC",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|row| row.into_view(store)).collect())
}

// ---------------------------------------------------------------------------
// Channel bindings (`channel_connectors`)
// ---------------------------------------------------------------------------

pub async fn list_for_channel(
    pool: &DbPool,
    channel_id: &str,
    store: &SecretStore,
) -> Result<Vec<Connector>, ChannelsError> {
    let rows: Vec<ConnectorRecord> = sqlx::query_as(
        "SELECT c.* FROM connectors c \
         JOIN channel_connectors cc ON cc.connector_id = c.id \
         WHERE cc.channel_id = ? ORDER BY cc.created_at ASC, c.id ASC",
    )
    .bind(channel_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|row| row.into_view(store)).collect())
}

/// Bind a connector to a channel. Idempotent.
pub async fn bind(
    pool: &DbPool,
    channel_id: &str,
    connector_id: &str,
) -> Result<bool, ChannelsError> {
    bind_connector(pool, channel_id, connector_id, false).await
}

/// Bind with optional outbound replacement for support channels.
pub async fn bind_connector(
    pool: &DbPool,
    channel_id: &str,
    connector_id: &str,
    replace: bool,
) -> Result<bool, ChannelsError> {
    let Some(target) = get_record(pool, connector_id).await? else {
        return Err(ChannelsError::NotFound("connector"));
    };
    let target_direction = target.direction();
    let kind: Option<(String,)> = sqlx::query_as("SELECT kind FROM channels WHERE id = ?")
        .bind(channel_id)
        .fetch_optional(pool)
        .await?;
    let Some((kind,)) = kind else {
        return Err(ChannelsError::NotFound("channel"));
    };
    let support = kind == "support";

    let mut tx = pool.begin().await?;
    if support {
        // Read current bindings with their connector directions.
        let existing: Vec<(String, String)> = sqlx::query_as(
            "SELECT c.id, c.direction FROM channel_connectors cc \
             JOIN connectors c ON c.id = cc.connector_id \
             WHERE cc.channel_id = ? ORDER BY cc.created_at ASC, cc.connector_id ASC",
        )
        .bind(channel_id)
        .fetch_all(&mut *tx)
        .await?;

        let already_bound = existing.iter().any(|(id, _)| id == connector_id);
        if already_bound {
            tx.commit().await?;
            return Ok(false);
        }

        if target_direction.supports_outbound() {
            let outbound: Vec<(String, ConnectorDirection)> = existing
                .iter()
                .filter_map(|(id, direction)| {
                    let direction = ConnectorDirection::parse(direction)?;
                    direction
                        .supports_outbound()
                        .then(|| (id.clone(), direction))
                })
                .collect();
            if !outbound.is_empty() {
                if !replace {
                    return Err(ChannelsError::conflict(
                        "outbound_connector_exists",
                        "a support channel must have exactly one outbound mailbox; replace it instead of binding another",
                    ));
                }
                // Replacing an outbound connector must not remove the last
                // inbound mailbox (matters for legacy combined connectors).
                // If the channel had no inbound mailbox yet (still being set
                // up), replacing is allowed.
                let inbound_before = existing
                    .iter()
                    .filter(|(_, direction)| {
                        ConnectorDirection::parse(direction)
                            .map(ConnectorDirection::supports_inbound)
                            .unwrap_or(false)
                    })
                    .count();
                let removed_inbound = outbound
                    .iter()
                    .filter(|(_, direction)| direction.supports_inbound())
                    .count();
                let inbound_after = inbound_before
                    .saturating_sub(removed_inbound)
                    + usize::from(target_direction.supports_inbound());
                if inbound_before > 0 && inbound_after == 0 {
                    return Err(ChannelsError::conflict(
                        "inbound_connector_required",
                        "a support channel must keep at least one inbound mailbox",
                    ));
                }
                for (out_id, _) in &outbound {
                    sqlx::query(
                        "DELETE FROM channel_connectors WHERE channel_id = ? AND connector_id = ?",
                    )
                    .bind(channel_id)
                    .bind(out_id)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
    }

    let inserted = sqlx::query(
        "INSERT OR IGNORE INTO channel_connectors (channel_id, connector_id, created_at) \
         VALUES (?, ?, ?)",
    )
    .bind(channel_id)
    .bind(connector_id)
    .bind(now_iso())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(inserted.rows_affected() > 0)
}

pub async fn unbind(
    pool: &DbPool,
    channel_id: &str,
    connector_id: &str,
) -> Result<bool, ChannelsError> {
    let kind: Option<(String,)> = sqlx::query_as("SELECT kind FROM channels WHERE id = ?")
        .bind(channel_id)
        .fetch_optional(pool)
        .await?;
    let Some((kind,)) = kind else {
        return Ok(false);
    };
    if kind == "support" {
        let Some(record) = get_record(pool, connector_id).await? else {
            return Ok(false);
        };
        let direction = record.direction();
        let existing: Vec<(String, String)> = sqlx::query_as(
            "SELECT c.id, c.direction FROM channel_connectors cc \
             JOIN connectors c ON c.id = cc.connector_id \
             WHERE cc.channel_id = ?",
        )
        .bind(channel_id)
        .fetch_all(pool)
        .await?;
        if !existing.iter().any(|(id, _)| id == connector_id) {
            return Ok(false);
        }
        let other = existing.iter().filter(|(id, _)| id != connector_id);
        if direction.supports_inbound()
            && !other
                .clone()
                .any(|(_, value)| {
                    ConnectorDirection::parse(value)
                        .map(ConnectorDirection::supports_inbound)
                        .unwrap_or(false)
                })
        {
            return Err(ChannelsError::conflict(
                "inbound_connector_required",
                "a support channel must keep at least one inbound mailbox",
            ));
        }
        if direction.supports_outbound() {
            return Err(ChannelsError::conflict(
                "outbound_connector_required",
                "a support channel must have exactly one outbound mailbox; replace it instead",
            ));
        }
    }
    let deleted = sqlx::query(
        "DELETE FROM channel_connectors WHERE channel_id = ? AND connector_id = ?",
    )
    .bind(channel_id)
    .bind(connector_id)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected() > 0)
}

/// Channels a connector is bound to, oldest binding first.
pub async fn channels_for_connector(
    pool: &DbPool,
    connector_id: &str,
) -> Result<Vec<String>, ChannelsError> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT channel_id FROM channel_connectors WHERE connector_id = ? \
         ORDER BY created_at ASC, channel_id ASC",
    )
    .bind(connector_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(channel_id,)| channel_id).collect())
}

pub async fn get(
    pool: &DbPool,
    id: &str,
    store: &SecretStore,
) -> Result<Option<Connector>, ChannelsError> {
    Ok(get_record(pool, id).await?.map(|row| row.into_view(store)))
}

pub(crate) async fn get_record(
    pool: &DbPool,
    id: &str,
) -> Result<Option<ConnectorRecord>, ChannelsError> {
    let row: Option<ConnectorRecord> = sqlx::query_as("SELECT * FROM connectors WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(row)
}

pub async fn create(
    pool: &DbPool,
    request: &ConnectorCreateRequest,
    registry: &Registry,
    store: &SecretStore,
) -> Result<Connector, ChannelsError> {
    let raw_provider = request.provider.trim();
    if raw_provider.is_empty() {
        return Err(ChannelsError::bad_request(
            "invalid_provider",
            "provider is required",
        ));
    }
    // Accept direction-suffixed provider aliases so clients can create split
    // mailboxes either with `provider = email, direction = inbound` or with
    // `provider = email_inbound`.
    let (provider, alias_direction) = match raw_provider {
        "email_inbound" => ("email", Some(ConnectorDirection::Inbound)),
        "email_outbound" => ("email", Some(ConnectorDirection::Outbound)),
        other => (other, None),
    };
    let implementation = registry.get(provider).ok_or_else(|| {
        ChannelsError::bad_request(
            "invalid_provider",
            format!("unsupported provider: {provider}"),
        )
    })?;

    let config = request.config.clone().unwrap_or_else(|| json!({}));
    let secrets = request.secrets.clone().unwrap_or_else(|| json!({}));
    let direction = match (request.direction, alias_direction) {
        (Some(a), Some(b)) if a != b => {
            return Err(ChannelsError::bad_request(
                "invalid_direction",
                "provider direction conflicts with direction field",
            ))
        }
        (Some(direction), _) | (None, Some(direction)) => direction,
        (None, None) => infer_direction(provider, &config),
    };
    let capabilities = implementation.capabilities();
    match direction {
        ConnectorDirection::Inbound if !capabilities.inbound => {
            return Err(ChannelsError::bad_request(
                "invalid_direction",
                format!("provider {provider} does not support inbound messages"),
            ))
        }
        ConnectorDirection::Outbound if !capabilities.outbound => {
            return Err(ChannelsError::bad_request(
                "invalid_direction",
                format!("provider {provider} does not support outbound messages"),
            ))
        }
        ConnectorDirection::Both if !(capabilities.inbound && capabilities.outbound) => {
            return Err(ChannelsError::bad_request(
                "invalid_direction",
                format!("provider {provider} does not support both directions"),
            ))
        }
        _ => {}
    }

    let derived_account_key = implementation
        .validate_config(direction, &config, &secrets)
        .map_err(map_validation)?;
    let account_key = request
        .account_key
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or(derived_account_key);

    let id = uuid::Uuid::new_v4().to_string();
    let stored_secrets = if secrets
        .as_object()
        .map(|map| map.is_empty())
        .unwrap_or(false)
    {
        "{}".to_string()
    } else {
        store.encrypt_json(&id, &secrets)?
    };

    insert(
        pool,
        NewConnectorRow {
            id: &id,
            provider,
            direction,
            account_key: account_key.as_deref(),
            display_name: request.display_name.as_deref().unwrap_or(""),
            enabled: request.enabled.unwrap_or(true),
            config: &config,
            stored_secrets: &stored_secrets,
        },
    )
    .await?;

    get(pool, &id, store)
        .await?
        .ok_or_else(|| ChannelsError::internal("created connector disappeared"))
}

fn infer_direction(provider: &str, config: &Value) -> ConnectorDirection {
    if provider != "email" {
        return ConnectorDirection::Both;
    }
    let has = |key: &str| {
        config
            .get(key)
            .and_then(Value::as_str)
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
    };
    match (has("imap_host"), has("smtp_host")) {
        (true, false) => ConnectorDirection::Inbound,
        (false, true) => ConnectorDirection::Outbound,
        _ => ConnectorDirection::Both,
    }
}

pub async fn update(
    pool: &DbPool,
    id: &str,
    request: &ConnectorUpdateRequest,
    registry: &Registry,
    store: &SecretStore,
) -> Result<Option<Connector>, ChannelsError> {
    let Some(record) = get_record(pool, id).await? else {
        return Ok(None);
    };
    let implementation = registry.get(&record.provider).ok_or_else(|| {
        ChannelsError::bad_request(
            "invalid_provider",
            format!("unsupported provider: {}", record.provider),
        )
    })?;

    let mut config = record.config_value();
    if let Some(next) = request.config.clone() {
        config = next;
    }

    // Field-level secrets patch: provided keys override, `null` removes.
    let mut secrets = store
        .decrypt_json(&record.id, &record.secrets)
        .unwrap_or_else(|_| json!({}));
    if let Some(patch) = request.secrets.as_ref().and_then(Value::as_object) {
        let target = secrets.as_object_mut().ok_or_else(|| {
            ChannelsError::internal("stored secrets are not an object")
        })?;
        for (key, value) in patch {
            if value.is_null() {
                target.remove(key);
            } else {
                target.insert(key.clone(), value.clone());
            }
        }
    }

    let derived_account_key = implementation
        .validate_config(record.direction(), &config, &secrets)
        .map_err(map_validation)?;
    let account_key = derived_account_key.or(record.account_key.clone());

    let stored_secrets = if secrets
        .as_object()
        .map(|map| map.is_empty())
        .unwrap_or(false)
    {
        "{}".to_string()
    } else {
        store.encrypt_json(&record.id, &secrets)?
    };

    let updated = sqlx::query(
        r#"
        UPDATE connectors SET
            display_name = COALESCE(?, display_name),
            enabled = COALESCE(?, enabled),
            account_key = ?,
            config = ?,
            secrets = ?,
            updated_at = ?
        WHERE id = ?
        "#,
    )
    .bind(request.display_name.as_deref())
    .bind(request.enabled.map(|value| value as i64))
    .bind(account_key.as_deref())
    .bind(serde_json::to_string(&config).unwrap_or_else(|_| "{}".into()))
    .bind(&stored_secrets)
    .bind(now_iso())
    .bind(id)
    .execute(pool)
    .await;

    match updated {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            return Err(ChannelsError::conflict(
                "mailbox_already_bound",
                "this account already has a connector",
            ))
        }
        Err(error) => return Err(error.into()),
    }

    get(pool, id, store).await
}

pub async fn delete(pool: &DbPool, id: &str) -> Result<bool, ChannelsError> {
    let Some(record) = get_record(pool, id).await? else {
        return Ok(false);
    };
    let direction = record.direction();
    // Deleting a connector removes its bindings; refuse when that would leave
    // a support channel without a required inbound/outbound mailbox.
    let bound_support: Vec<(String,)> = sqlx::query_as(
        "SELECT cc.channel_id FROM channel_connectors cc \
         JOIN channels ch ON ch.id = cc.channel_id \
         WHERE cc.connector_id = ? AND ch.kind = 'support'",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    for (channel_id,) in bound_support {
        let others: Vec<(String,)> = sqlx::query_as(
            "SELECT c.direction FROM channel_connectors cc \
             JOIN connectors c ON c.id = cc.connector_id \
             WHERE cc.channel_id = ? AND cc.connector_id <> ?",
        )
        .bind(&channel_id)
        .bind(id)
        .fetch_all(pool)
        .await?;
        let has_other_inbound = others.iter().any(|(value,)| {
            ConnectorDirection::parse(value)
                .map(ConnectorDirection::supports_inbound)
                .unwrap_or(false)
        });
        let has_other_outbound = others.iter().any(|(value,)| {
            ConnectorDirection::parse(value)
                .map(ConnectorDirection::supports_outbound)
                .unwrap_or(false)
        });
        if direction.supports_inbound() && !has_other_inbound {
            return Err(ChannelsError::conflict(
                "inbound_connector_required",
                "a support channel must keep at least one inbound mailbox",
            ));
        }
        if direction.supports_outbound() && !has_other_outbound {
            return Err(ChannelsError::conflict(
                "outbound_connector_required",
                "a support channel must have exactly one outbound mailbox",
            ));
        }
    }
    let deleted = sqlx::query("DELETE FROM connectors WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(deleted.rows_affected() > 0)
}

/// Rotate the connector signing secret (used for signed links / webhook
/// verification). Returns the redacted view.
pub async fn rotate_secret(
    pool: &DbPool,
    id: &str,
    store: &SecretStore,
) -> Result<Option<Connector>, ChannelsError> {
    let Some(record) = get_record(pool, id).await? else {
        return Ok(None);
    };
    let mut secrets = store
        .decrypt_json(&record.id, &record.secrets)
        .unwrap_or_else(|_| json!({}));
    let token = {
        use rand::RngCore;
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
    };
    match secrets.as_object_mut() {
        Some(map) => {
            map.insert("signing_secret".to_string(), Value::String(token));
        }
        None => secrets = json!({ "signing_secret": token }),
    }
    let stored = store.encrypt_json(&record.id, &secrets)?;
    sqlx::query("UPDATE connectors SET secrets = ?, updated_at = ? WHERE id = ?")
        .bind(stored)
        .bind(now_iso())
        .bind(id)
        .execute(pool)
        .await?;
    get(pool, id, store).await
}

/// Decrypted credentials for runtime use (poll/send/test). Never returned by the API.
pub async fn auth(
    pool: &DbPool,
    id: &str,
    store: &SecretStore,
) -> Result<ConnectorAuth, ChannelsError> {
    let record = get_record(pool, id)
        .await?
        .ok_or(ChannelsError::NotFound("connector"))?;
    let secrets = store.decrypt_json(&record.id, &record.secrets)?;
    let config = record.config_value();
    let direction = record.direction();
    Ok(ConnectorAuth {
        connector_id: record.id,
        direction,
        config,
        secrets,
    })
}

pub(crate) async fn load_cursor(pool: &DbPool, id: &str) -> Result<Cursor, ChannelsError> {
    let record = get_record(pool, id)
        .await?
        .ok_or(ChannelsError::NotFound("connector"))?;
    Ok(Cursor(record.config_value().get("cursor").cloned().unwrap_or_else(|| json!({}))))
}

pub(crate) async fn save_cursor(
    pool: &DbPool,
    id: &str,
    cursor: &Cursor,
) -> Result<(), ChannelsError> {
    let Some(record) = get_record(pool, id).await? else {
        return Err(ChannelsError::NotFound("connector"));
    };
    let mut config = record.config_value();
    if let Some(object) = config.as_object_mut() {
        object.insert("cursor".to_string(), cursor.0.clone());
    }
    sqlx::query("UPDATE connectors SET config = ?, updated_at = ? WHERE id = ?")
        .bind(serde_json::to_string(&config).unwrap_or_else(|_| "{}".into()))
        .bind(now_iso())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Record the outcome of one poll/send round and return the fresh view.
pub(crate) async fn record_health(
    pool: &DbPool,
    id: &str,
    ok: bool,
    error: Option<&str>,
    inbound: bool,
) -> Result<(), ChannelsError> {
    let now = now_iso();
    if ok {
        sqlx::query(
            "UPDATE connectors SET status = 'healthy', last_error = NULL, \
             consecutive_failures = 0, updated_at = ?, \
             last_inbound_at = CASE WHEN ? THEN ? ELSE last_inbound_at END \
             WHERE id = ?",
        )
        .bind(&now)
        .bind(inbound as i64)
        .bind(&now)
        .bind(id)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            "UPDATE connectors SET status = 'error', last_error = ?, \
             consecutive_failures = consecutive_failures + 1, updated_at = ? WHERE id = ?",
        )
        .bind(error.map(redact_error))
        .bind(&now)
        .bind(id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

pub(crate) async fn record_send_success(pool: &DbPool, id: &str) -> Result<(), ChannelsError> {
    let now = now_iso();
    sqlx::query(
        "UPDATE connectors SET last_outbound_at = ?, updated_at = ?, status = 'healthy', \
         last_error = NULL, consecutive_failures = 0 WHERE id = ?",
    )
    .bind(&now)
    .bind(&now)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Test helper: decrypt stored secrets (no AAD tricks, same code path).
#[cfg(test)]
pub(crate) async fn decrypted_secrets(
    pool: &DbPool,
    id: &str,
    store: &SecretStore,
) -> Result<Value, ChannelsError> {
    let record = get_record(pool, id)
        .await?
        .ok_or(ChannelsError::NotFound("connector"))?;
    store.decrypt_json(&record.id, &record.secrets)
}

/// Convenience for later workers: run `test` for one connector.
pub(crate) async fn run_test(
    pool: &DbPool,
    id: &str,
    registry: &Registry,
    store: &SecretStore,
) -> Result<TestReport, ChannelsError> {
    let record = get_record(pool, id)
        .await?
        .ok_or(ChannelsError::NotFound("connector"))?;
    let implementation = registry.get(&record.provider).ok_or_else(|| {
        ChannelsError::bad_request(
            "invalid_provider",
            format!("unsupported provider: {}", record.provider),
        )
    })?;
    let auth = auth(pool, id, store).await?;
    let report = implementation.test(&auth).await;
    let ok = !report.is_empty() && report.values().all(|probe| probe.ok);
    let now = now_iso();
    if ok {
        sqlx::query(
            "UPDATE connectors SET status = 'healthy', last_error = NULL, \
             consecutive_failures = 0, updated_at = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(id)
        .execute(pool)
        .await?;
    } else {
        let message = report
            .iter()
            .filter(|(_, probe)| !probe.ok)
            .map(|(key, probe)| {
                format!(
                    "{key}: {}",
                    probe.error.as_deref().unwrap_or("connection failed")
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        sqlx::query(
            "UPDATE connectors SET status = 'error', last_error = ?, \
             consecutive_failures = consecutive_failures + 1, updated_at = ? WHERE id = ?",
        )
        .bind(redact_error(&message))
        .bind(&now)
        .bind(id)
        .execute(pool)
        .await?;
    }
    Ok(report)
}

/// Convenience for the outbox worker.
pub(crate) async fn send_outbound(
    pool: &DbPool,
    connector_id: &str,
    outbound: &Outbound,
    registry: &Registry,
    store: &SecretStore,
) -> Result<Receipt, ChannelsError> {
    let record = get_record(pool, connector_id)
        .await?
        .ok_or(ChannelsError::NotFound("connector"))?;
    let implementation = registry.get(&record.provider).ok_or_else(|| {
        ChannelsError::bad_request(
            "invalid_provider",
            format!("unsupported provider: {}", record.provider),
        )
    })?;
    let auth = auth(pool, connector_id, store).await?;
    implementation
        .send(&auth, outbound)
        .await
        .map_err(|error| ChannelsError::internal(redact_error(&error.safe_message())))
}

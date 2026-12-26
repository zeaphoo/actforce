//! Channel API errors. Response shape: `{"code": "...", "message": "..."}`.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

#[derive(Debug)]
pub enum ChannelsError {
    IdentityRequired,
    Forbidden,
    NotFound(&'static str),
    NotFoundCode {
        code: &'static str,
        message: String,
    },
    ForbiddenCode {
        code: &'static str,
        message: String,
    },
    PayloadTooLarge {
        code: &'static str,
        message: String,
    },
    BadRequest {
        code: &'static str,
        message: String,
    },
    Conflict {
        code: &'static str,
        message: String,
    },
    ServiceUnavailable {
        code: &'static str,
        message: String,
    },
    SyncExpired {
        oldest_seq: i64,
    },
    Database(sqlx::Error),
    Internal(String),
}

impl ChannelsError {
    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::BadRequest {
            code,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::Conflict {
            code,
            message: message.into(),
        }
    }

    pub fn unavailable(code: &'static str, message: impl Into<String>) -> Self {
        Self::ServiceUnavailable {
            code,
            message: message.into(),
        }
    }

    pub fn not_found_code(code: &'static str, message: impl Into<String>) -> Self {
        Self::NotFoundCode {
            code,
            message: message.into(),
        }
    }

    pub fn forbidden_code(code: &'static str, message: impl Into<String>) -> Self {
        Self::ForbiddenCode {
            code,
            message: message.into(),
        }
    }

    pub fn payload_too_large(code: &'static str, message: impl Into<String>) -> Self {
        Self::PayloadTooLarge {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ChannelsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IdentityRequired => write!(f, "identity required"),
            Self::Forbidden => write!(f, "forbidden"),
            Self::NotFound(what) => write!(f, "{what} not found"),
            Self::NotFoundCode { code, message } => write!(f, "{code}: {message}"),
            Self::ForbiddenCode { code, message } => write!(f, "{code}: {message}"),
            Self::PayloadTooLarge { code, message } => write!(f, "{code}: {message}"),
            Self::BadRequest { code, message } => write!(f, "{code}: {message}"),
            Self::Conflict { code, message } => write!(f, "{code}: {message}"),
            Self::ServiceUnavailable { code, message } => write!(f, "{code}: {message}"),
            Self::SyncExpired { oldest_seq } => {
                write!(f, "sync expired (oldest_seq={oldest_seq})")
            }
            Self::Database(error) => write!(f, "database error: {error}"),
            Self::Internal(message) => write!(f, "internal error: {message}"),
        }
    }
}

impl std::error::Error for ChannelsError {}

impl From<sqlx::Error> for ChannelsError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl IntoResponse for ChannelsError {
    fn into_response(self) -> Response {
        let (status, code, message, extra) = match self {
            Self::IdentityRequired => (
                StatusCode::UNAUTHORIZED,
                "identity_required",
                "X-Identity-Id is required".to_string(),
                None,
            ),
            Self::Forbidden => (
                StatusCode::FORBIDDEN,
                "forbidden",
                "you are not allowed to do that".to_string(),
                None,
            ),
            Self::NotFound(what) => (
                StatusCode::NOT_FOUND,
                "not_found",
                format!("{what} not found"),
                None,
            ),
            Self::NotFoundCode { code, message } => (StatusCode::NOT_FOUND, code, message, None),
            Self::ForbiddenCode { code, message } => (StatusCode::FORBIDDEN, code, message, None),
            Self::PayloadTooLarge { code, message } => {
                (StatusCode::PAYLOAD_TOO_LARGE, code, message, None)
            }
            Self::BadRequest { code, message } => (StatusCode::BAD_REQUEST, code, message, None),
            Self::Conflict { code, message } => (StatusCode::CONFLICT, code, message, None),
            Self::ServiceUnavailable { code, message } => {
                (StatusCode::SERVICE_UNAVAILABLE, code, message, None)
            }
            Self::SyncExpired { oldest_seq } => (
                StatusCode::GONE,
                "sync_expired",
                "the requested cursor is outside the retained event log".to_string(),
                Some(json!({ "oldest_seq": oldest_seq })),
            ),
            Self::Database(error) => {
                tracing::error!(error = %error, "channels database error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "internal error".to_string(),
                    None,
                )
            }
            Self::Internal(message) => {
                tracing::error!(error = %message, "channels internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "internal error".to_string(),
                    None,
                )
            }
        };

        let mut body = json!({
            "code": code,
            "message": message,
        });
        if let (Some(extra), Some(body)) = (extra, body.as_object_mut()) {
            if let Some(extra) = extra.as_object() {
                for (key, value) in extra {
                    body.insert(key.clone(), value.clone());
                }
            }
        }

        (status, Json(body)).into_response()
    }
}

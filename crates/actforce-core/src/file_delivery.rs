//! Shared raw-file response helpers for `/api/fs/file` and session attachment
//! downloads: extension based Content-Type, RFC 5987 Content-Disposition, and
//! inline/attachment selection matching the legacy chat file serving behavior.

use std::path::Path;

use axum::body::Body;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

pub(crate) fn content_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("pdf") => "application/pdf",
        Some("txt") | Some("log") => "text/plain",
        Some("md") | Some("markdown") => "text/markdown",
        Some("json") => "application/json",
        Some("csv") => "text/csv",
        Some("html") | Some("htm") => "text/html",
        Some("xml") => "application/xml",
        Some("mp3") => "audio/mpeg",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("zip") => "application/zip",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("xls") => "application/vnd.ms-excel",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("doc") => "application/msword",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

pub(crate) fn is_inline_content_type(content_type: &str) -> bool {
    let base = content_type.split(';').next().unwrap_or(content_type).trim();
    base.starts_with("image/")
        || base.starts_with("text/plain")
        || base.starts_with("text/markdown")
        || base.starts_with("text/csv")
        || base == "application/pdf"
        || base == "application/json"
}

pub(crate) fn rfc5987_encode_filename(name: &str) -> String {
    name.chars()
        .flat_map(|character| {
            if character.is_ascii_alphanumeric() || "-_.~".contains(character) {
                vec![character.to_string()]
            } else {
                character
                    .to_string()
                    .as_bytes()
                    .iter()
                    .map(|byte| format!("%{:02X}", byte))
                    .collect()
            }
        })
        .collect()
}

pub(crate) fn content_disposition_header(disposition: &str, filename: &str) -> String {
    format!(
        "{}; filename*=UTF-8''{}",
        disposition,
        rfc5987_encode_filename(filename)
    )
}

pub(crate) fn file_response(
    path: &Path,
    bytes: Vec<u8>,
    force_download: bool,
) -> Response {
    let content_type = content_type_for_path(path);
    let disposition = if !force_download && is_inline_content_type(content_type) {
        "inline"
    } else {
        "attachment"
    };
    let raw_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_string());
    let content_disposition = content_disposition_header(disposition, &raw_name);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::CONTENT_DISPOSITION, content_disposition)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

pub(crate) fn error_json(
    status: StatusCode,
    code: &'static str,
    message: impl Into<String>,
) -> Response {
    (status, axum::Json(json!({ "code": code, "message": message.into() }))).into_response()
}

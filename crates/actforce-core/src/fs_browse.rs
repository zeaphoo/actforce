//! Local directory browsing/creation for the unified web directory picker.
//!
//! Modelled after Pi Star's `/api/cwd/browse`: path normalization, directory-
//! only listing, hidden-folder filtering and single-segment creation. The real
//! authentication layer is the application-wide `/api` guard; handlers here
//! only touch the backend process's local filesystem.

use std::path::PathBuf;

use axum::extract::Query;
use axum::http::header::CACHE_CONTROL;
use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::channels::error::ChannelsError;
use crate::projects::{
    canonical_or_simplified, expand_tilde, home_dir, lexical_normalize, normalize_local_path,
};

pub fn router() -> Router {
    Router::new().route("/browse", get(browse).post(create_directory))
}

#[derive(Debug, Deserialize, Default)]
pub struct BrowseQuery {
    path: Option<String>,
    #[serde(rename = "showHidden")]
    show_hidden: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateDirBody {
    path: String,
    name: String,
}

fn no_store_json(value: Value) -> (StatusCode, HeaderMap, Json<Value>) {
    let mut headers = HeaderMap::new();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (StatusCode::OK, headers, Json(value))
}

/// Dot-prefixed names are hidden on every platform; Windows also has a hidden
/// file attribute for names without a leading dot.
fn is_hidden_directory(entry: &std::fs::DirEntry) -> bool {
    if entry.file_name().to_string_lossy().starts_with('.') {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        return entry
            .metadata()
            .map(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
            .unwrap_or(false);
    }
    #[cfg(not(windows))]
    false
}

/// Normalize a requested path for browsing. Missing/empty input starts from
/// the user's home directory; a path that does not exist returns 404.
fn resolve_browse_path(input: Option<&str>) -> Result<PathBuf, ChannelsError> {
    let start = match input.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => normalize_local_path(value),
        None => home_dir().ok_or_else(|| {
            ChannelsError::bad_request("invalid_path", "cannot resolve user home directory")
        })?,
    };
    let resolved = canonical_or_simplified(&start);
    if !resolved.is_dir() {
        return Err(ChannelsError::bad_request(
            "invalid_path",
            format!("directory does not exist: {}", resolved.display()),
        ));
    }
    Ok(resolved)
}

pub async fn browse(
    Query(query): Query<BrowseQuery>,
) -> Result<(StatusCode, HeaderMap, Json<Value>), ChannelsError> {
    let resolved = resolve_browse_path(query.path.as_deref())?;
    let home_path = home_dir().map(|path| canonical_or_simplified(&path).to_string_lossy().into_owned());
    let show_hidden = query
        .show_hidden
        .as_deref()
        .map(|value| matches!(value, "1" | "true" | "yes" | "on"))
        .unwrap_or(true);
    let browse_path = resolved.clone();
    let directories = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<Value>> {
        let mut directories = Vec::new();
        for entry in std::fs::read_dir(&browse_path)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            if !show_hidden && is_hidden_directory(&entry) {
                continue;
            }
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => continue,
            };
            let is_dir = file_type.is_dir() || (file_type.is_symlink() && path.is_dir());
            if !is_dir {
                continue;
            }
            let modified_ms = std::fs::metadata(&path)
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|elapsed| elapsed.as_millis() as u64);
            directories.push(json!({
                "name": entry.file_name().to_string_lossy(),
                "path": path.to_string_lossy(),
                "modifiedMs": modified_ms,
            }));
        }
        directories.sort_by(|a, b| {
            a.get("name")
                .and_then(Value::as_str)
                .cmp(&b.get("name").and_then(Value::as_str))
        });
        Ok(directories)
    })
    .await
    .map_err(|error| ChannelsError::internal(error.to_string()))?
    .map_err(|error| ChannelsError::internal(error.to_string()))?;

    Ok(no_store_json(json!({
        "path": resolved.to_string_lossy(),
        "homePath": home_path,
        "parentPath": resolved.parent().map(|parent| parent.to_string_lossy().into_owned()),
        "directories": directories,
    })))
}

pub async fn create_directory(
    Json(body): Json<CreateDirBody>,
) -> Result<(StatusCode, HeaderMap, Json<Value>), ChannelsError> {
    let parent = resolve_browse_path(Some(&body.path))?;
    let name = body.name.trim().to_string();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
    {
        return Err(ChannelsError::bad_request(
            "invalid_directory_name",
            "directory name must be a single folder name",
        ));
    }
    let target = parent.join(&name);
    let create_target = target.clone();
    match tokio::task::spawn_blocking(move || std::fs::create_dir(&create_target))
        .await
        .map_err(|error| ChannelsError::internal(error.to_string()))?
    {
        Ok(()) => {
            let created = canonical_or_simplified(&target);
            Ok(no_store_json(json!({
                "success": true,
                "path": created.to_string_lossy(),
            })))
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(ChannelsError::conflict(
                "directory_exists",
                "a file or directory with this name already exists",
            ))
        }
        Err(error) => Err(ChannelsError::internal(error.to_string())),
    }
}

/// Keep normalize helpers referenced for future path normalization callers.
#[allow(dead_code)]
fn _normalize_helpers(path: &str) -> PathBuf {
    lexical_normalize(&expand_tilde(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::Router;
    use tower::ServiceExt;

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Value) {
        let request = match body {
            Some(body) => Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string())),
            None => Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty()),
        }
        .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, headers, value)
    }

    #[tokio::test]
    async fn browse_hidden_toggle_create_and_errors() {
        let dir = std::env::temp_dir().join(format!("actforce-fs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("visible-child")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden-child")).unwrap();
        std::fs::write(dir.join("a-file.txt"), "x").unwrap();
        let app = Router::new().nest("/api/fs", router());

        let path = dir.to_string_lossy();
        let (status, headers, body) = call(
            &app,
            "GET",
            &format!("/api/fs/browse?path={}&showHidden=0", urlencoding(&path)),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(headers.get(CACHE_CONTROL).unwrap(), "no-store");
        assert_eq!(body["path"], path.as_ref());
        let names: Vec<&str> = body["directories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["visible-child"]);

        let (status, _, body) = call(
            &app,
            "GET",
            &format!("/api/fs/browse?path={}&showHidden=1", urlencoding(&path)),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["directories"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == ".hidden-child"));

        let (status, _, created) = call(
            &app,
            "POST",
            "/api/fs/browse",
            Some(json!({ "path": path, "name": "new-folder" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert!(std::path::Path::new(created["path"].as_str().unwrap()).is_dir());

        let (status, _, dup) = call(
            &app,
            "POST",
            "/api/fs/browse",
            Some(json!({ "path": path, "name": "new-folder" })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{dup}");

        let (status, _, bad) = call(
            &app,
            "POST",
            "/api/fs/browse",
            Some(json!({ "path": path, "name": "a/b" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

        let (status, _, missing) = call(
            &app,
            "GET",
            "/api/fs/browse?path=/no/such/directory/for/actforce",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn urlencoding(value: &str) -> String {
        value
            .bytes()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (byte as char).to_string()
                }
                other => format!("%{other:02X}"),
            })
            .collect()
    }
}

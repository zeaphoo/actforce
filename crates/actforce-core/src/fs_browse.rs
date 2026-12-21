use std::path::{Path, PathBuf};

use axum::extract::{Query, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::channels::error::ChannelsError;
use crate::config::CONFIG;
use crate::database::DbPool;
use crate::file_delivery::file_response;
use crate::projects::{
    canonical_or_simplified, expand_tilde, home_dir, lexical_normalize, normalize_local_path,
};

#[derive(Clone)]
pub struct FsBrowseState {
    pub db_pool: DbPool,
}

pub fn router() -> Router<FsBrowseState> {
    Router::new()
        .route("/browse", get(browse).post(create_directory))
        .route("/file", get(file_preview))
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

#[derive(Debug, Deserialize, Default)]
pub struct FileQuery {
    path: Option<String>,
    download: Option<String>,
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
    let home_path =
        home_dir().map(|path| canonical_or_simplified(&path).to_string_lossy().into_owned());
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

fn path_outside_allowed_roots() -> ChannelsError {
    ChannelsError::forbidden_code(
        "path_outside_allowed_roots",
        "Path is outside allowed roots",
    )
}

fn file_not_found() -> ChannelsError {
    ChannelsError::not_found_code("file_not_found", "File not found")
}

/// Allowed local roots: single-user project roots from SQLite plus chat
/// attachment storage and the disks tree. Missing roots are ignored (canonical
/// paths only).
pub(crate) async fn allowed_local_roots(pool: &DbPool) -> Result<Vec<PathBuf>, ChannelsError> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(projects) = crate::projects::list_projects_all(pool).await {
        for project in projects {
            roots.push(PathBuf::from(project.root_dir));
        }
    }
    roots.push(CONFIG.chat_attachments_dir.clone());
    roots.push(CONFIG.chat_files_dir.clone());
    roots.push(CONFIG.disks_dir.clone());

    let mut canonical_roots = Vec::new();
    for root in roots {
        if let Ok(canonical) = tokio::fs::canonicalize(&root).await {
            if !canonical_roots.iter().any(|existing| existing == &canonical) {
                canonical_roots.push(canonical);
            }
        }
    }
    Ok(canonical_roots)
}

fn force_download(value: Option<&str>) -> bool {
    value
        .map(str::trim)
        .map(|value| matches!(value.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

pub async fn file_preview(
    State(state): State<FsBrowseState>,
    Query(query): Query<FileQuery>,
) -> Result<Response, ChannelsError> {
    let raw_path = query
        .path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ChannelsError::bad_request("invalid_path", "path is required"))?;
    let requested = normalize_local_path(raw_path);
    let roots = allowed_local_roots(&state.db_pool).await?;
    if roots.is_empty() || !roots.iter().any(|root| requested.starts_with(root)) {
        return Err(path_outside_allowed_roots());
    }

    let canonical = match tokio::fs::canonicalize(&requested).await {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(file_not_found())
        }
        Err(_) => return Err(file_not_found()),
    };
    if !roots.iter().any(|root| canonical.starts_with(root)) {
        return Err(path_outside_allowed_roots());
    }
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|_| file_not_found())?;
    if !metadata.is_file() {
        return Err(file_not_found());
    }
    let bytes = tokio::fs::read(&canonical)
        .await
        .map_err(|error| ChannelsError::internal(error.to_string()))?;
    Ok(file_response(
        &canonical,
        bytes,
        force_download(query.download.as_deref()),
    ))
}

/// Keep normalize helpers referenced for future path normalization callers.
#[allow(dead_code)]
fn _normalize_helpers(path: &str) -> PathBuf {
    lexical_normalize(&expand_tilde(path))
}

/// Keep Path imported for helper signatures and tests.
#[allow(dead_code)]
fn _path_ref(path: &Path) -> &Path {
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use axum::Router;
    use sqlx::sqlite::SqlitePoolOptions;
    use tower::ServiceExt;

    async fn migrated_pool() -> DbPool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    fn app(pool: DbPool) -> Router {
        Router::new().nest(
            "/api/fs",
            router().with_state(FsBrowseState { db_pool: pool }),
        )
    }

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

    async fn call_bytes(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        let request = Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap()
            .to_vec();
        (status, headers, bytes)
    }

    #[tokio::test]
    async fn browse_hidden_toggle_create_and_errors() {
        let dir = std::env::temp_dir().join(format!("actforce-fs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("visible-child")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden-child")).unwrap();
        std::fs::write(dir.join("a-file.txt"), "x").unwrap();
        let app = app(migrated_pool().await);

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

    #[tokio::test]
    async fn file_preview_allows_project_roots_and_rejects_outside_paths() {
        let pool = migrated_pool().await;
        let project_dir = std::env::temp_dir().join(format!(
            "actforce-fs-project-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&project_dir).unwrap();
        let outside_dir = std::env::temp_dir().join(format!(
            "actforce-fs-outside-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&outside_dir).unwrap();
        crate::projects::create_project_record(
            &pool,
            project_dir.to_string_lossy().as_ref(),
            None,
        )
        .await
        .unwrap();
        let app = app(pool);

        let allowed_file = project_dir.join("hello 世界.txt");
        std::fs::write(&allowed_file, b"hello fs").unwrap();
        let encoded = urlencoding(&allowed_file.to_string_lossy());
        let (status, headers, bytes) =
            call_bytes(&app, &format!("/api/fs/file?path={}", encoded)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bytes, b"hello fs");
        assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "text/plain");
        let disposition = headers
            .get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(disposition.starts_with("inline; filename*=UTF-8''"));
        assert!(disposition.contains("hello%20%E4%B8%96%E7%95%8C.txt"));

        let (status, headers, _) = call_bytes(
            &app,
            &format!("/api/fs/file?path={}&download=1", encoded),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers
            .get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("attachment; filename*=UTF-8''"));

        // Missing file inside an allowed root -> 404 file_not_found.
        let missing = project_dir.join("missing.txt");
        let (status, _, body) = call(
            &app,
            "GET",
            &format!("/api/fs/file?path={}", urlencoding(&missing.to_string_lossy())),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["code"], "file_not_found");

        // Existing file outside every allowed root -> 403.
        let outside_file = outside_dir.join("secret.txt");
        std::fs::write(&outside_file, b"secret").unwrap();
        let (status, _, body) = call(
            &app,
            "GET",
            &format!(
                "/api/fs/file?path={}",
                urlencoding(&outside_file.to_string_lossy())
            ),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "path_outside_allowed_roots");

        // Parent traversal from inside an allowed root is rejected too.
        let traversal = PathBuf::from(format!(
            "{}/../{}",
            project_dir.to_string_lossy(),
            outside_dir.file_name().unwrap().to_string_lossy()
        ))
        .join("secret.txt");
        let (status, _, body) = call(
            &app,
            "GET",
            &format!("/api/fs/file?path={}", urlencoding(&traversal.to_string_lossy())),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "path_outside_allowed_roots");

        // Symlink inside an allowed root pointing outside is rejected.
        #[cfg(unix)]
        {
            let link = project_dir.join("link-outside.txt");
            std::os::unix::fs::symlink(&outside_file, &link).unwrap();
            let (status, _, body) = call(
                &app,
                "GET",
                &format!("/api/fs/file?path={}", urlencoding(&link.to_string_lossy())),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
            assert_eq!(body["code"], "path_outside_allowed_roots");
        }

        let _ = std::fs::remove_dir_all(&project_dir);
        let _ = std::fs::remove_dir_all(&outside_dir);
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

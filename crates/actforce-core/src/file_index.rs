//! Lightweight `@` file completion API.
//!
//! `GET /api/file-index` scans a session working directory (bounded) and
//! returns relative paths matching a fuzzy query. `GET /api/file-index/browse`
//! lists one directory for path-based completion (`./`, `../`, `~`, absolute).
//! Neither endpoint ever reads file contents.

use std::path::{Path, PathBuf};

use axum::extract::{Query, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use walkdir::WalkDir;

use crate::channels::error::ChannelsError;
use crate::database::DbPool;
use crate::projects::{expand_tilde, lexical_normalize, normalize_local_path};

const MAX_SCAN_ENTRIES: usize = 20_000;
const MAX_SCAN_DEPTH: usize = 16;
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;
const MAX_BROWSE_ENTRIES: usize = 500;

const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".idea",
    ".vscode",
    ".next",
    ".nuxt",
    ".cache",
    ".turbo",
    ".venv",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "coverage",
    "venv",
    "env",
    "__pycache__",
    ".pytest_cache",
];

#[derive(Clone)]
pub struct FileIndexState {
    pub db_pool: DbPool,
}

pub fn router() -> Router<FileIndexState> {
    Router::new()
        .route("/", get(file_index))
        .route("/browse", get(browse_directory))
}

#[derive(Debug, Deserialize, Default)]
pub struct IndexQuery {
    cwd: Option<String>,
    q: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
pub struct BrowseQuery {
    cwd: Option<String>,
    path: Option<String>,
}

#[derive(Debug, Clone)]
struct IndexEntry {
    path: String,
    is_dir: bool,
}

fn no_store_json(value: Value) -> (StatusCode, HeaderMap, Json<Value>) {
    let mut headers = HeaderMap::new();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (StatusCode::OK, headers, Json(value))
}

fn invalid_cwd(message: impl Into<String>) -> ChannelsError {
    ChannelsError::bad_request("invalid_cwd", message)
}

fn invalid_path(message: impl Into<String>) -> ChannelsError {
    ChannelsError::bad_request("invalid_path", message)
}

fn outside_allowed_roots() -> ChannelsError {
    ChannelsError::forbidden_code(
        "path_outside_allowed_roots",
        "Path is outside allowed roots",
    )
}

/// Resolve the session cwd and make sure it exists and sits inside a known
/// project/storage root. Canonicalization resolves symlinks and `..` before the
/// prefix check, so traversal cannot escape the allowed roots.
async fn resolve_allowed_cwd(pool: &DbPool, raw: Option<&str>) -> Result<PathBuf, ChannelsError> {
    let raw = raw
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid_cwd("cwd is required"))?;
    if raw.contains('\0') {
        return Err(invalid_cwd("cwd contains invalid characters"));
    }
    let requested = normalize_local_path(raw);
    let canonical = tokio::fs::canonicalize(&requested).await.map_err(|_| {
        invalid_cwd(format!("directory does not exist: {}", requested.display()))
    })?;
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|_| invalid_cwd(format!("directory does not exist: {}", requested.display())))?;
    if !metadata.is_dir() {
        return Err(invalid_cwd(format!(
            "not a directory: {}",
            requested.display()
        )));
    }
    let roots = crate::fs_browse::allowed_local_roots(pool).await?;
    if roots.is_empty() || !roots.iter().any(|root| canonical.starts_with(root)) {
        return Err(outside_allowed_roots());
    }
    Ok(canonical)
}

/// Resolve a cwd-relative or absolute/~/ path for directory browsing. `cwd`
/// itself is validated as above; the target may intentionally point outside
/// the cwd (`../`, sibling folder, `~`, absolute path) but must resolve to an
/// existing directory. Only directory entry names/types are returned.
async fn resolve_browse_target(
    pool: &DbPool,
    raw_cwd: Option<&str>,
    raw_path: Option<&str>,
) -> Result<(PathBuf, PathBuf), ChannelsError> {
    let base = resolve_allowed_cwd(pool, raw_cwd).await?;
    let raw_path = raw_path.map(str::trim).filter(|value| !value.is_empty());
    let target = match raw_path {
        None | Some(".") => base.clone(),
        Some(value) => {
            if value.contains('\0') {
                return Err(invalid_path("path contains invalid characters"));
            }
            if value == "~" || value.starts_with("~/") || value.starts_with("~\\") {
                normalize_local_path(value)
            } else {
                let expanded = expand_tilde(value);
                if expanded.is_absolute() {
                    lexical_normalize(&expanded)
                } else {
                    lexical_normalize(&base.join(expanded))
                }
            }
        }
    };
    let canonical = tokio::fs::canonicalize(&target).await.map_err(|_| {
        invalid_path(format!("directory does not exist: {}", target.display()))
    })?;
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|_| invalid_path(format!("directory does not exist: {}", target.display())))?;
    if !metadata.is_dir() {
        return Err(invalid_path(format!(
            "not a directory: {}",
            target.display()
        )));
    }
    Ok((base, canonical))
}

fn is_ignored_dir_name(name: &str) -> bool {
    name.starts_with('.') || IGNORED_DIRS.iter().any(|ignored| *ignored == name)
}

fn scan_entries(root: &Path) -> (Vec<IndexEntry>, bool) {
    let mut entries = Vec::new();
    let mut truncated = false;
    let walker = WalkDir::new(root)
        .max_depth(MAX_SCAN_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            if entry.file_type().is_dir() && is_ignored_dir_name(&name) {
                return false;
            }
            true
        });

    for entry in walker {
        if entries.len() >= MAX_SCAN_ENTRIES {
            truncated = true;
            break;
        }
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if entry.depth() == 0 || entry.path_is_symlink() {
            continue;
        }
        let file_type = entry.file_type();
        if !file_type.is_file() && !file_type.is_dir() {
            continue;
        }
        let relative = match entry.path().strip_prefix(root) {
            Ok(relative) => relative,
            Err(_) => continue,
        };
        let path = relative
            .to_string_lossy()
            .replace('\\', "/");
        if path.is_empty() {
            continue;
        }
        entries.push(IndexEntry {
            path,
            is_dir: file_type.is_dir(),
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    (entries, truncated)
}

/// Fuzzy score: substring matches beat subsequence matches; basename matches
/// and suffix matches get a small boost. `None` means no match.
pub(crate) fn fuzzy_score(query: &str, candidate: &str) -> Option<i64> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let haystack = candidate.to_lowercase();
    if let Some(pos) = haystack.find(&query) {
        let mut score = 1000 - (pos.min(800) as i64);
        let basename_start = haystack.rfind('/').map(|index| index + 1).unwrap_or(0);
        if pos == basename_start {
            score += 300;
        }
        if pos + query.len() == haystack.len() {
            score += 100;
        }
        return Some(score);
    }

    let query_chars: Vec<char> = query.chars().collect();
    let mut matched = 0usize;
    let mut streak = 0i64;
    let mut first_index = 0i64;
    let mut score = 0i64;
    for (index, ch) in haystack.chars().enumerate() {
        if matched < query_chars.len() && ch == query_chars[matched] {
            if matched == 0 {
                first_index = index as i64;
            }
            matched += 1;
            score += 10 + streak;
            streak += 4;
            if matched == query_chars.len() {
                break;
            }
        } else {
            streak = 0;
        }
    }
    if matched == query_chars.len() {
        Some(score - first_index.min(400))
    } else {
        None
    }
}

/// Build/query the bounded file index for a session cwd.
pub async fn file_index(
    State(state): State<FileIndexState>,
    Query(query): Query<IndexQuery>,
) -> Result<(StatusCode, HeaderMap, Json<Value>), ChannelsError> {
    let cwd = resolve_allowed_cwd(&state.db_pool, query.cwd.as_deref()).await?;
    let limit = query
        .limit
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT);
    let q = query.q.unwrap_or_default().trim().to_string();
    let scan_root = cwd.clone();
    let (entries, scanned_truncated) = tokio::task::spawn_blocking(move || scan_entries(&scan_root))
        .await
        .map_err(|error| ChannelsError::internal(error.to_string()))?;

    let mut scored: Vec<(i64, IndexEntry)> = entries
        .into_iter()
        .filter_map(|entry| {
            fuzzy_score(&q, &entry.path).map(|score| (score, entry))
        })
        .collect();
    if !q.is_empty() {
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.path.cmp(&b.1.path))
        });
    }
    let total_matches = scored.len();
    let items: Vec<Value> = scored
        .into_iter()
        .take(limit)
        .map(|(_, entry)| {
            json!({
                "path": entry.path,
                "type": if entry.is_dir { "dir" } else { "file" },
                "isDir": entry.is_dir,
            })
        })
        .collect();
    let paths: Vec<String> = items
        .iter()
        .filter_map(|item| {
            let path = item.get("path").and_then(Value::as_str)?;
            let is_dir = item.get("isDir").and_then(Value::as_bool).unwrap_or(false);
            Some(if is_dir { format!("{path}/") } else { path.to_string() })
        })
        .collect();

    Ok(no_store_json(json!({
        "cwd": cwd.to_string_lossy(),
        "query": q,
        "limit": limit,
        "total": total_matches,
        "truncated": scanned_truncated || total_matches > items.len(),
        "items": items,
        "paths": paths,
    })))
}

/// List one directory for path-based `@` completion. Returns names/types only.
pub async fn browse_directory(
    State(state): State<FileIndexState>,
    Query(query): Query<BrowseQuery>,
) -> Result<(StatusCode, HeaderMap, Json<Value>), ChannelsError> {
    let (cwd, target) = resolve_browse_target(
        &state.db_pool,
        query.cwd.as_deref(),
        query.path.as_deref(),
    )
    .await?;
    let list_path = target.clone();
    let (entries, truncated) = tokio::task::spawn_blocking(move || -> std::io::Result<(Vec<Value>, bool)> {
        let mut entries = Vec::new();
        let mut truncated = false;
        for entry in std::fs::read_dir(&list_path)? {
            if entries.len() >= MAX_BROWSE_ENTRIES {
                truncated = true;
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => continue,
            };
            let is_dir = file_type.is_dir() || (file_type.is_symlink() && path.is_dir());
            let name = entry.file_name().to_string_lossy().into_owned();
            entries.push(json!({
                "name": name,
                "type": if is_dir { "dir" } else { "file" },
                "isDir": is_dir,
                "isSymlink": file_type.is_symlink(),
            }));
        }
        entries.sort_by(|a, b| {
            let a_dir = a.get("isDir").and_then(Value::as_bool).unwrap_or(false);
            let b_dir = b.get("isDir").and_then(Value::as_bool).unwrap_or(false);
            b_dir
                .cmp(&a_dir)
                .then_with(|| {
                    let a_name = a.get("name").and_then(Value::as_str).unwrap_or("");
                    let b_name = b.get("name").and_then(Value::as_str).unwrap_or("");
                    a_name.to_lowercase().cmp(&b_name.to_lowercase())
                })
        });
        Ok((entries, truncated))
    })
    .await
    .map_err(|error| ChannelsError::internal(error.to_string()))?
    .map_err(|error| ChannelsError::internal(error.to_string()))?;

    Ok(no_store_json(json!({
        "cwd": cwd.to_string_lossy(),
        "path": target.to_string_lossy(),
        "parent": target.parent().map(|parent| parent.to_string_lossy().into_owned()),
        "entries": entries,
        "truncated": truncated,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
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
            "/api/file-index",
            router().with_state(FileIndexState { db_pool: pool }),
        )
    }

    async fn call(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Value) {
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
            .unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, headers, value)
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

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("actforce-{name}-{}", uuid::Uuid::new_v4()))
    }

    #[tokio::test]
    async fn index_lists_relative_paths_filters_and_ignores_large_dirs() {
        let pool = migrated_pool().await;
        let root = temp_dir("index-root");
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(root.join(".git/objects")).unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::create_dir_all(root.join("dist/assets")).unwrap();
        std::fs::create_dir_all(root.join(".hidden-dir")).unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn lib() {}").unwrap();
        std::fs::write(root.join("src/nested/mod.rs"), "").unwrap();
        std::fs::write(root.join("README.md"), "readme").unwrap();
        std::fs::write(root.join("node_modules/pkg/index.js"), "").unwrap();
        std::fs::write(root.join(".git/config"), "").unwrap();
        std::fs::write(root.join("target/debug/app"), "").unwrap();
        std::fs::write(root.join("dist/assets/app.js"), "").unwrap();
        std::fs::write(root.join(".hidden-dir/secret.txt"), "").unwrap();
        crate::projects::create_project_record(&pool, root.to_string_lossy().as_ref(), None)
            .await
            .unwrap();
        let app = app(pool);

        let cwd = urlencoding(&root.to_string_lossy());
        let (status, headers, body) = call(
            &app,
            &format!("/api/file-index?cwd={cwd}&limit=100"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(headers.get(CACHE_CONTROL).unwrap(), "no-store");
        let paths: Vec<&str> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["path"].as_str().unwrap())
            .collect();
        assert!(paths.contains(&"src"));
        assert!(paths.contains(&"src/main.rs"));
        assert!(paths.contains(&"src/nested/mod.rs"));
        assert!(paths.contains(&"README.md"));
        for ignored in [
            "node_modules",
            "node_modules/pkg/index.js",
            ".git",
            ".git/config",
            "target",
            "target/debug/app",
            "dist",
            "dist/assets/app.js",
            ".hidden-dir",
        ] {
            assert!(!paths.contains(&ignored), "unexpected ignored path {ignored}: {paths:?}");
        }
        // Directory entries are flagged and the flat path list appends `/`.
        let src = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["path"] == "src")
            .unwrap();
        assert_eq!(src["isDir"], true);
        assert!(body["paths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|path| path == "src/"));

        // Fuzzy subsequence + substring matching.
        let (status, _, body) = call(
            &app,
            &format!("/api/file-index?cwd={cwd}&q={}", urlencoding("mn")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let paths: Vec<&str> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["path"].as_str().unwrap())
            .collect();
        assert!(paths.contains(&"src/main.rs"), "{paths:?}");

        let (status, _, body) = call(
            &app,
            &format!("/api/file-index?cwd={cwd}&q={}", urlencoding("read")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["items"][0]["path"], "README.md");

        // Return limit is clamped and applied.
        let (status, _, body) = call(
            &app,
            &format!("/api/file-index?cwd={cwd}&limit=1"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        assert_eq!(body["truncated"], true);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn index_rejects_missing_and_outside_cwds() {
        let pool = migrated_pool().await;
        let allowed = temp_dir("index-allowed");
        let outside = temp_dir("index-outside");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        crate::projects::create_project_record(&pool, allowed.to_string_lossy().as_ref(), None)
            .await
            .unwrap();
        let app = app(pool);

        let (status, _, body) = call(
            &app,
            &format!("/api/file-index?cwd={}", urlencoding(&outside.to_string_lossy())),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "path_outside_allowed_roots");

        // Traversal from an allowed root to the outside directory is rejected.
        let traversal = format!("{}/../{}", allowed.to_string_lossy(), outside.file_name().unwrap().to_string_lossy());
        let (status, _, body) = call(
            &app,
            &format!("/api/file-index?cwd={}", urlencoding(&traversal)),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "path_outside_allowed_roots");

        let missing = allowed.join("does-not-exist");
        let (status, _, body) = call(
            &app,
            &format!("/api/file-index?cwd={}", urlencoding(&missing.to_string_lossy())),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "invalid_cwd");

        let (status, _, body) = call(&app, "/api/file-index").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

        let _ = std::fs::remove_dir_all(&allowed);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[tokio::test]
    async fn browse_lists_relative_parent_and_absolute_directories() {
        let pool = migrated_pool().await;
        let root = temp_dir("browse-root");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("a/note.txt"), "do not include file contents").unwrap();
        std::fs::write(root.join("a/b/inner.txt"), "inner").unwrap();
        crate::projects::create_project_record(&pool, root.to_string_lossy().as_ref(), None)
            .await
            .unwrap();
        let app = app(pool);

        let cwd = urlencoding(&root.join("a").to_string_lossy());
        let (status, _, body) = call(
            &app,
            &format!("/api/file-index/browse?cwd={cwd}&path=.."),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let entries = body["entries"].as_array().unwrap();
        let names: Vec<&str> = entries
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"a"), "{names:?}");
        // No file content leaks into the listing.
        assert!(!body.to_string().contains("do not include file contents"));

        let (status, _, body) = call(
            &app,
            &format!("/api/file-index/browse?cwd={cwd}&path=./b"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let inner = body["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "inner.txt")
            .unwrap();
        assert_eq!(inner["isDir"], false);
        assert_eq!(inner["type"], "file");

        // Absolute path browsing works even outside the current cwd.
        let absolute = root.join("a/b");
        let (status, _, body) = call(
            &app,
            &format!(
                "/api/file-index/browse?cwd={cwd}&path={}",
                urlencoding(&absolute.to_string_lossy())
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == "inner.txt"));

        // A file target is rejected (only directories can be listed).
        let (status, _, body) = call(
            &app,
            &format!(
                "/api/file-index/browse?cwd={cwd}&path={}",
                urlencoding(&root.join("a/note.txt").to_string_lossy())
            ),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "invalid_path");

        let (status, _, body) = call(
            &app,
            &format!("/api/file-index/browse?cwd={cwd}&path=missing"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fuzzy_score_handles_contains_and_subsequence() {
        assert_eq!(fuzzy_score("", "src/main.rs"), Some(0));
        assert!(fuzzy_score("main", "src/main.rs").unwrap() > fuzzy_score("mnr", "src/main.rs").unwrap());
        assert!(fuzzy_score("smr", "src/main.rs").is_some());
        assert!(fuzzy_score("main", "src/main.rs").unwrap() > fuzzy_score("main", "src/domain.rs").unwrap());
        assert_eq!(fuzzy_score("xyz", "src/main.rs"), None);
    }
}

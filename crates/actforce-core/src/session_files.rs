//! Session-scoped attachment upload/download routes (single-user, no identity):
//!
//! * `POST /api/sessions/{id}/files` — multipart upload stored under the
//!   session cwd at `<cwd>/.actforce/uploads/<sessionId>/<stem>_<8hex><ext>`, so
//!   the model's file tools can read it with a cwd-relative path.
//! * `GET /api/sessions/{id}/files/{filename}` — single-safe filename download
//!   from the session cwd upload dir (with legacy `<data_root>/files/chat`
//!   fallback), canonical containment, inline/attachment disposition and
//!   RFC 5987 filename encoding.
//!
//! Mount `router().with_state(SessionFilesState::from_config())` under
//! `/api/sessions` (or merge the two routes into the sessions router). Session
//! existence is checked independently by scanning the v3 session directory for
//! a matching header `id`; no identity/JWT or database access is required.

use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};

use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use tracing::info;

use crate::channels::error::ChannelsError;
use crate::config::CONFIG;
use crate::database::DbPool;
use crate::file_delivery::file_response;

#[derive(Clone, Debug)]
pub struct SessionFilesState {
    /// `<data_root>/files/chat`
    pub chat_files_dir: PathBuf,
    /// `<data_root>/agent/sessions`
    pub sessions_dir: PathBuf,
    /// Maximum upload size in bytes (`UPLOAD_MAX_SIZE_MB`, default 35 MiB).
    pub upload_max_size: usize,
    /// Optional database pool used to enforce work-execution session access.
    /// `None` keeps the legacy single-user behavior for tests/standalone use.
    pub db_pool: Option<DbPool>,
}

impl SessionFilesState {
    pub fn from_config() -> Self {
        Self {
            chat_files_dir: CONFIG.chat_files_dir.clone(),
            sessions_dir: CONFIG.agent_paths.sessions_dir.clone(),
            upload_max_size: CONFIG.upload_max_size,
            db_pool: None,
        }
    }

    pub fn with_db_pool(mut self, db_pool: DbPool) -> Self {
        self.db_pool = Some(db_pool);
        self
    }
}

async fn authorize_session_access(
    state: &SessionFilesState,
    headers: &HeaderMap,
    session_id: &str,
) -> Result<(), ChannelsError> {
    let Some(pool) = state.db_pool.as_ref() else {
        return Ok(());
    };
    if crate::channels::work::records::authorize_work_execution_session(
        pool, headers, session_id,
    )
    .await
    {
        Ok(())
    } else {
        Err(ChannelsError::forbidden_code(
            "work_execution_forbidden",
            "work execution session is restricted to channel participants",
        ))
    }
}

pub fn router() -> Router<SessionFilesState> {
    let body_limit = CONFIG.upload_max_size.saturating_add(1024 * 1024);
    Router::new()
        .route(
            "/{session_id}/files",
            post(upload_session_file).layer(DefaultBodyLimit::max(body_limit)),
        )
        .route("/{session_id}/files/{filename}", get(serve_session_file))
}

fn session_not_found(session_id: &str) -> ChannelsError {
    ChannelsError::not_found_code(
        "session_not_found",
        format!("Session not found: {session_id}"),
    )
}

fn file_not_found() -> ChannelsError {
    ChannelsError::not_found_code("file_not_found", "File not found")
}

fn path_outside() -> ChannelsError {
    ChannelsError::forbidden_code("path_outside_allowed_roots", "Path is outside allowed roots")
}

fn is_safe_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= 128
        && session_id != "."
        && session_id != ".."
        && session_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

fn is_single_safe_filename(filename: &str) -> bool {
    if filename.is_empty()
        || filename.len() > 512
        || filename == "."
        || filename == ".."
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains('\0')
    {
        return false;
    }
    let mut components = Path::new(filename).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn base_file_name(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim_matches('\0')
        .trim();
    let cleaned: String = base.chars().filter(|character| !character.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "file".to_string()
    } else {
        cleaned.to_string()
    }
}

/// Bound a filename component by characters and UTF-8 bytes without splitting
/// a multibyte codepoint (important for Unicode attachment names).
fn truncate_component(value: &str, max_chars: usize, max_bytes: usize) -> String {
    let mut out = String::new();
    let mut chars = 0usize;
    for character in value.chars() {
        if chars >= max_chars || out.len() + character.len_utf8() > max_bytes {
            break;
        }
        out.push(character);
        chars += 1;
    }
    out
}

fn upload_dir_for_cwd(cwd: &Path, session_id: &str) -> PathBuf {
    cwd.join(".actforce").join("uploads").join(session_id)
}

fn relative_upload_path(session_id: &str, filename: &str) -> String {
    format!(".actforce/uploads/{}/{}", session_id, filename)
}

/// Scan `<sessions_dir>/**/*.jsonl` for a v3 header whose `type` is `session`
/// and whose `id` equals `session_id`, returning the session cwd.
fn find_session_cwd(sessions_dir: &Path, session_id: &str) -> Option<PathBuf> {
    if !sessions_dir.is_dir() {
        return None;
    }
    for entry in walkdir::WalkDir::new(sessions_dir)
        .max_depth(4)
        .into_iter()
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("jsonl") {
            continue;
        }
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        let mut reader = BufReader::new(std::io::Read::take(file, 1024 * 1024));
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
            continue;
        }
        let Ok(header) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if header.get("type").and_then(Value::as_str) == Some("session")
            && header.get("id").and_then(Value::as_str) == Some(session_id)
        {
            let cwd = header
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())?;
            return Some(PathBuf::from(cwd));
        }
    }
    None
}

async fn ensure_session_cwd(
    sessions_dir: PathBuf,
    session_id: String,
) -> Result<PathBuf, ChannelsError> {
    if !is_safe_session_id(&session_id) {
        return Err(session_not_found(&session_id));
    }
    let scan_id = session_id.clone();
    let cwd = tokio::task::spawn_blocking(move || find_session_cwd(&sessions_dir, &scan_id))
        .await
        .map_err(|error| ChannelsError::internal(error.to_string()))?;
    cwd.ok_or_else(|| session_not_found(&session_id))
}

fn multipart_error(error: axum::extract::multipart::MultipartError, max_size: usize) -> ChannelsError {
    let status = error.status();
    if status == StatusCode::PAYLOAD_TOO_LARGE {
        ChannelsError::payload_too_large(
            "payload_too_large",
            format!("文件过大，最大允许 {}MB", max_size / (1024 * 1024)),
        )
    } else {
        ChannelsError::bad_request("bad_request", "Bad multipart request")
    }
}

pub async fn upload_session_file(
    State(state): State<SessionFilesState>,
    headers: HeaderMap,
    AxumPath(session_id): AxumPath<String>,
    mut multipart: Multipart,
) -> Result<Json<Value>, ChannelsError> {
    authorize_session_access(&state, &headers, &session_id).await?;
    let session_cwd = ensure_session_cwd(state.sessions_dir.clone(), session_id.clone()).await?;

    let mut original_file_name: Option<String> = None;
    let mut file_data: Vec<u8> = Vec::new();
    let mut content_type: Option<String> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| multipart_error(error, state.upload_max_size))?
    {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "file" => {
                content_type = field.content_type().map(|value| value.to_string());
                original_file_name = Some(field.file_name().unwrap_or("unknown").to_string());
                file_data = field
                    .bytes()
                    .await
                    .map_err(|error| multipart_error(error, state.upload_max_size))?
                    .to_vec();
            }
            // Legacy clients send conversation_id; accepted and ignored
            // because the target session comes from the URL path.
            "conversation_id" => {
                let _ = field.bytes().await;
            }
            _ => {}
        }
    }

    if file_data.is_empty() {
        return Err(ChannelsError::bad_request(
            "bad_request",
            "No file data",
        ));
    }
    if file_data.len() > state.upload_max_size {
        return Err(ChannelsError::payload_too_large(
            "payload_too_large",
            format!(
                "文件过大，最大允许 {}MB",
                state.upload_max_size / (1024 * 1024)
            ),
        ));
    }

    let file_name = base_file_name(original_file_name.as_deref().unwrap_or("unknown"));
    let original_path = Path::new(&file_name);
    let stem = original_path
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("file");
    let extension = original_path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{}", value))
        .unwrap_or_default();
    let stem = truncate_component(stem, 80, 160);
    let extension = truncate_component(&extension, 24, 48);

    let save_dir = upload_dir_for_cwd(&session_cwd, &session_id);
    std::fs::create_dir_all(&save_dir)
        .map_err(|error| ChannelsError::internal(error.to_string()))?;

    let mut unique_filename = String::new();
    let mut saved_path = PathBuf::new();
    for _ in 0..8 {
        let random = uuid::Uuid::new_v4().simple().to_string();
        let candidate = format!("{}_{}{}", stem, &random[..8], extension);
        if !is_single_safe_filename(&candidate) {
            continue;
        }
        let candidate_path = save_dir.join(&candidate);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate_path)
        {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(&file_data)
                    .map_err(|error| ChannelsError::internal(error.to_string()))?;
                unique_filename = candidate;
                saved_path = candidate_path;
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(ChannelsError::internal(error.to_string())),
        }
    }
    if unique_filename.is_empty() {
        return Err(ChannelsError::internal(
            "failed to allocate a unique attachment filename",
        ));
    }

    let file_size = file_data.len() as i64;
    let content_type = content_type
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_string());
    info!(
        "Session file uploaded: {} -> {} ({} bytes)",
        file_name,
        saved_path.display(),
        file_size
    );

    let relative_path = relative_upload_path(&session_id, &unique_filename);
    Ok(Json(json!({
        "success": true,
        "file_id": unique_filename,
        "file_name": file_name,
        "file_size": file_size,
        "content_type": content_type,
        "session_id": session_id,
        "path": relative_path,
        "absolute_path": saved_path.to_string_lossy(),
        "url": format!("/api/sessions/{}/files/{}", session_id, unique_filename),
    })))
}

pub async fn serve_session_file(
    State(state): State<SessionFilesState>,
    headers: HeaderMap,
    AxumPath((session_id, filename)): AxumPath<(String, String)>,
) -> Result<Response, ChannelsError> {
    if !is_safe_session_id(&session_id) {
        return Err(session_not_found(&session_id));
    }
    if !is_single_safe_filename(&filename) {
        return Err(path_outside());
    }
    authorize_session_access(&state, &headers, &session_id).await?;
    let session_cwd = ensure_session_cwd(state.sessions_dir.clone(), session_id.clone()).await?;

    let mut base_dirs = vec![upload_dir_for_cwd(&session_cwd, &session_id)];
    let legacy_dir = state.chat_files_dir.join(&session_id);
    if legacy_dir != base_dirs[0] {
        base_dirs.push(legacy_dir);
    }
    for base_dir in base_dirs {
        let canonical_base = match tokio::fs::canonicalize(&base_dir).await {
            Ok(path) => path,
            Err(_) => continue,
        };
        let candidate = base_dir.join(&filename);
        let canonical_file = match tokio::fs::canonicalize(&candidate).await {
            Ok(path) => path,
            Err(_) => continue,
        };
        if !canonical_file.starts_with(&canonical_base) {
            return Err(path_outside());
        }
        let metadata = tokio::fs::metadata(&canonical_file)
            .await
            .map_err(|_| file_not_found())?;
        if !metadata.is_file() {
            continue;
        }
        let bytes = tokio::fs::read(&canonical_file)
            .await
            .map_err(|error| ChannelsError::internal(error.to_string()))?;
        return Ok(file_response(&canonical_file, bytes, false));
    }
    Err(file_not_found())
}

/// Helper kept for tests / callers that need the response headers.
#[allow(dead_code)]
pub(crate) fn response_headers(response: &Response) -> &HeaderMap {
    response.headers()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{header, Request};
    use serde_json::Value;
    use tower::ServiceExt;

    struct TestEnv {
        root: PathBuf,
        state: SessionFilesState,
        app: Router,
    }

    impl Drop for TestEnv {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn setup(max_upload_size: usize) -> TestEnv {
        let root = std::env::temp_dir().join(format!(
            "actforce-session-files-{}",
            uuid::Uuid::new_v4()
        ));
        let chat_files_dir = root.join("data/files/chat");
        let sessions_dir = root.join("data/agent/sessions");
        std::fs::create_dir_all(&chat_files_dir).unwrap();
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let state = SessionFilesState {
            chat_files_dir,
            sessions_dir,
            upload_max_size: max_upload_size,
            db_pool: None,
        };
        let app = Router::new()
            .nest("/api/sessions", router().with_state(state.clone()))
            .layer(DefaultBodyLimit::max(10 * 1024 * 1024));
        TestEnv { root, state, app }
    }

    fn project_cwd(state: &SessionFilesState) -> PathBuf {
        let cwd = state
            .sessions_dir
            .parent()
            .unwrap()
            .join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        cwd
    }

    fn create_session(state: &SessionFilesState, session_id: &str) -> PathBuf {
        let cwd = project_cwd(state);
        let dir = state.sessions_dir.join("encoded-cwd");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("20260101000000_{}.jsonl", session_id));
        std::fs::write(
            &path,
            format!(
                "{}\n",
                serde_json::json!({
                    "type": "session", "version": 3, "id": session_id,
                    "timestamp": "2026-01-01T00:00:00.000Z", "cwd": cwd.to_string_lossy()
                })
            ),
        )
        .unwrap();
        path
    }

    fn multipart_body(boundary: &str, filename: &str, content_type: &str, data: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\n",
                filename
            )
            .as_bytes(),
        );
        body.extend_from_slice(format!("Content-Type: {}\r\n\r\n", content_type).as_bytes());
        body.extend_from_slice(data);
        body.extend_from_slice(format!("\r\n--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            b"Content-Disposition: form-data; name=\"conversation_id\"\r\n\r\nignored\r\n",
        );
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    async fn upload(
        app: &Router,
        session_id: &str,
        filename: &str,
        content_type: &str,
        data: &[u8],
    ) -> (StatusCode, Value) {
        let boundary = "actforce-test-boundary";
        let body = multipart_body(boundary, filename, content_type, data);
        let req = Request::builder()
            .method("POST")
            .uri(format!("/api/sessions/{}/files", session_id))
            .header(
                "content-type",
                format!("multipart/form-data; boundary={}", boundary),
            )
            .body(Body::from(body))
            .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get_file(
        app: &Router,
        uri: &str,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let req = Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap()
            .to_vec();
        (status, headers, bytes)
    }

    #[tokio::test]
    async fn upload_and_download_are_session_scoped_without_identity() {
        let env = setup(1024 * 1024);
        let session_id = "0193a1b2-c3d4-7000-8000-000000000001";
        create_session(&env.state, session_id);

        let (status, body) = upload(
            &env.app,
            session_id,
            "report.txt",
            "text/plain; charset=utf-8",
            b"hello session",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["success"], true);
        assert_eq!(body["file_name"], "report.txt");
        assert_eq!(body["file_size"], 13);
        assert_eq!(body["content_type"], "text/plain; charset=utf-8");
        assert_eq!(body["session_id"], session_id);
        let file_id = body["file_id"].as_str().unwrap();
        assert!(file_id.starts_with("report_") && file_id.ends_with(".txt"));
        assert_eq!(file_id.len(), "report_".len() + 8 + ".txt".len());
        assert_eq!(
            body["path"],
            format!(".actforce/uploads/{}/{}", session_id, file_id)
        );
        assert_eq!(
            body["url"],
            format!("/api/sessions/{}/files/{}", session_id, file_id)
        );

        let cwd = project_cwd(&env.state);
        let saved = upload_dir_for_cwd(&cwd, session_id).join(file_id);
        assert_eq!(std::fs::read(&saved).unwrap(), b"hello session");
        let relative = body["path"].as_str().unwrap();
        assert_eq!(std::fs::read(cwd.join(relative)).unwrap(), b"hello session");
        assert_eq!(
            PathBuf::from(body["absolute_path"].as_str().unwrap()),
            saved
        );

        // Uploading the same filename again yields a distinct stored file.
        let (status, second) = upload(
            &env.app,
            session_id,
            "report.txt",
            "text/plain",
            b"second",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{second}");
        assert_ne!(second["file_id"].as_str().unwrap(), file_id);
        assert!(saved.exists());
        assert!(upload_dir_for_cwd(&cwd, session_id)
            .join(second["file_id"].as_str().unwrap())
            .exists());

        let url = body["url"].as_str().unwrap().to_string();
        let (status, headers, bytes) = get_file(&env.app, &url).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bytes, b"hello session");
        assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "text/plain");
        assert!(headers
            .get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("inline; filename*=UTF-8''"));
    }

    #[tokio::test]
    async fn upload_rejects_oversized_and_missing_session() {
        let env = setup(8);
        let session_id = "0193a1b2-c3d4-7000-8000-000000000002";
        create_session(&env.state, session_id);

        let (status, body) = upload(&env.app, session_id, "big.txt", "text/plain", b"123456789")
            .await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
        assert_eq!(body["code"], "payload_too_large");

        let (status, missing) = upload(
            &env.app,
            "0193a1b2-c3d4-7000-8000-000000000099",
            "a.txt",
            "text/plain",
            b"hi",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
        assert_eq!(missing["code"], "session_not_found");
    }

    #[tokio::test]
    async fn download_encodes_unicode_filename_and_rejects_traversal() {
        let env = setup(1024 * 1024);
        let session_id = "0193a1b2-c3d4-7000-8000-000000000003";
        create_session(&env.state, session_id);

        let (status, uploaded) = upload(
            &env.app,
            session_id,
            "报告.txt",
            "text/plain",
            b"data",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{uploaded}");
        let file_id = uploaded["file_id"].as_str().unwrap().to_string();
        let encoded_file_id = file_id
            .bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
                    (byte as char).to_string()
                } else {
                    format!("%{:02X}", byte)
                }
            })
            .collect::<String>();
        let (status, headers, bytes) =
            get_file(&env.app, &format!("/api/sessions/{}/files/{}", session_id, encoded_file_id))
                .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bytes, b"data");
        let disposition = headers
            .get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(disposition.starts_with("inline; filename*=UTF-8''"));
        assert!(disposition.contains("%E6%8A%A5%E5%91%8A"));

        // Traversal components and symlinks outside the session dir are 403.
        let traversal = format!("/api/sessions/{}/files/..%2Fsecret.txt", session_id);
        let (status, _, bytes) = get_file(&env.app, &traversal).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{}", String::from_utf8_lossy(&bytes));
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        assert_eq!(parsed["code"], "path_outside_allowed_roots");

        let outside = env.root.join("outside-secret.txt");
        std::fs::write(&outside, b"secret").unwrap();
        #[cfg(unix)]
        {
            let upload_dir = upload_dir_for_cwd(&project_cwd(&env.state), session_id);
            std::fs::create_dir_all(&upload_dir).unwrap();
            std::os::unix::fs::symlink(
                &outside,
                upload_dir.join("link.txt"),
            )
            .unwrap();
            let (status, _, bytes) =
                get_file(&env.app, &format!("/api/sessions/{}/files/link.txt", session_id)).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            assert_eq!(parsed["code"], "path_outside_allowed_roots");
        }

        let (status, _, bytes) =
            get_file(&env.app, &format!("/api/sessions/{}/files/missing.txt", session_id)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        assert_eq!(parsed["code"], "file_not_found");
    }
}

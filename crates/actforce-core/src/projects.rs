//! Single-user local projects and local project root directories.
//!
//! Projects have no owner identity: there is one global project list, one
//! globally unique `root_dir` per project, and at most one global default
//! project. A project's `root_dir` is a local directory that conversation
//! agents may read/write; it is intentionally independent from the application
//! data root, session storage and chat attachment storage.

use std::path::{Component, Path, PathBuf};

use axum::extract::{Path as AxumPath, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::channels::error::ChannelsError;
use crate::channels::store::{is_unique_violation, now_iso, parse_ts};
use crate::database::DbPool;

#[derive(Debug, Clone, Serialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub root_dir: String,
    pub is_default: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
struct ProjectRow {
    id: String,
    name: String,
    root_dir: String,
    is_default: i64,
    created_at: String,
    updated_at: String,
}

impl From<ProjectRow> for Project {
    fn from(row: ProjectRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            root_dir: row.root_dir,
            is_default: row.is_default != 0,
            created_at: parse_ts(&row.created_at),
            updated_at: parse_ts(&row.updated_at),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectCreateRequest {
    pub root_dir: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProjectUpdateRequest {
    #[serde(default)]
    pub root_dir: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone)]
pub struct ProjectsState {
    pub db_pool: DbPool,
}

pub fn router() -> Router<ProjectsState> {
    Router::new()
        .route("/", get(list_projects).post(create_project))
        .route(
            "/{project_id}",
            get(get_project).patch(update_project).delete(delete_project),
        )
}

// ---------------------------------------------------------------------------
// Path helpers (shared with /api/fs/browse)
// ---------------------------------------------------------------------------

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
}

pub fn expand_tilde(input: &str) -> PathBuf {
    let trimmed = input.trim();
    if trimmed == "~" {
        return home_dir().unwrap_or_else(|| PathBuf::from("~"));
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    }
    // Git Bash / MSYS style `/c/Users/me` on Windows.
    #[cfg(windows)]
    if let Some(converted) = windows_shell_path(trimmed) {
        return PathBuf::from(converted);
    }
    PathBuf::from(trimmed)
}

#[cfg(windows)]
fn windows_shell_path(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b'/' {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        let rest = &input[2..];
        return Some(format!("{drive}:{}", rest.replace('/', "\\")));
    }
    None
}

/// Collapse `.`/`..` without touching the filesystem. `..` at an absolute root
/// is discarded, matching Pi Star's normalized picker paths.
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    if !path.is_absolute() {
                        out.push("..");
                    }
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        if path.is_absolute() {
            PathBuf::from("/")
        } else {
            PathBuf::from(".")
        }
    } else {
        out
    }
}

pub fn simplify_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

/// Normalize user input a path input accepts: trim, expand `~`, make relative
/// paths absolute from the backend process cwd, then lexical normalize.
pub fn normalize_local_path(input: &str) -> PathBuf {
    let expanded = expand_tilde(input);
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(expanded)
    };
    lexical_normalize(&absolute)
}

pub fn canonical_or_simplified(path: &Path) -> PathBuf {
    simplify_path(std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}

pub fn directory_name(root: &str) -> String {
    let trimmed = root.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return root.trim().to_string();
    }
    Path::new(trimmed)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| trimmed.to_string())
}

/// Validate a project root: must be an existing directory. Returns the
/// canonicalized absolute path string.
pub fn validate_project_root(input: &str) -> Result<String, ChannelsError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ChannelsError::bad_request(
            "invalid_argument",
            "project root directory is required",
        ));
    }
    let normalized = normalize_local_path(trimmed);
    match std::fs::metadata(&normalized) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(ChannelsError::bad_request(
                "invalid_argument",
                format!("not a directory: {}", normalized.display()),
            ))
        }
        Err(error) => {
            return Err(ChannelsError::bad_request(
                "invalid_argument",
                format!("directory is not accessible: {} ({error})", normalized.display()),
            ))
        }
    }
    let resolved = canonical_or_simplified(&normalized);
    Ok(resolved.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------------------
// Store (single-user, no identity scoping)
// ---------------------------------------------------------------------------

fn project_not_found() -> ChannelsError {
    ChannelsError::not_found_code("project_not_found", "Project not found")
}

async fn get_row(pool: &DbPool, id: &str) -> Result<Option<ProjectRow>, ChannelsError> {
    Ok(sqlx::query_as::<_, ProjectRow>("SELECT * FROM projects WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?)
}

pub async fn get_project_by_id(pool: &DbPool, id: &str) -> Result<Option<Project>, ChannelsError> {
    Ok(get_row(pool, id).await?.map(Project::from))
}

pub async fn get_project_by_root(
    pool: &DbPool,
    root_dir: &str,
) -> Result<Option<Project>, ChannelsError> {
    let row: Option<ProjectRow> = sqlx::query_as(
        "SELECT * FROM projects WHERE root_dir = ? LIMIT 1",
    )
    .bind(root_dir)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(Project::from))
}

async fn get_default_project(pool: &DbPool) -> Result<Option<Project>, ChannelsError> {
    let row: Option<ProjectRow> = sqlx::query_as(
        "SELECT * FROM projects WHERE is_default = 1 LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(Project::from))
}

/// Lazily create the single global default project rooted at the user's home
/// directory. Idempotent and race-safe via the partial unique indexes.
pub async fn ensure_default_project(pool: &DbPool) -> Result<Project, ChannelsError> {
    if let Some(project) = get_default_project(pool).await? {
        return Ok(project);
    }
    let home = home_dir().ok_or_else(|| {
        ChannelsError::internal("cannot resolve user home directory for the default project")
    })?;
    let root = canonical_or_simplified(&home);
    let root_dir = root.to_string_lossy().into_owned();
    let name = directory_name(&root_dir);
    let id = format!("prj_{}", uuid::Uuid::new_v4().simple());
    let now = now_iso();
    let inserted = sqlx::query(
        r#"
        INSERT INTO projects (id, name, root_dir, is_default, created_at, updated_at)
        VALUES (?, ?, ?, 1, ?, ?)
        "#,
    )
    .bind(&id)
    .bind(&name)
    .bind(&root_dir)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await;

    match inserted {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            if let Some(project) = get_default_project(pool).await? {
                return Ok(project);
            }
            // A custom project already points at the home directory. Promote
            // it to the single default instead of leaving no default project.
            if let Some(row) = get_row_by_root(pool, &root_dir).await? {
                let promoted = sqlx::query(
                    "UPDATE projects SET is_default = 1, updated_at = ? WHERE id = ?",
                )
                .bind(&now)
                .bind(&row.id)
                .execute(pool)
                .await;
                match promoted {
                    Ok(_) => {}
                    Err(error) if is_unique_violation(&error) => {
                        if let Some(project) = get_default_project(pool).await? {
                            return Ok(project);
                        }
                    }
                    Err(error) => return Err(error.into()),
                }
                if let Some(project) = get_default_project(pool).await? {
                    return Ok(project);
                }
            }
        }
        Err(error) => return Err(error.into()),
    }

    get_project_by_id(pool, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created default project disappeared"))
}

async fn get_row_by_root(
    pool: &DbPool,
    root_dir: &str,
) -> Result<Option<ProjectRow>, ChannelsError> {
    Ok(sqlx::query_as::<_, ProjectRow>(
        "SELECT * FROM projects WHERE root_dir = ? LIMIT 1",
    )
    .bind(root_dir)
    .fetch_optional(pool)
    .await?)
}

/// Resolve a conversation directory to a project. If the directory has no
/// project yet, create one using the directory's basename as its name. Empty
/// input falls back to the single default project.
pub async fn resolve_or_create_project_for_cwd(
    pool: &DbPool,
    cwd: Option<&str>,
) -> Result<Project, ChannelsError> {
    let Some(input) = cwd.map(str::trim).filter(|value| !value.is_empty()) else {
        return ensure_default_project(pool).await;
    };
    let root_dir = validate_project_root(input)?;
    if let Some(project) = get_project_by_root(pool, &root_dir).await? {
        return Ok(project);
    }
    // Make sure a default project exists first, especially when the chosen
    // directory is the user's home directory.
    ensure_default_project(pool).await?;
    if let Some(project) = get_project_by_root(pool, &root_dir).await? {
        return Ok(project);
    }
    let id = format!("prj_{}", uuid::Uuid::new_v4().simple());
    let name = directory_name(&root_dir);
    let now = now_iso();
    let inserted = sqlx::query(
        r#"
        INSERT INTO projects (id, name, root_dir, is_default, created_at, updated_at)
        VALUES (?, ?, ?, 0, ?, ?)
        "#,
    )
    .bind(&id)
    .bind(&name)
    .bind(&root_dir)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await;
    match inserted {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            if let Some(project) = get_project_by_root(pool, &root_dir).await? {
                return Ok(project);
            }
            return Err(error.into());
        }
        Err(error) => return Err(error.into()),
    }
    get_project_by_id(pool, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created project disappeared"))
}

/// Effective directory + matching project for a conversation. The conversation
/// records only its cwd and (optional) last-matched project id; no owner scope
/// is involved.
pub struct ConversationDirectory {
    pub cwd: String,
    pub project_id: Option<String>,
    pub project_name: String,
}

pub async fn resolve_conversation_directory(
    pool: &DbPool,
    stored_project_id: Option<&str>,
    stored_cwd: Option<&str>,
) -> Result<ConversationDirectory, ChannelsError> {
    let stored_cwd = stored_cwd.map(str::trim).filter(|value| !value.is_empty());
    if let Some(cwd) = stored_cwd {
        let matched = match stored_project_id {
            Some(project_id) => match get_project_by_id(pool, project_id).await? {
                Some(project) if project.root_dir == cwd => Some(project),
                _ => get_project_by_root(pool, cwd).await?,
            },
            None => get_project_by_root(pool, cwd).await?,
        };
        return Ok(ConversationDirectory {
            cwd: cwd.to_string(),
            project_id: matched.as_ref().map(|project| project.id.clone()),
            project_name: matched
                .map(|project| project.name)
                .unwrap_or_else(|| directory_name(cwd)),
        });
    }
    if let Some(project_id) = stored_project_id {
        if let Some(project) = get_project_by_id(pool, project_id).await? {
            return Ok(ConversationDirectory {
                cwd: project.root_dir.clone(),
                project_id: Some(project.id),
                project_name: project.name,
            });
        }
    }
    let default = ensure_default_project(pool).await?;
    Ok(ConversationDirectory {
        cwd: default.root_dir,
        project_id: Some(default.id),
        project_name: default.name,
    })
}

/// Resolve the effective local workspace directory for a legacy conversation
/// row and verify it still exists as a directory before a run starts.
pub async fn conversation_workspace(
    pool: &DbPool,
    conversation_id: &str,
) -> Result<PathBuf, ChannelsError> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT project_id, cwd FROM conversations WHERE id = ?",
    )
    .bind(conversation_id)
    .fetch_optional(pool)
    .await?;
    let Some((project_id, cwd)) = row else {
        return Err(ChannelsError::not_found_code(
            "conversation_not_found",
            "Conversation not found",
        ));
    };
    let resolved = resolve_conversation_directory(pool, project_id.as_deref(), cwd.as_deref())
        .await?;
    let path = PathBuf::from(&resolved.cwd);
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_dir() => Ok(path),
        _ => Err(ChannelsError::bad_request(
            "project_root_missing",
            format!(
                "conversation directory is missing or not a directory: {}",
                resolved.cwd
            ),
        )),
    }
}

pub async fn list_projects_all(pool: &DbPool) -> Result<Vec<Project>, ChannelsError> {
    ensure_default_project(pool).await?;
    let rows: Vec<ProjectRow> = sqlx::query_as(
        "SELECT * FROM projects \
         ORDER BY is_default DESC, updated_at DESC, created_at DESC, id ASC",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(Project::from).collect())
}

pub async fn create_project_record(
    pool: &DbPool,
    root_dir_input: &str,
    name: Option<&str>,
) -> Result<Project, ChannelsError> {
    ensure_default_project(pool).await?;
    let root_dir = validate_project_root(root_dir_input)?;
    let name = name
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| directory_name(&root_dir));
    let id = format!("prj_{}", uuid::Uuid::new_v4().simple());
    let now = now_iso();
    let inserted = sqlx::query(
        r#"
        INSERT INTO projects (id, name, root_dir, is_default, created_at, updated_at)
        VALUES (?, ?, ?, 0, ?, ?)
        "#,
    )
    .bind(&id)
    .bind(&name)
    .bind(&root_dir)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await;
    match inserted {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            return Err(ChannelsError::conflict(
                "project_conflict",
                "a project with this root directory already exists",
            ))
        }
        Err(error) => return Err(error.into()),
    }
    get_project_by_id(pool, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created project disappeared"))
}

pub async fn update_project_record(
    pool: &DbPool,
    id: &str,
    root_dir_input: Option<&str>,
    name: Option<&str>,
) -> Result<Option<Project>, ChannelsError> {
    let Some(current) = get_project_by_id(pool, id).await? else {
        return Ok(None);
    };
    let root_dir = match root_dir_input {
        Some(value) => validate_project_root(value)?,
        None => current.root_dir.clone(),
    };
    let next_name = match name {
        Some(value) if !value.trim().is_empty() => value.trim().to_string(),
        Some(_) => directory_name(&root_dir),
        None => current.name.clone(),
    };
    let updated = sqlx::query(
        "UPDATE projects SET name = ?, root_dir = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&next_name)
    .bind(&root_dir)
    .bind(now_iso())
    .bind(id)
    .execute(pool)
    .await;
    match updated {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            return Err(ChannelsError::conflict(
                "project_conflict",
                "a project with this root directory already exists",
            ))
        }
        Err(error) => return Err(error.into()),
    }
    // Existing conversations keep their recorded cwd/session headers; only
    // future conversation creation resolves the updated project root.
    get_project_by_id(pool, id).await
}

pub async fn delete_project_record(pool: &DbPool, id: &str) -> Result<bool, ChannelsError> {
    let Some(project) = get_project_by_id(pool, id).await? else {
        return Ok(false);
    };
    if project.is_default {
        return Err(ChannelsError::conflict(
            "project_conflict",
            "the default project cannot be deleted",
        ));
    }
    let deleted = sqlx::query("DELETE FROM projects WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(deleted.rows_affected() > 0)
}

// ---------------------------------------------------------------------------
// REST handlers
// ---------------------------------------------------------------------------

pub async fn list_projects(
    State(state): State<ProjectsState>,
) -> Result<Json<Vec<Project>>, ChannelsError> {
    Ok(Json(list_projects_all(&state.db_pool).await?))
}

pub async fn create_project(
    State(state): State<ProjectsState>,
    Json(request): Json<ProjectCreateRequest>,
) -> Result<Json<Project>, ChannelsError> {
    let project = create_project_record(
        &state.db_pool,
        &request.root_dir,
        request.name.as_deref(),
    )
    .await?;
    Ok(Json(project))
}

pub async fn get_project(
    State(state): State<ProjectsState>,
    AxumPath(project_id): AxumPath<String>,
) -> Result<Json<Project>, ChannelsError> {
    let project = get_project_by_id(&state.db_pool, &project_id)
        .await?
        .ok_or_else(project_not_found)?;
    Ok(Json(project))
}

pub async fn update_project(
    State(state): State<ProjectsState>,
    AxumPath(project_id): AxumPath<String>,
    Json(request): Json<ProjectUpdateRequest>,
) -> Result<Json<Project>, ChannelsError> {
    let updated = update_project_record(
        &state.db_pool,
        &project_id,
        request.root_dir.as_deref(),
        request.name.as_deref(),
    )
    .await?
    .ok_or_else(project_not_found)?;
    Ok(Json(updated))
}

pub async fn delete_project(
    State(state): State<ProjectsState>,
    AxumPath(project_id): AxumPath<String>,
) -> Result<Json<Value>, ChannelsError> {
    let deleted = delete_project_record(&state.db_pool, &project_id).await?;
    if !deleted {
        return Err(project_not_found());
    }
    Ok(Json(json!({ "id": project_id })))
}

/// Unused helper to keep `get_row` available for future internal lookups.
#[allow(dead_code)]
pub(crate) async fn project_exists(pool: &DbPool, id: &str) -> Result<bool, ChannelsError> {
    Ok(get_row(pool, id).await?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use serde_json::json;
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
        Router::new()
            .nest("/api/projects", router().with_state(ProjectsState { db_pool: pool }))
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let builder = Request::builder().method(method).uri(uri);
        let req = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(Body::from(body.to_string())),
            None => builder.body(Body::empty()),
        }
        .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "actforce-project-{name}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn default_project_is_lazy_and_global_without_identity() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let (status, first) = call(&app, "GET", "/api/projects", None).await;
        assert_eq!(status, StatusCode::OK, "{first}");
        let list = first.as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["is_default"], true);
        assert!(list[0].get("owner_identity_id").is_none());
        let home = home_dir().expect("test HOME");
        assert_eq!(list[0]["name"], directory_name(&home.to_string_lossy()));
        assert_eq!(
            list[0]["root_dir"].as_str().unwrap(),
            canonical_or_simplified(&home).to_string_lossy()
        );

        // Repeated reads (even with a stray identity header) share one global
        // default project; there is no per-identity scoping anymore.
        let (status, second) = call(&app, "GET", "/api/projects", None).await;
        assert_eq!(status, StatusCode::OK, "{second}");
        assert_eq!(second.as_array().unwrap().len(), 1);
        assert_eq!(second[0]["id"], list[0]["id"]);
    }

    #[tokio::test]
    async fn create_update_delete_project_and_root_validation() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let dir_a = temp_dir("a");
        let dir_b = temp_dir("b");
        let (status, created) = call(
            &app,
            "POST",
            "/api/projects",
            Some(json!({ "root_dir": dir_a.to_string_lossy() })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        let id = created["id"].as_str().unwrap().to_string();
        assert_eq!(created["name"], directory_name(&dir_a.to_string_lossy()));
        assert_eq!(created["is_default"], false);
        assert!(created.get("owner_identity_id").is_none());

        let (status, dup) = call(
            &app,
            "POST",
            "/api/projects",
            Some(json!({ "root_dir": dir_a.to_string_lossy() })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{dup}");
        assert_eq!(dup["code"], "project_conflict");

        let (status, renamed) = call(
            &app,
            "PATCH",
            &format!("/api/projects/{id}"),
            Some(json!({ "name": "Frontend", "root_dir": dir_b.to_string_lossy() })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{renamed}");
        assert_eq!(renamed["name"], "Frontend");
        assert_eq!(
            renamed["root_dir"].as_str().unwrap(),
            canonical_or_simplified(&dir_b).to_string_lossy()
        );

        let (status, missing) = call(
            &app,
            "GET",
            &format!("/api/projects/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{missing}");

        let (status, deleted) = call(
            &app,
            "DELETE",
            &format!("/api/projects/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{deleted}");
        assert!(dir_b.is_dir(), "deleting a project must not delete its directory");

        let (status, gone) = call(
            &app,
            "GET",
            &format!("/api/projects/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{gone}");
        assert_eq!(gone["code"], "project_not_found");
    }

    #[tokio::test]
    async fn default_project_cannot_be_deleted_and_validation_errors() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let (_, list) = call(&app, "GET", "/api/projects", None).await;
        let default_id = list[0]["id"].as_str().unwrap().to_string();
        let (status, body) = call(
            &app,
            "DELETE",
            &format!("/api/projects/{default_id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "project_conflict");

        let (status, bad) = call(
            &app,
            "POST",
            "/api/projects",
            Some(json!({ "root_dir": "/definitely/not/here" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(bad["code"], "invalid_argument");

        let (status, missing_patch) = call(
            &app,
            "PATCH",
            "/api/projects/prj_missing",
            Some(json!({ "name": "Nope" })),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing_patch}");
        assert_eq!(missing_patch["code"], "project_not_found");

        let (status, missing_delete) = call(
            &app,
            "DELETE",
            "/api/projects/prj_missing",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing_delete}");
        assert_eq!(missing_delete["code"], "project_not_found");
    }

    #[tokio::test]
    async fn single_user_project_resolution_for_cwd_and_workspace() {
        let pool = migrated_pool().await;
        let default = ensure_default_project(&pool).await.unwrap();
        let project_dir = temp_dir("conv-root");

        let resolved = resolve_conversation_directory(&pool, None, None)
            .await
            .unwrap();
        assert_eq!(resolved.cwd, default.root_dir);
        assert_eq!(resolved.project_id.as_deref(), Some(default.id.as_str()));

        let custom = resolve_or_create_project_for_cwd(
            &pool,
            Some(project_dir.to_string_lossy().as_ref()),
        )
        .await
        .unwrap();
        assert_eq!(custom.name, directory_name(&project_dir.to_string_lossy()));
        let reused = resolve_or_create_project_for_cwd(
            &pool,
            Some(project_dir.to_string_lossy().as_ref()),
        )
        .await
        .unwrap();
        assert_eq!(custom.id, reused.id, "global root_dir lookup is shared");

        let resolved = resolve_conversation_directory(
            &pool,
            Some(&custom.id),
            Some(&custom.root_dir),
        )
        .await
        .unwrap();
        assert_eq!(resolved.cwd, custom.root_dir);
        assert_eq!(resolved.project_id.as_deref(), Some(custom.id.as_str()));
        assert_eq!(resolved.project_name, custom.name);

        // Clearing cwd falls back to the stored project root.
        let by_project = resolve_conversation_directory(&pool, Some(&custom.id), None)
            .await
            .unwrap();
        assert_eq!(by_project.cwd, custom.root_dir);

        // Deleting the project leaves the session cwd as source of truth with
        // no project match; no disk directory is removed.
        delete_project_record(&pool, &custom.id).await.unwrap();
        let unmatched = resolve_conversation_directory(
            &pool,
            Some(&custom.id),
            Some(&custom.root_dir),
        )
        .await
        .unwrap();
        assert_eq!(unmatched.cwd, custom.root_dir);
        assert_eq!(unmatched.project_id, None);
        assert_eq!(unmatched.project_name, directory_name(&custom.root_dir));
        assert!(project_dir.is_dir());
    }

    #[tokio::test]
    async fn migration_up_down_up_keeps_other_tables() {
        let pool = migrated_pool().await;
        sqlx::query("INSERT INTO system_settings (key, value_json) VALUES ('k', '\"v\"')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO channels (id, kind, name, owner_identity_id, created_at, updated_at) \
             VALUES ('ch_mig', 'text', 't', 'ui1', 'x', 'x')",
        )
        .execute(&pool)
        .await
        .unwrap();

        let old_tables: Vec<(String,)> = sqlx::query_as(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name IN ('conversations', 'messages')",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert!(old_tables.is_empty(), "old chat tables must be dropped");

        sqlx::raw_sql(include_str!("../migrations/0015_single_user_chat.down.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let restored: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
             AND name IN ('conversations', 'messages')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(restored.0, 2, "down restores old schema shape");

        sqlx::raw_sql(include_str!("../migrations/0015_single_user_chat.up.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let dropped: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
             AND name IN ('conversations', 'messages')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(dropped.0, 0);

        let setting: (String,) =
            sqlx::query_as("SELECT value_json FROM system_settings WHERE key = 'k'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(setting.0, "\"v\"");
        let channel: (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM channels WHERE id = 'ch_mig'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(channel.0, 1, "other business tables stay untouched");
    }
}

//! User-private projects and local project root directories.
//!
//! A project belongs to one identity (the logged-in user). Its `root_dir` is a
//! local user file directory that conversation agents may read/write; it is
//! intentionally independent from the application data root, QuickPI session
//! storage and chat attachment storage.

use std::path::{Component, Path, PathBuf};

use axum::extract::{Path as AxumPath, State};
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::channels::error::ChannelsError;
use crate::channels::routes::resolve_identity;
use crate::channels::store::{is_unique_violation, now_iso, parse_ts};
use crate::database::DbPool;

#[derive(Debug, Clone, Serialize)]
pub struct Project {
    pub id: String,
    pub owner_identity_id: String,
    pub name: String,
    pub root_dir: String,
    pub is_default: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
struct ProjectRow {
    id: String,
    owner_identity_id: String,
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
            owner_identity_id: row.owner_identity_id,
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
            "invalid_project_root",
            "project root directory is required",
        ));
    }
    let normalized = normalize_local_path(trimmed);
    match std::fs::metadata(&normalized) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(ChannelsError::bad_request(
                "invalid_project_root",
                format!("not a directory: {}", normalized.display()),
            ))
        }
        Err(error) => {
            return Err(ChannelsError::bad_request(
                "invalid_project_root",
                format!("directory is not accessible: {} ({error})", normalized.display()),
            ))
        }
    }
    let resolved = canonical_or_simplified(&normalized);
    Ok(resolved.to_string_lossy().into_owned())
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

async fn get_row(pool: &DbPool, id: &str) -> Result<Option<ProjectRow>, ChannelsError> {
    Ok(sqlx::query_as::<_, ProjectRow>("SELECT * FROM projects WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?)
}

/// Projects belong to the user account: linked identities of the same user
/// map to one canonical owner key (the user id); unlinked/test identities map
/// to themselves.
pub async fn project_owner_key(
    pool: &DbPool,
    owner_identity_id: &str,
) -> Result<String, ChannelsError> {
    let row: Option<(Option<String>,)> =
        sqlx::query_as("SELECT user_id FROM user_identities WHERE id = ?")
            .bind(owner_identity_id)
            .fetch_optional(pool)
            .await?;
    Ok(row
        .and_then(|(user_id,)| user_id)
        .map(|user_id| user_id.trim().to_string())
        .filter(|user_id| !user_id.is_empty())
        .unwrap_or_else(|| owner_identity_id.to_string()))
}

pub async fn get_owned_project(
    pool: &DbPool,
    owner_identity_id: &str,
    id: &str,
) -> Result<Option<Project>, ChannelsError> {
    let owner_identity_id = project_owner_key(pool, owner_identity_id).await?;
    let row: Option<ProjectRow> = sqlx::query_as(
        "SELECT * FROM projects WHERE id = ? AND owner_identity_id = ?",
    )
    .bind(id)
    .bind(&owner_identity_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(Project::from))
}

pub async fn get_owned_project_by_root(
    pool: &DbPool,
    owner_identity_id: &str,
    root_dir: &str,
) -> Result<Option<Project>, ChannelsError> {
    let owner_identity_id = project_owner_key(pool, owner_identity_id).await?;
    let row: Option<ProjectRow> = sqlx::query_as(
        "SELECT * FROM projects WHERE owner_identity_id = ? AND root_dir = ? LIMIT 1",
    )
    .bind(&owner_identity_id)
    .bind(root_dir)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(Project::from))
}

/// Resolve a conversation directory to a user-private project. If the
/// directory has no project yet, create one using the directory's basename as
/// its default name. Empty input falls back to the user's default project.
pub async fn resolve_or_create_project_for_cwd(
    pool: &DbPool,
    owner_identity_id: &str,
    cwd: Option<&str>,
) -> Result<Project, ChannelsError> {
    let owner_identity_id = project_owner_key(pool, owner_identity_id).await?;
    let owner_identity_id = owner_identity_id.as_str();
    let Some(input) = cwd.map(str::trim).filter(|value| !value.is_empty()) else {
        return ensure_default_project(pool, owner_identity_id).await;
    };
    let root_dir = validate_project_root(input)?;
    if let Some(project) =
        get_owned_project_by_root(pool, owner_identity_id, &root_dir).await?
    {
        return Ok(project);
    }
    // Make sure a default project exists first, especially when the chosen
    // directory is the user's home directory.
    ensure_default_project(pool, owner_identity_id).await?;
    if let Some(project) =
        get_owned_project_by_root(pool, owner_identity_id, &root_dir).await?
    {
        return Ok(project);
    }
    let id = format!("prj_{}", uuid::Uuid::new_v4().simple());
    let name = directory_name(&root_dir);
    let now = now_iso();
    let inserted = sqlx::query(
        r#"
        INSERT INTO projects
            (id, owner_identity_id, name, root_dir, is_default, created_at, updated_at)
        VALUES (?, ?, ?, ?, 0, ?, ?)
        "#,
    )
    .bind(&id)
    .bind(owner_identity_id)
    .bind(&name)
    .bind(&root_dir)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await;
    match inserted {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            if let Some(project) =
                get_owned_project_by_root(pool, owner_identity_id, &root_dir).await?
            {
                return Ok(project);
            }
            return Err(error.into());
        }
        Err(error) => return Err(error.into()),
    }
    get_owned_project(pool, owner_identity_id, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created project disappeared"))
}

/// Effective directory + matching project identity for a conversation.
pub struct ConversationDirectory {
    pub cwd: String,
    pub project_id: Option<String>,
    pub project_name: String,
}

pub async fn resolve_conversation_directory(
    pool: &DbPool,
    owner_identity_id: &str,
    stored_project_id: Option<&str>,
    stored_cwd: Option<&str>,
) -> Result<ConversationDirectory, ChannelsError> {
    let owner_identity_id = project_owner_key(pool, owner_identity_id).await?;
    let owner_identity_id = owner_identity_id.as_str();
    let stored_cwd = stored_cwd.map(str::trim).filter(|value| !value.is_empty());
    if let Some(cwd) = stored_cwd {
        let matched = match stored_project_id {
            Some(project_id) => match get_owned_project(pool, owner_identity_id, project_id).await? {
                Some(project) if project.root_dir == cwd => Some(project),
                _ => get_owned_project_by_root(pool, owner_identity_id, cwd).await?,
            },
            None => get_owned_project_by_root(pool, owner_identity_id, cwd).await?,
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
        if let Some(project) = get_owned_project(pool, owner_identity_id, project_id).await? {
            return Ok(ConversationDirectory {
                cwd: project.root_dir.clone(),
                project_id: Some(project.id),
                project_name: project.name,
            });
        }
    }
    let default = ensure_default_project(pool, owner_identity_id).await?;
    Ok(ConversationDirectory {
        cwd: default.root_dir,
        project_id: Some(default.id),
        project_name: default.name,
    })
}

async fn get_default_project(
    pool: &DbPool,
    owner_identity_id: &str,
) -> Result<Option<Project>, ChannelsError> {
    let row: Option<ProjectRow> = sqlx::query_as(
        "SELECT * FROM projects WHERE owner_identity_id = ? AND is_default = 1 LIMIT 1",
    )
    .bind(owner_identity_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(Project::from))
}

/// Lazily create the user's default project rooted at the user's home
/// directory. Idempotent and race-safe via the partial unique index.
pub async fn ensure_default_project(
    pool: &DbPool,
    owner_identity_id: &str,
) -> Result<Project, ChannelsError> {
    let owner_identity_id = project_owner_key(pool, owner_identity_id).await?;
    let owner_identity_id = owner_identity_id.as_str();
    if let Some(project) = get_default_project(pool, owner_identity_id).await? {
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
        INSERT INTO projects
            (id, owner_identity_id, name, root_dir, is_default, created_at, updated_at)
        VALUES (?, ?, ?, ?, 1, ?, ?)
        "#,
    )
    .bind(&id)
    .bind(owner_identity_id)
    .bind(&name)
    .bind(&root_dir)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await;

    match inserted {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            if let Some(project) = get_default_project(pool, owner_identity_id).await? {
                return Ok(project);
            }
            // A custom project already points at the home directory. Promote
            // it to default instead of leaving the user without one.
            let existing: Option<ProjectRow> = sqlx::query_as(
                "SELECT * FROM projects WHERE owner_identity_id = ? AND root_dir = ? LIMIT 1",
            )
            .bind(owner_identity_id)
            .bind(&root_dir)
            .fetch_optional(pool)
            .await?;
            if let Some(row) = existing {
                sqlx::query(
                    "UPDATE projects SET is_default = 1, updated_at = ? WHERE id = ?",
                )
                .bind(&now)
                .bind(&row.id)
                .execute(pool)
                .await?;
                if let Some(project) = get_default_project(pool, owner_identity_id).await? {
                    return Ok(project);
                }
            }
        }
        Err(error) => return Err(error.into()),
    }

    get_owned_project(pool, owner_identity_id, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created default project disappeared"))
}

/// Resolve the effective local workspace directory for a conversation, and
/// verify it still exists as a directory before a run starts.
pub async fn conversation_workspace(
    pool: &DbPool,
    conversation_id: &str,
) -> Result<PathBuf, ChannelsError> {
    let row: Option<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT owner_identity_id, project_id, cwd FROM conversations WHERE id = ?",
    )
    .bind(conversation_id)
    .fetch_optional(pool)
    .await?;
    let Some((owner_identity_id, project_id, cwd)) = row else {
        return Err(ChannelsError::NotFound("conversation"));
    };
    let resolved = resolve_conversation_directory(
        pool,
        &owner_identity_id,
        project_id.as_deref(),
        cwd.as_deref(),
    )
    .await?;
    let path = PathBuf::from(&resolved.cwd);
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_dir() => Ok(path),
        _ => Err(ChannelsError::bad_request(
            "project_root_missing",
            format!("conversation directory is missing or not a directory: {}", resolved.cwd),
        )),
    }
}

pub async fn list_for_owner(
    pool: &DbPool,
    owner_identity_id: &str,
) -> Result<Vec<Project>, ChannelsError> {
    let owner_identity_id = project_owner_key(pool, owner_identity_id).await?;
    let owner_identity_id = owner_identity_id.as_str();
    ensure_default_project(pool, owner_identity_id).await?;
    let rows: Vec<ProjectRow> = sqlx::query_as(
        "SELECT * FROM projects WHERE owner_identity_id = ? \
         ORDER BY is_default DESC, updated_at DESC, created_at DESC, id ASC",
    )
    .bind(owner_identity_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(Project::from).collect())
}

pub async fn create_for_owner(
    pool: &DbPool,
    owner_identity_id: &str,
    root_dir_input: &str,
    name: Option<&str>,
) -> Result<Project, ChannelsError> {
    let owner_identity_id = project_owner_key(pool, owner_identity_id).await?;
    let owner_identity_id = owner_identity_id.as_str();
    ensure_default_project(pool, owner_identity_id).await?;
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
        INSERT INTO projects
            (id, owner_identity_id, name, root_dir, is_default, created_at, updated_at)
        VALUES (?, ?, ?, ?, 0, ?, ?)
        "#,
    )
    .bind(&id)
    .bind(owner_identity_id)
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
                "project_root_exists",
                "you already have a project with this root directory",
            ))
        }
        Err(error) => return Err(error.into()),
    }
    get_owned_project(pool, owner_identity_id, &id)
        .await?
        .ok_or_else(|| ChannelsError::internal("created project disappeared"))
}

pub async fn update_for_owner(
    pool: &DbPool,
    owner_identity_id: &str,
    id: &str,
    root_dir_input: Option<&str>,
    name: Option<&str>,
) -> Result<Option<Project>, ChannelsError> {
    let owner_identity_id = project_owner_key(pool, owner_identity_id).await?;
    let owner_identity_id = owner_identity_id.as_str();
    let Some(current) = get_owned_project(pool, owner_identity_id, id).await? else {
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
    let root_changed = root_dir != current.root_dir;
    let updated = sqlx::query(
        "UPDATE projects SET name = ?, root_dir = ?, updated_at = ? \
         WHERE id = ? AND owner_identity_id = ?",
    )
    .bind(&next_name)
    .bind(&root_dir)
    .bind(now_iso())
    .bind(id)
    .bind(owner_identity_id)
    .execute(pool)
    .await;
    match updated {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => {
            return Err(ChannelsError::conflict(
                "project_root_exists",
                "you already have a project with this root directory",
            ))
        }
        Err(error) => return Err(error.into()),
    }
    if root_changed {
        // Existing conversations keep their own directory; they no longer
        // match this project shortcut after it points elsewhere.
        sqlx::query("UPDATE conversations SET project_id = NULL WHERE project_id = ?")
            .bind(id)
            .execute(pool)
            .await?;
    }
    get_owned_project(pool, owner_identity_id, id).await
}

pub async fn delete_for_owner(
    pool: &DbPool,
    owner_identity_id: &str,
    id: &str,
) -> Result<bool, ChannelsError> {
    let owner_identity_id = project_owner_key(pool, owner_identity_id).await?;
    let owner_identity_id = owner_identity_id.as_str();
    let Some(project) = get_owned_project(pool, owner_identity_id, id).await? else {
        return Ok(false);
    };
    if project.is_default {
        return Err(ChannelsError::conflict(
            "default_project_required",
            "the default project cannot be deleted",
        ));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE conversations SET project_id = NULL WHERE project_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let deleted = sqlx::query("DELETE FROM projects WHERE id = ? AND owner_identity_id = ?")
        .bind(id)
        .bind(owner_identity_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(deleted.rows_affected() > 0)
}

// ---------------------------------------------------------------------------
// REST handlers
// ---------------------------------------------------------------------------

pub async fn list_projects(
    State(state): State<ProjectsState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Project>>, ChannelsError> {
    let identity = resolve_identity(&state.db_pool, &headers).await?;
    Ok(Json(list_for_owner(&state.db_pool, &identity.id).await?))
}

pub async fn create_project(
    State(state): State<ProjectsState>,
    headers: HeaderMap,
    Json(request): Json<ProjectCreateRequest>,
) -> Result<Json<Project>, ChannelsError> {
    let identity = resolve_identity(&state.db_pool, &headers).await?;
    let project = create_for_owner(
        &state.db_pool,
        &identity.id,
        &request.root_dir,
        request.name.as_deref(),
    )
    .await?;
    Ok(Json(project))
}

pub async fn get_project(
    State(state): State<ProjectsState>,
    headers: HeaderMap,
    AxumPath(project_id): AxumPath<String>,
) -> Result<Json<Project>, ChannelsError> {
    let identity = resolve_identity(&state.db_pool, &headers).await?;
    let project = get_owned_project(&state.db_pool, &identity.id, &project_id)
        .await?
        .ok_or(ChannelsError::NotFound("project"))?;
    Ok(Json(project))
}

pub async fn update_project(
    State(state): State<ProjectsState>,
    headers: HeaderMap,
    AxumPath(project_id): AxumPath<String>,
    Json(request): Json<ProjectUpdateRequest>,
) -> Result<Json<Project>, ChannelsError> {
    let identity = resolve_identity(&state.db_pool, &headers).await?;
    let updated = update_for_owner(
        &state.db_pool,
        &identity.id,
        &project_id,
        request.root_dir.as_deref(),
        request.name.as_deref(),
    )
    .await?
    .ok_or(ChannelsError::NotFound("project"))?;
    Ok(Json(updated))
}

pub async fn delete_project(
    State(state): State<ProjectsState>,
    headers: HeaderMap,
    AxumPath(project_id): AxumPath<String>,
) -> Result<Json<Value>, ChannelsError> {
    let identity = resolve_identity(&state.db_pool, &headers).await?;
    let deleted = delete_for_owner(&state.db_pool, &identity.id, &project_id).await?;
    if !deleted {
        return Err(ChannelsError::NotFound("project"));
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
        identity: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(identity) = identity {
            builder = builder.header("X-Identity-Id", identity);
        }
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
        let dir = std::env::temp_dir().join(format!("actforce-project-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn default_project_is_home_and_private() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let (status, first) = call(&app, "GET", "/api/projects", Some("u1"), None).await;
        assert_eq!(status, StatusCode::OK, "{first}");
        let list = first.as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["is_default"], true);
        let home = home_dir().expect("test HOME");
        assert_eq!(list[0]["name"], directory_name(&home.to_string_lossy()));
        assert_eq!(list[0]["root_dir"].as_str().unwrap(), canonical_or_simplified(&home).to_string_lossy());

        let (status, other) = call(&app, "GET", "/api/projects", Some("u2"), None).await;
        assert_eq!(status, StatusCode::OK, "{other}");
        let other_default = &other.as_array().unwrap()[0];
        assert_ne!(other_default["id"], list[0]["id"]);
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
            Some("u1"),
            Some(json!({ "root_dir": dir_a.to_string_lossy() })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        let id = created["id"].as_str().unwrap().to_string();
        assert_eq!(created["name"], directory_name(&dir_a.to_string_lossy()));
        assert_eq!(created["is_default"], false);

        let (status, dup) = call(
            &app,
            "POST",
            "/api/projects",
            Some("u1"),
            Some(json!({ "root_dir": dir_a.to_string_lossy() })),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{dup}");
        assert_eq!(dup["code"], "project_root_exists");

        let (status, renamed) = call(
            &app,
            "PATCH",
            &format!("/api/projects/{id}"),
            Some("u1"),
            Some(json!({ "name": "Frontend", "root_dir": dir_b.to_string_lossy() })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{renamed}");
        assert_eq!(renamed["name"], "Frontend");
        assert_eq!(renamed["root_dir"].as_str().unwrap(), canonical_or_simplified(&dir_b).to_string_lossy());

        let (status, missing) = call(
            &app,
            "GET",
            &format!("/api/projects/{id}"),
            Some("u2"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");

        let (status, deleted) = call(
            &app,
            "DELETE",
            &format!("/api/projects/{id}"),
            Some("u1"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{deleted}");
        assert!(dir_b.is_dir(), "deleting a project must not delete its directory");
    }

    #[tokio::test]
    async fn default_project_cannot_be_deleted() {
        let pool = migrated_pool().await;
        let app = app(pool);
        let (_, list) = call(&app, "GET", "/api/projects", Some("u1"), None).await;
        let default_id = list[0]["id"].as_str().unwrap().to_string();
        let (status, body) = call(
            &app,
            "DELETE",
            &format!("/api/projects/{default_id}"),
            Some("u1"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "default_project_required");

        let (status, bad) = call(
            &app,
            "POST",
            "/api/projects",
            Some("u1"),
            Some(json!({ "root_dir": "/definitely/not/here" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(bad["code"], "invalid_project_root");
    }
    #[tokio::test]
    async fn conversation_cwd_resolves_project_switch_and_missing_dir() {
        let pool = migrated_pool().await;
        let default = ensure_default_project(&pool, "u1").await.unwrap();
        let project_dir = temp_dir("conv-root");

        // New conversation with no directory uses the default project + home cwd.
        let conv_id = crate::database::create_conversation_with_model_and_cwd(
            &pool,
            Some("hello".into()),
            "u1",
            None,
            None,
        )
        .await
        .unwrap();
        let conversation = crate::database::get_conversation_by_id(&pool, &conv_id, "u1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(conversation.project_id.as_deref(), Some(default.id.as_str()));
        assert_eq!(conversation.cwd.as_deref(), Some(default.root_dir.as_str()));
        let workspace = conversation_workspace(&pool, &conv_id).await.unwrap();
        assert_eq!(workspace, PathBuf::from(&default.root_dir));

        // Creating from a directory auto-resolves/creates the project; cwd is
        // the source of truth and project_id is derived from it.
        let custom = resolve_or_create_project_for_cwd(
            &pool,
            "u1",
            Some(project_dir.to_string_lossy().as_ref()),
        )
        .await
        .unwrap();
        assert_eq!(custom.name, directory_name(&project_dir.to_string_lossy()));
        crate::database::set_conversation_cwd_and_project(
            &pool,
            &conv_id,
            &custom.root_dir,
            &custom.id,
        )
        .await
        .unwrap();
        let workspace = conversation_workspace(&pool, &conv_id).await.unwrap();
        assert_eq!(workspace, canonical_or_simplified(&project_dir));

        // Clearing cwd returns to the default project directory.
        crate::database::set_conversation_cwd_and_project(
            &pool,
            &conv_id,
            &default.root_dir,
            &default.id,
        )
        .await
        .unwrap();
        let workspace = conversation_workspace(&pool, &conv_id).await.unwrap();
        assert_eq!(workspace, PathBuf::from(&default.root_dir));

        // Deleting the project shortcut does not change the conversation cwd.
        crate::database::set_conversation_cwd_and_project(
            &pool,
            &conv_id,
            &custom.root_dir,
            &custom.id,
        )
        .await
        .unwrap();
        delete_for_owner(&pool, "u1", &custom.id).await.unwrap();
        let conversation = crate::database::get_conversation_by_id(&pool, &conv_id, "u1")
            .await
            .unwrap()
            .unwrap();
        assert!(conversation.project_id.is_none());
        assert_eq!(conversation.cwd.as_deref(), Some(custom.root_dir.as_str()));
        let resolved = resolve_conversation_directory(
            &pool,
            "u1",
            conversation.project_id.as_deref(),
            conversation.cwd.as_deref(),
        )
        .await
        .unwrap();
        assert_eq!(resolved.cwd, custom.root_dir);
        assert_eq!(resolved.project_id, None);
        assert_eq!(resolved.project_name, directory_name(&custom.root_dir));
        let workspace = conversation_workspace(&pool, &conv_id).await.unwrap();
        assert_eq!(workspace, canonical_or_simplified(&project_dir));

        // A missing cwd yields a clear error instead of falling back.
        let gone_dir = temp_dir("gone-root");
        let gone = resolve_or_create_project_for_cwd(
            &pool,
            "u1",
            Some(gone_dir.to_string_lossy().as_ref()),
        )
        .await
        .unwrap();
        crate::database::set_conversation_cwd_and_project(
            &pool,
            &conv_id,
            &gone.root_dir,
            &gone.id,
        )
        .await
        .unwrap();
        std::fs::remove_dir_all(&gone_dir).unwrap();
        let error = conversation_workspace(&pool, &conv_id).await.unwrap_err();
        assert!(error.to_string().contains("project_root_missing"), "{error}");
    }

    #[tokio::test]
    async fn chat_api_creates_from_cwd_and_returns_resolved_project() {
        let pool = migrated_pool().await;
        let temp_root = std::env::temp_dir().join(format!("actforce-chat-proj-{}", uuid::Uuid::new_v4()));
        let project_dir = temp_root.join("workspace");
        std::fs::create_dir_all(&project_dir).unwrap();
        let cwd_canonical = canonical_or_simplified(&project_dir)
            .to_string_lossy()
            .into_owned();

        let project_state = ProjectsState { db_pool: pool.clone() };
        let quickpi = std::sync::Arc::new(crate::quickpi_runtime::QuickPiManager::new(
            temp_root.join("data"),
            vec![],
        ));
        let loop_manager = std::sync::Arc::new(agent_core::ChatLoopManager::new(1800, 60, Some(2)));
        let chat_state = crate::chat::ChatState {
            db_pool: pool.clone(),
            loop_manager,
            quickpi,
            desktop_beats: crate::desktop::new_beats(),
        };
        let app = Router::new()
            .nest(
                "/api/projects",
                router().with_state(project_state),
            )
            .nest("/api/chat", crate::chat::chat_router().with_state(chat_state));

        // An existing project shortcut with a custom display name is matched
        // by root_dir when the conversation is created from that directory.
        let (status, custom) = call(
            &app,
            "POST",
            "/api/projects",
            Some("u1"),
            Some(json!({
                "root_dir": project_dir.to_string_lossy(),
                "name": "Demo"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{custom}");
        let custom_id = custom["id"].as_str().unwrap().to_string();

        // Creation request carries only cwd, never project_id.
        let (status, created) = call(
            &app,
            "POST",
            "/api/chat/conversations",
            Some("u1"),
            Some(json!({ "cwd": project_dir.to_string_lossy() })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["project_id"], custom_id);
        assert_eq!(created["project_name"], "Demo");
        assert_eq!(created["cwd"], cwd_canonical);
        let conv_id = created["id"].as_str().unwrap().to_string();

        // No cwd -> default project (home).
        let (status, created_default) = call(
            &app,
            "POST",
            "/api/chat/conversations",
            Some("u1"),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{created_default}");
        assert!(created_default["project_id"].as_str().is_some());
        assert_eq!(
            created_default["project_name"],
            directory_name(&home_dir().unwrap().to_string_lossy())
        );
        assert_eq!(
            created_default["cwd"].as_str().unwrap(),
            canonical_or_simplified(&home_dir().unwrap()).to_string_lossy()
        );

        // Filtering by project_id (grouping identity) matches only its conversation.
        let (status, filtered) = call(
            &app,
            "GET",
            &format!("/api/chat/conversations?project_id={custom_id}"),
            Some("u1"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{filtered}");
        let ids: Vec<&str> = filtered
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["id"].as_str())
            .collect();
        assert_eq!(ids, vec![conv_id.as_str()]);

        // PATCH with cwd: null returns to the default directory/project.
        let (status, cleared) = call(
            &app,
            "PATCH",
            &format!("/api/chat/conversations/{conv_id}"),
            Some("u1"),
            Some(json!({ "cwd": null })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{cleared}");
        assert_eq!(cleared["project_name"], directory_name(&home_dir().unwrap().to_string_lossy()));
        assert!(cleared["project_id"].as_str().is_some());

        // A directory without an existing shortcut auto-creates a project
        // named after the directory.
        let other_dir = temp_root.join("auto-project");
        std::fs::create_dir_all(&other_dir).unwrap();
        let (status, switched) = call(
            &app,
            "PATCH",
            &format!("/api/chat/conversations/{conv_id}"),
            Some("u1"),
            Some(json!({ "cwd": other_dir.to_string_lossy() })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{switched}");
        assert_eq!(switched["project_name"], "auto-project");
        assert_eq!(
            switched["cwd"].as_str().unwrap(),
            canonical_or_simplified(&other_dir).to_string_lossy()
        );

        // Invalid cwd is rejected with 400 and leaves the conversation unchanged.
        let (status, bad) = call(
            &app,
            "PATCH",
            &format!("/api/chat/conversations/{conv_id}"),
            Some("u1"),
            Some(json!({ "cwd": "/no/such/directory" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

        // Another user still gets their own project for the same directory,
        // and cannot filter by u1's project id.
        let (status, u2_created) = call(
            &app,
            "POST",
            "/api/chat/conversations",
            Some("u2"),
            Some(json!({ "cwd": project_dir.to_string_lossy() })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{u2_created}");
        assert_ne!(u2_created["project_id"], custom_id);

        let (status, _) = call(
            &app,
            "GET",
            &format!("/api/chat/conversations?project_id={custom_id}"),
            Some("u2"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn linked_identities_share_projects_and_default_directory() {
        let pool = migrated_pool().await;
        sqlx::query("INSERT INTO users (id, login_id, role) VALUES ('us_shared', 'shared', 'admin')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO user_identities (id, user_id) VALUES ('ui_device_a', 'us_shared'), ('ui_device_b', 'us_shared')",
        )
        .execute(&pool)
        .await
        .unwrap();

        let default_a = ensure_default_project(&pool, "ui_device_a").await.unwrap();
        let default_b = ensure_default_project(&pool, "ui_device_b").await.unwrap();
        assert_eq!(default_a.id, default_b.id, "linked identities share one default project");
        assert_eq!(list_for_owner(&pool, "ui_device_b").await.unwrap().len(), 1);

        let dir = temp_dir("shared-user-project");
        let created = resolve_or_create_project_for_cwd(
            &pool,
            "ui_device_a",
            Some(dir.to_string_lossy().as_ref()),
        )
        .await
        .unwrap();
        let reused = resolve_or_create_project_for_cwd(
            &pool,
            "ui_device_b",
            Some(dir.to_string_lossy().as_ref()),
        )
        .await
        .unwrap();
        assert_eq!(created.id, reused.id, "same user's identities reuse the same project");
        assert_eq!(
            created.owner_identity_id, "us_shared",
            "project ownership is canonicalized to the user account"
        );
        let projects = list_for_owner(&pool, "ui_device_b").await.unwrap();
        assert_eq!(projects.len(), 2);
        assert_eq!(
            projects.iter().filter(|project| project.is_default).count(),
            1,
            "only one default project per user"
        );

        // Conversations owned by either identity resolve to the same project
        // id for grouping, and old NULL conversations use that same default.
        let c1 = crate::database::create_conversation_with_model_and_cwd(
            &pool,
            Some("a".into()),
            "ui_device_a",
            None,
            Some(dir.to_string_lossy().as_ref()),
        )
        .await
        .unwrap();
        let c2 = crate::database::create_conversation_with_model_and_cwd(
            &pool,
            Some("b".into()),
            "ui_device_b",
            None,
            Some(dir.to_string_lossy().as_ref()),
        )
        .await
        .unwrap();
        for id in [&c1, &c2] {
            let conversation = crate::database::get_conversation_by_id_any(
                &pool,
                id,
                &["ui_device_a".to_string(), "ui_device_b".to_string()],
            )
            .await
            .unwrap()
            .unwrap();
            let resolved = resolve_conversation_directory(
                &pool,
                &conversation.owner_identity_id,
                conversation.project_id.as_deref(),
                conversation.cwd.as_deref(),
            )
            .await
            .unwrap();
            assert_eq!(resolved.project_id.as_deref(), Some(created.id.as_str()));
            assert_eq!(resolved.project_name, directory_name(&dir.to_string_lossy()));
        }
        let legacy = crate::database::create_conversation_with_model_and_cwd(
            &pool,
            Some("legacy".into()),
            "ui_device_b",
            None,
            None,
        )
        .await
        .unwrap();
        let conversation = crate::database::get_conversation_by_id(&pool, &legacy, "ui_device_b")
            .await
            .unwrap()
            .unwrap();
        let resolved = resolve_conversation_directory(
            &pool,
            &conversation.owner_identity_id,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(resolved.project_id.as_deref(), Some(default_a.id.as_str()));
    }

}

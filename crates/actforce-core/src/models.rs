use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

// ============== Database Entities ==============

/// User entity
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct User {
    pub id: String,
    pub login_id: Option<String>,
    pub role: String,
    pub display_name: Option<String>,
    pub password_hash: Option<String>,
    pub password_salt: Option<String>,
    pub password_hash_algo: Option<String>,
    pub password_hash_iterations: Option<i32>,
    pub extra_json: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// User identity entity
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct UserIdentity {
    pub id: String,
    pub user_id: Option<String>,
    pub identifier: Option<String>,
    pub source: Option<String>,
    pub extra_json: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Skill entity
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub is_enabled: bool,
    pub content: Option<String>,
    pub program: Option<String>,
    pub extra_json: Option<String>,
    pub created_by: Option<String>,
    pub updated_by: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// System setting entity
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct SystemSetting {
    pub key: String,
    pub value_json: Option<String>,
    pub created_by: Option<String>,
    pub updated_by: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Quick prompt entity
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct QuickPrompt {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub prompt: String,
    pub icon: Option<String>,
    pub category: Option<String>,
    pub sort_order: i32,
    pub is_enabled: bool,
    pub created_by: Option<String>,
    pub updated_by: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

// ============== Request/Response DTOs ==============

/// Chat request
#[derive(Debug, Clone, Deserialize)]
pub struct AttachmentInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub mime_type: String,
    pub size: i64,
    pub data: String,
}

// ============== Quick Prompt DTOs ==============

/// Quick prompt response
#[derive(Debug, Clone, Serialize)]
pub struct QuickPromptResponse {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub prompt: String,
    pub icon: Option<String>,
    pub category: Option<String>,
    pub sort_order: i32,
    pub is_enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<QuickPrompt> for QuickPromptResponse {
    fn from(prompt: QuickPrompt) -> Self {
        Self {
            id: prompt.id,
            title: prompt.title,
            description: prompt.description,
            prompt: prompt.prompt,
            icon: prompt.icon,
            category: prompt.category,
            sort_order: prompt.sort_order,
            is_enabled: prompt.is_enabled,
            created_at: prompt.created_at,
            updated_at: prompt.updated_at,
        }
    }
}

/// Quick prompt create request
#[derive(Debug, Clone, Deserialize)]
pub struct QuickPromptCreate {
    pub title: String,
    pub description: Option<String>,
    pub prompt: String,
    pub icon: Option<String>,
    pub category: Option<String>,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
}

/// Quick prompt update request
#[derive(Debug, Clone, Deserialize)]
pub struct QuickPromptUpdate {
    pub title: Option<String>,
    pub description: Option<String>,
    pub prompt: Option<String>,
    pub icon: Option<String>,
    pub category: Option<String>,
    pub sort_order: Option<i32>,
    pub is_enabled: Option<bool>,
}

/// Quick prompt list response
#[derive(Debug, Clone, Serialize)]
pub struct QuickPromptListResponse {
    pub prompts: Vec<QuickPromptResponse>,
    pub total: usize,
}

fn default_true() -> bool {
    true
}

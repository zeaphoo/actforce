#![allow(dead_code)]
#![allow(unused_variables)]
#![allow(unused_mut)]

mod admin_bootstrap;
mod agent_context;
mod agent_runtime;
mod agent_routes;
mod app_config;
mod attachment_handler;
mod auth;
mod auto_start;
mod aupage;
mod builtin_knowledge;
mod builtin_skills;
mod artifacts;
mod channels;
mod checkpoints;
mod chat_api;
mod cli;
mod config;
mod database;
mod desktop;
mod disks;
mod file_delivery;
mod file_ops;
mod file_processing;
mod fs_browse;
mod file_index;
mod inference;
mod llm;
pub mod llm_oauth;
mod llm_refresh;
mod llm_usage;
mod local_providers;
mod model_catalog;
mod markdown_export;
mod models;
mod process;
mod projects;
mod session_routes;
pub mod session_reference;
mod session_search;
pub mod session_title;
mod subagent_routes;
mod session_ui_state;
mod session_files;
mod quick_prompts;
pub mod sessions;
mod skills;
mod stream;
mod system_metrics;

pub mod agent_features;
pub mod autonomy;

pub mod app;

pub use app::{run, run_with_factory, AppFactory, AppState, CommunityAppFactory};
pub use auth::{extract_user_from_token, ExtractedUser};
pub use builtin_skills::{
    get_builtin_skills, load_skill_from_json_content, BuiltinSkill,
};
pub use database::DbPool;

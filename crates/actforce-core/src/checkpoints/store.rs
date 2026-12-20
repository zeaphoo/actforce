//! Directory-scoped `.fodelta` checkpoint store managed by ActForce.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::fodelta::{Fodelta, FodeltaOutput};
use super::status::CheckpointFileChange;

pub const DOT_DIR: &str = ".fodelta";
pub const MARKER_FILE: &str = "actforce.json";
const MARKER_FORMAT: u32 = 1;
const MANAGED_BY: &str = "actforce";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StoreMarker {
    pub format: u32,
    pub managed_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenStore {
    Ready(CheckpointStore),
    NotInitialized,
    ForeignRepository,
    AncestorRepository,
    Unsupported(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointStore {
    cwd: PathBuf,
    fodelta: Fodelta,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnCommit {
    pub oid: String,
    pub parent: String,
}

impl CheckpointStore {
    pub fn open(cwd: &Path) -> Result<OpenStore> {
        let cwd = canonical(cwd);
        let dot = cwd.join(DOT_DIR);
        if dot.exists() {
            if !dot.is_dir() || read_marker(&dot).is_none() {
                return Ok(OpenStore::ForeignRepository);
            }
            return match Fodelta::discover(&cwd) {
                Ok(fodelta) => Ok(OpenStore::Ready(Self { cwd, fodelta })),
                Err(error) => Ok(OpenStore::Unsupported(error.to_string())),
            };
        }
        if ancestor_repository(&cwd).is_some() {
            return Ok(OpenStore::AncestorRepository);
        }
        Ok(OpenStore::NotInitialized)
    }

    pub fn ensure(cwd: &Path) -> Result<OpenStore> {
        match Self::open(cwd)? {
            OpenStore::Ready(store) => return Ok(OpenStore::Ready(store)),
            OpenStore::ForeignRepository => return Ok(OpenStore::ForeignRepository),
            OpenStore::AncestorRepository => return Ok(OpenStore::AncestorRepository),
            OpenStore::Unsupported(error) => return Ok(OpenStore::Unsupported(error)),
            OpenStore::NotInitialized => {}
        }
        let cwd = canonical(cwd);
        let fodelta = match Fodelta::discover(&cwd) {
            Ok(fodelta) => fodelta,
            Err(error) => return Ok(OpenStore::Unsupported(error.to_string())),
        };
        if let Err(error) = fodelta.init().and_then(|output| output.ensure_success("init")) {
            if let Ok(OpenStore::Ready(store)) = Self::open(&cwd) {
                return Ok(OpenStore::Ready(store));
            }
            return Err(error);
        }
        write_marker(&cwd.join(DOT_DIR))?;
        Ok(OpenStore::Ready(Self { cwd, fodelta }))
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }
    pub fn fodelta(&self) -> &Fodelta {
        &self.fodelta
    }

    pub fn ensure_baseline(&self) -> Result<String> {
        match self.fodelta.head_oid()? {
            Some(head) => {
                if self.fodelta.has_worktree_changes()? {
                    self.fodelta
                        .commit("actforce: session start", false)?
                        .ensure_success("commit baseline")?;
                    self.require_head()
                } else {
                    Ok(head)
                }
            }
            None => {
                self.fodelta
                    .commit("actforce: session start", true)?
                    .ensure_success("commit empty baseline")?;
                self.require_head()
            }
        }
    }

    pub fn commit_turn(&self, message: &str) -> Result<Option<TurnCommit>> {
        let parent = self.require_head()?;
        if !self.fodelta.has_worktree_changes()? {
            return Ok(None);
        }
        self.fodelta
            .commit(message, false)?
            .ensure_success("commit turn")?;
        let oid = self.require_head()?;
        Ok(Some(TurnCommit { oid, parent }))
    }

    pub fn head_oid(&self) -> Result<Option<String>> {
        self.fodelta.head_oid()
    }
    pub fn require_head(&self) -> Result<String> {
        self.head_oid()?
            .ok_or_else(|| anyhow::anyhow!("the checkpoint repository has no commits"))
    }
    pub fn changed_files(&self, base: &str, target: Option<&str>) -> Result<Vec<CheckpointFileChange>> {
        super::status::changes(self, base, target)
    }
    pub fn diff_name_status(&self, base: &str, target: Option<&str>) -> Result<FodeltaOutput> {
        self.fodelta.diff_name_status(base, target)
    }
    pub fn log_oneline(&self) -> Result<FodeltaOutput> {
        self.fodelta.log_oneline()
    }
}

pub fn marker_path(cwd: &Path) -> PathBuf {
    cwd.join(DOT_DIR).join(MARKER_FILE)
}

pub fn read_marker(dot: &Path) -> Option<StoreMarker> {
    let text = fs::read_to_string(dot.join(MARKER_FILE)).ok()?;
    let marker: StoreMarker = serde_json::from_str(&text).ok()?;
    (marker.format == MARKER_FORMAT && marker.managed_by == MANAGED_BY).then_some(marker)
}

fn write_marker(dot: &Path) -> Result<()> {
    let marker = StoreMarker {
        format: MARKER_FORMAT,
        managed_by: MANAGED_BY.to_string(),
    };
    let bytes = serde_json::to_vec_pretty(&marker)?;
    let target = dot.join(MARKER_FILE);
    let temporary = dot.join(format!("{MARKER_FILE}.tmp"));
    fs::write(&temporary, bytes).with_context(|| format!("write {}", temporary.display()))?;
    fs::rename(&temporary, &target).with_context(|| format!("rename {}", target.display()))?;
    Ok(())
}

fn ancestor_repository(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .skip(1)
        .find(|ancestor| ancestor.join(DOT_DIR).is_dir())
        .map(Path::to_path_buf)
}

fn canonical(cwd: &Path) -> PathBuf {
    cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf())
}

pub fn require_ready(store: OpenStore) -> Result<CheckpointStore> {
    match store {
        OpenStore::Ready(store) => Ok(store),
        OpenStore::NotInitialized => bail!("checkpoint repository is not initialized"),
        OpenStore::ForeignRepository => bail!("the .fodelta directory is not managed by actforce"),
        OpenStore::AncestorRepository => bail!("an ancestor directory owns a .fodelta repository"),
        OpenStore::Unsupported(error) => bail!("{error}"),
    }
}

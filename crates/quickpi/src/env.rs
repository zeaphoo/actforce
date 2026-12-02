//! `ExecutionEnv` wrapper that confines QuickPI's tools to ActForce-owned
//! directories and applies the bash guard.
//!
//! Ported from pi-star's `pi-star-core/src/agent/harness_env.rs` (Apache-2.0 /
//! MIT, see `../NOTICE`), with two ActForce-specific changes:
//!
//! * the allowed-root set is computed from the ActForce data root, and
//! * every shell command passes through [`crate::guard`] first.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use quickpi_tools::env::{
    AppendFile, ExecutionEnv, FileContent, FileInfo, FileSystem, Shell, ShellExecOptions,
    ShellOutput,
};
use quickpi_tools::error::{ExecutionError, ExecutionErrorCode, FileError, FileErrorCode};
use quickpi_tools::file_mutation_queue::{MutatingEnv, MutationQueueRegistry};
use quickpi_tools::os_env::OsExecutionEnv;

use crate::guard;

/// The set of directories ActForce tools may touch.
///
/// Roots are canonicalized before comparison so symlinks cannot be used to walk
/// outside them.
#[derive(Debug, Default)]
pub struct AllowedRoots {
    roots: Mutex<Vec<PathBuf>>,
}

impl AllowedRoots {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(roots: impl IntoIterator<Item = PathBuf>) -> Self {
        let set = Self::new();
        for root in roots {
            set.add(root);
        }
        set
    }

    pub fn add(&self, root: impl AsRef<Path>) {
        let root = resolve_existing(root.as_ref());
        if root.as_os_str().is_empty() {
            return;
        }
        let mut roots = self.roots.lock().expect("allowed roots poisoned");
        if !roots.iter().any(|existing| same_root(existing, &root)) {
            roots.push(root);
        }
    }

    pub fn snapshot(&self) -> Vec<PathBuf> {
        self.roots.lock().expect("allowed roots poisoned").clone()
    }

    pub fn is_allowed(&self, target: &Path) -> bool {
        let target = normalize_lexical(target);
        self.roots
            .lock()
            .expect("allowed roots poisoned")
            .iter()
            .any(|root| is_within(&target, root))
    }

    pub fn is_allowed_existing(&self, target: &Path) -> bool {
        let target = resolve_existing(target);
        self.roots
            .lock()
            .expect("allowed roots poisoned")
            .iter()
            .any(|root| is_within(&target, root))
    }
}

/// `ExecutionEnv` that authorizes every addressed path and guards shell commands.
pub struct AllowedEnv {
    inner: OsExecutionEnv,
    roots: Arc<AllowedRoots>,
    /// Temp paths this env created (tools stage large outputs there and read
    /// them back); everything else under the OS temp dir stays denied.
    temp_paths: Mutex<HashSet<PathBuf>>,
}

impl AllowedEnv {
    pub fn new(cwd: impl Into<PathBuf>, roots: Arc<AllowedRoots>) -> Self {
        Self {
            inner: OsExecutionEnv::with_cwd(cwd.into()),
            roots,
            temp_paths: Mutex::new(HashSet::new()),
        }
    }

    fn is_allowed(&self, path: &Path) -> bool {
        let resolved = resolve_existing(path);
        if self.roots.is_allowed_existing(&resolved) {
            return true;
        }
        let temp = self.temp_paths.lock().expect("temp paths poisoned");
        temp.contains(&resolved) || temp.iter().any(|root| resolved.starts_with(root))
    }

    fn remember_temp(&self, path: &Path) {
        self.temp_paths
            .lock()
            .expect("temp paths poisoned")
            .insert(resolve_existing(path));
    }

    async fn authorize(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        let absolute = self.inner.absolute_path(path, cancel).await?;
        if self.is_allowed(&absolute) {
            Ok(absolute)
        } else {
            Err(FileError::new(
                FileErrorCode::PermissionDenied,
                "path is outside the allowed roots",
            )
            .with_path(path))
        }
    }

    fn text_path(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }
}

#[async_trait]
impl FileSystem for AllowedEnv {
    fn cwd(&self) -> &Path {
        self.inner.cwd()
    }

    async fn absolute_path(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        self.inner.absolute_path(path, cancel).await
    }

    async fn join_path(
        &self,
        parts: &[&str],
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        self.inner.join_path(parts, cancel).await
    }

    async fn read_text_file(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<String, FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner
            .read_text_file(&Self::text_path(&path), cancel)
            .await
    }

    async fn read_text_lines(
        &self,
        path: &str,
        max_lines: Option<usize>,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<String>, FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner
            .read_text_lines(&Self::text_path(&path), max_lines, cancel)
            .await
    }

    async fn read_binary_file(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner
            .read_binary_file(&Self::text_path(&path), cancel)
            .await
    }

    async fn write_file(
        &self,
        path: &str,
        content: FileContent,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner
            .write_file(&Self::text_path(&path), content, cancel)
            .await
    }

    async fn append_file(
        &self,
        path: &str,
        content: FileContent,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner
            .append_file(&Self::text_path(&path), content, cancel)
            .await
    }

    async fn open_append_file(&self, path: &str) -> Result<Option<Box<dyn AppendFile>>, FileError> {
        let path = self.authorize(path, None).await?;
        self.inner.open_append_file(&Self::text_path(&path)).await
    }

    async fn truncate_file(
        &self,
        path: &str,
        len: u64,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner
            .truncate_file(&Self::text_path(&path), len, cancel)
            .await
    }

    async fn rename_file(
        &self,
        source: &str,
        dest: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        let source = self.authorize(source, cancel).await?;
        let dest = self.authorize(dest, cancel).await?;
        self.inner
            .rename_file(&Self::text_path(&source), &Self::text_path(&dest), cancel)
            .await
    }

    async fn file_info(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<FileInfo, FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner.file_info(&Self::text_path(&path), cancel).await
    }

    async fn list_dir(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<FileInfo>, FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner.list_dir(&Self::text_path(&path), cancel).await
    }

    async fn canonical_path(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        let path = self.authorize(path, cancel).await?;
        let canonical = self
            .inner
            .canonical_path(&Self::text_path(&path), cancel)
            .await?;
        if self.is_allowed(&canonical) {
            Ok(canonical)
        } else {
            Err(FileError::new(
                FileErrorCode::PermissionDenied,
                "path is outside the allowed roots",
            )
            .with_path(path.display().to_string()))
        }
    }

    async fn exists(
        &self,
        path: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<bool, FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner.exists(&Self::text_path(&path), cancel).await
    }

    async fn create_dir(
        &self,
        path: &str,
        recursive: bool,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner
            .create_dir(&Self::text_path(&path), recursive, cancel)
            .await
    }

    async fn remove(
        &self,
        path: &str,
        recursive: bool,
        force: bool,
        cancel: Option<&CancellationToken>,
    ) -> Result<(), FileError> {
        let path = self.authorize(path, cancel).await?;
        self.inner
            .remove(&Self::text_path(&path), recursive, force, cancel)
            .await
    }

    async fn create_temp_dir(
        &self,
        prefix: Option<&str>,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        let path = self.inner.create_temp_dir(prefix, cancel).await?;
        self.remember_temp(&path);
        Ok(path)
    }

    async fn create_temp_file(
        &self,
        prefix: &str,
        suffix: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<PathBuf, FileError> {
        let path = self.inner.create_temp_file(prefix, suffix, cancel).await?;
        self.remember_temp(&path);
        Ok(path)
    }

    async fn cleanup(&self) {
        <OsExecutionEnv as FileSystem>::cleanup(&self.inner).await
    }
}

#[async_trait]
impl Shell for AllowedEnv {
    async fn exec<'a>(
        &'a self,
        command: &str,
        options: ShellExecOptions<'a>,
    ) -> Result<ShellOutput, ExecutionError> {
        if let Err(reason) = guard::check_command(command) {
            return Err(ExecutionError::new(ExecutionErrorCode::Unknown, reason));
        }
        if let Some(cwd) = options.cwd.as_deref() {
            if !self.is_allowed(cwd) {
                return Err(ExecutionError::new(
                    ExecutionErrorCode::Unknown,
                    format!(
                        "command cwd {} is outside the allowed roots",
                        cwd.display()
                    ),
                ));
            }
        }
        self.inner.exec(command, options).await
    }

    async fn cleanup(&self) {
        <OsExecutionEnv as Shell>::cleanup(&self.inner).await
    }
}

impl ExecutionEnv for AllowedEnv {}

impl MutatingEnv for AllowedEnv {
    fn as_env(&self) -> &dyn ExecutionEnv {
        self
    }

    fn mutation_registry(&self) -> &MutationQueueRegistry {
        <OsExecutionEnv as MutatingEnv>::mutation_registry(&self.inner)
    }
}

/// Lexical normalization (no filesystem access).
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Resolve symlinks in the longest existing prefix and keep the missing tail.
pub fn resolve_existing(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        normalize_lexical(path)
    } else {
        normalize_lexical(&std::env::current_dir().unwrap_or_default().join(path))
    };
    let mut candidate = absolute.clone();
    let mut tail = Vec::new();
    loop {
        match candidate.canonicalize() {
            Ok(mut resolved) => {
                for part in tail.iter().rev() {
                    resolved.push(part);
                }
                return normalize_lexical(&resolved);
            }
            Err(_) => match candidate.file_name() {
                Some(name) => {
                    tail.push(name.to_os_string());
                    if !candidate.pop() {
                        return absolute;
                    }
                }
                None => return absolute,
            },
        }
    }
}

fn same_root(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

fn is_within(target: &Path, root: &Path) -> bool {
    if cfg!(windows) {
        let target_text = target.to_string_lossy().replace('\\', "/").to_lowercase();
        let root_text = root.to_string_lossy().replace('\\', "/").to_lowercase();
        target_text == root_text || target_text.starts_with(&format!("{root_text}/"))
    } else {
        target == root || target.starts_with(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickpi_tools::env::FileKind;

    #[tokio::test]
    async fn denies_paths_outside_the_allowed_roots() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let outside = temp.path().join("outside.txt");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&outside, "secret").unwrap();
        let roots = Arc::new(AllowedRoots::new());
        roots.add(&root);
        let env = AllowedEnv::new(&root, roots);

        let denied = env
            .read_text_file(outside.to_string_lossy().as_ref(), None)
            .await
            .unwrap_err();
        assert_eq!(denied.code, FileErrorCode::PermissionDenied);

        let write_denied = env
            .write_file(
                outside.to_string_lossy().as_ref(),
                FileContent::Text("overwrite".into()),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(write_denied.code, FileErrorCode::PermissionDenied);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "secret");
    }

    #[tokio::test]
    async fn allows_reads_writes_and_listing_inside_a_root() {
        let temp = tempfile::tempdir().unwrap();
        let roots = Arc::new(AllowedRoots::new());
        roots.add(temp.path());
        let env = AllowedEnv::new(temp.path(), roots);

        env.write_file("a.txt", FileContent::Text("hello".into()), None)
            .await
            .unwrap();
        assert_eq!(env.read_text_file("a.txt", None).await.unwrap(), "hello");
        let listing = env.list_dir(".", None).await.unwrap();
        assert!(listing.iter().any(|entry| entry.name == "a.txt"));
        assert!(matches!(
            env.file_info("a.txt", None).await.unwrap().kind,
            FileKind::File
        ));
    }

    #[tokio::test]
    async fn denies_renames_across_the_roots() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let outside = temp.path().join("outside.txt");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        let roots = Arc::new(AllowedRoots::new());
        roots.add(&root);
        let env = AllowedEnv::new(&root, roots);
        let error = env
            .rename_file("a.txt", outside.to_string_lossy().as_ref(), None)
            .await
            .unwrap_err();
        assert_eq!(error.code, FileErrorCode::PermissionDenied);
        assert!(root.join("a.txt").exists());
    }

    #[tokio::test]
    async fn blocks_guarded_shell_commands() {
        let temp = tempfile::tempdir().unwrap();
        let roots = Arc::new(AllowedRoots::new());
        roots.add(temp.path());
        let env = AllowedEnv::new(temp.path(), roots);
        let error = env
            .exec("sudo id", ShellExecOptions::default())
            .await
            .unwrap_err();
        assert!(error.message.contains("bash guard"), "{}", error.message);
    }
}

//! Minimal fodelta CLI adapter.
//!
//! Only `init`, `commit`, `diff`, `log`, `show` and `status` are allowed; the
//! adapter never calls `restore` or `rollback` and never writes worktree files.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use anyhow::{anyhow, bail, Context, Result};

const MAX_READ_BYTES: usize = 2 * 1024 * 1024;
const MAX_LOG_BYTES: usize = 1024 * 1024;
const ALLOWED_SUBCOMMANDS: &[&str] = &["init", "commit", "diff", "log", "show", "status"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fodelta {
    bin: PathBuf,
    cwd: PathBuf,
    version: String,
}

#[derive(Debug)]
pub struct FodeltaOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub truncated: bool,
}

impl FodeltaOutput {
    pub fn success(&self) -> bool {
        self.status.success()
    }
    pub fn ensure_success(&self, action: &str) -> Result<()> {
        if self.success() {
            return Ok(());
        }
        let detail = if self.stderr.is_empty() {
            format!("exit status {}", self.status)
        } else {
            self.stderr.clone()
        };
        bail!("fodelta {action} failed ({detail})")
    }
}

impl Fodelta {
    pub fn discover(cwd: &Path) -> Result<Self> {
        let bin = discover_bin()?;
        let version = probe_version(&bin)?;
        Ok(Self {
            bin,
            cwd: cwd.to_path_buf(),
            version,
        })
    }

    pub fn from_bin(cwd: &Path, bin: PathBuf) -> Result<Self> {
        let version = probe_version(&bin)?;
        Ok(Self {
            bin,
            cwd: cwd.to_path_buf(),
            version,
        })
    }

    pub fn bin(&self) -> &Path {
        &self.bin
    }
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }
    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn allowed_subcommands() -> &'static [&'static str] {
        ALLOWED_SUBCOMMANDS
    }

    pub fn init(&self) -> Result<FodeltaOutput> {
        let mut command = self.command();
        command.arg("init");
        self.run(command, MAX_READ_BYTES)
    }

    pub fn commit(&self, message: &str, allow_empty: bool) -> Result<FodeltaOutput> {
        let mut command = self.command();
        command.args(["commit", "-m", message]);
        if allow_empty {
            command.arg("--allow-empty");
        }
        self.run(command, MAX_READ_BYTES)
    }

    pub fn diff_name_status(&self, base: &str, target: Option<&str>) -> Result<FodeltaOutput> {
        let mut command = self.command();
        command.arg("diff").arg(base);
        if let Some(target) = target {
            command.arg(target);
        }
        command.args(["--name-status", "-z", "--max-bytes"]);
        command.arg(MAX_READ_BYTES.to_string());
        self.run(command, MAX_READ_BYTES)
    }

    pub fn diff_patch(
        &self,
        base: &str,
        target: Option<&str>,
        path: Option<&str>,
        max_bytes: usize,
    ) -> Result<FodeltaOutput> {
        let mut command = self.command();
        command.arg("diff").arg(base);
        if let Some(target) = target {
            command.arg(target);
        }
        command.arg("--max-bytes").arg(max_bytes.to_string());
        if let Some(path) = path {
            command.arg("--").arg(path);
        }
        self.run(command, max_bytes)
    }

    pub fn log_oneline(&self) -> Result<FodeltaOutput> {
        let mut command = self.command();
        command.args(["log", "--oneline"]);
        self.run(command, MAX_LOG_BYTES)
    }

    pub fn status(&self) -> Result<FodeltaOutput> {
        let mut command = self.command();
        command.arg("status");
        self.run(command, MAX_READ_BYTES)
    }

    pub fn head_oid(&self) -> Result<Option<String>> {
        let output = self.log_oneline()?;
        if output.success() {
            let first = String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .next()
                .map(str::to_owned);
            return Ok(first.filter(|oid| !oid.is_empty()));
        }
        if output.stderr.contains("no commits yet") {
            return Ok(None);
        }
        output.ensure_success("log")?;
        Ok(None)
    }

    pub fn has_worktree_changes(&self) -> Result<bool> {
        let output = self.diff_name_status("HEAD", None)?;
        output.ensure_success("diff HEAD")?;
        Ok(!output.stdout.is_empty())
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.bin);
        command
            .arg("-C")
            .arg(&self.cwd)
            .args(["--color", "never", "--jobs", "2"]);
        if supports_filter_ignored(&self.version) {
            command.arg("--filter-ignored");
        }
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("FODELTA_") {
                command.env_remove(key);
            }
        }
        command
            .env("FODELTA_AUTHOR_NAME", "actforce")
            .env("FODELTA_AUTHOR_EMAIL", "actforce@localhost");
        command
    }

    fn run(&self, mut command: Command, max_stdout: usize) -> Result<FodeltaOutput> {
        let output = command
            .output()
            .with_context(|| format!("run {}", self.bin.display()))?;
        let mut stdout = output.stdout;
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let mut truncated = stdout.len() > max_stdout
            || stderr.to_ascii_lowercase().contains("output truncated");
        if stdout.len() > max_stdout {
            stdout.truncate(max_stdout);
            truncated = true;
        }
        Ok(FodeltaOutput {
            status: output.status,
            stdout,
            stderr,
            truncated,
        })
    }
}

fn discover_bin() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("FODELTA_BIN").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(path);
        if !path.is_file() {
            bail!("FODELTA_BIN does not name a file: {}", path.display());
        }
        return Ok(path);
    }
    let name = if cfg!(windows) { "fodelta.exe" } else { "fodelta" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            for candidate in [
                parent.join("bin").join(name),
                parent.join("pi-runtime").join("bin").join(name),
                parent.join("resources").join("bin").join(name),
            ] {
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }
    #[cfg(debug_assertions)]
    {
        let candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("app")
            .join("pi-runtime")
            .join("bin")
            .join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    bail!("fodelta was not found (expected FODELTA_BIN, pi-runtime/bin/{name} or PATH)")
}

fn probe_version(bin: &Path) -> Result<String> {
    if !bin.is_file() {
        bail!("fodelta not found: {}", bin.display());
    }
    let output = Command::new(bin)
        .arg("--version")
        .output()
        .with_context(|| format!("run {} --version", bin.display()))?;
    if !output.status.success() {
        bail!(
            "fodelta --version failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text
        .split_whitespace()
        .find(|part| part.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .ok_or_else(|| anyhow!("fodelta --version did not print a version: {text}"))?;
    Ok(version.trim_start_matches('v').to_string())
}

fn supports_filter_ignored(version: &str) -> bool {
    let mut parts = version.split('.');
    let major = parts.next().and_then(|part| part.parse::<u64>().ok());
    let minor = parts.next().and_then(|part| part.parse::<u64>().ok());
    let patch = parts
        .next()
        .and_then(|part| part.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|part| part.parse::<u64>().ok());
    matches!((major, minor, patch), (Some(major), Some(minor), Some(patch))
        if (major, minor, patch) >= (0, 4, 0))
}

#[allow(dead_code)]
fn _unused(_: OsString) {}

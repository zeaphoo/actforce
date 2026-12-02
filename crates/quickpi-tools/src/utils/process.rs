//! Run a child process with a deadline while keeping its pipes drained.
//!
//! `Command::output()` has no timeout: a `git` process stuck on an iCloud or
//! network volume blocks its caller (and a blocking-pool thread) forever. This
//! helper polls for exit and kills the child at the deadline.
//!
//! stdout/stderr are read on their own threads. Waiting for `try_wait` without
//! draining would deadlock a command whose output exceeds the pipe buffer
//! (large `git diff`/`git show`), and it would then be killed by the deadline.

use std::io::{self, Read};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);
/// stderr is only used for diagnostics; never let a failing command grow it
/// without bound.
const MAX_STDERR_BYTES: usize = 64 * 1024;

/// Spawn `command` (stdin is closed) and wait up to `timeout`.
///
/// Returns `ErrorKind::TimedOut` after killing the child when the deadline
/// passes. The child is always reaped.
pub fn output_with_timeout(command: &mut Command, timeout: Duration) -> io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;

    let stdout = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    });
    let stderr = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            let _ = pipe.read_to_end(&mut buffer);
            buffer
        })
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                // Do not join the reader threads here: the command's own
                // children (a hook, fsmonitor, a shell's `sleep`) may still
                // hold the pipe open, and joining would wait past the
                // deadline. The detached readers end when the pipe closes.
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("command timed out after {timeout:?}"),
                ));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
    };

    // Both pipes close when the (reaped) child is done; joining cannot hang
    // here because there is no deadline left to overshoot.
    let stdout = stdout
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr = stderr
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

#[derive(Debug)]
pub struct CappedOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The stdout reader hit the byte cap; the child was killed and `stdout`
    /// is a prefix of what the command produced.
    pub truncated: bool,
}

/// Like [`output_with_timeout`], but stop keeping stdout after
/// `max_stdout_bytes` and kill the child.
///
/// `git status -uall` / `git ls-files --others` can enumerate an unignored
/// directory tree of any size. The caller only needs a bounded prefix, so the
/// command must not be allowed to fill memory with the rest.
pub fn output_with_timeout_capped(
    command: &mut Command,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> io::Result<CappedOutput> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;

    let stdout = Arc::new(Mutex::new(Vec::new()));
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let truncated = Arc::new(AtomicBool::new(false));

    let stdout_reader = child.stdout.take().map(|mut pipe| {
        let buffer = Arc::clone(&stdout);
        let truncated = Arc::clone(&truncated);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 16 * 1024];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        let mut buffer = buffer.lock().unwrap_or_else(|error| error.into_inner());
                        let remaining = max_stdout_bytes.saturating_sub(buffer.len());
                        if remaining == 0 {
                            truncated.store(true, Ordering::SeqCst);
                        } else if read > remaining {
                            buffer.extend_from_slice(&chunk[..remaining]);
                            truncated.store(true, Ordering::SeqCst);
                        } else {
                            buffer.extend_from_slice(&chunk[..read]);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })
    });

    let stderr_reader = child.stderr.take().map(|mut pipe| {
        let buffer = Arc::clone(&stderr);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8 * 1024];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        let mut buffer = buffer.lock().unwrap_or_else(|error| error.into_inner());
                        let remaining = MAX_STDERR_BYTES.saturating_sub(buffer.len());
                        if remaining > 0 {
                            buffer.extend_from_slice(&chunk[..read.min(remaining)]);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if truncated.load(Ordering::SeqCst) => {
                let _ = child.kill();
                break child.wait()?;
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("command timed out after {timeout:?}"),
                ));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
    };

    let was_truncated = truncated.load(Ordering::SeqCst);
    // On the capped path the child may have left a grandchild holding the
    // pipe; joining could block past the deadline. Snapshot the prefix and
    // let the detached reader finish on its own instead.
    if !was_truncated {
        if let Some(handle) = stdout_reader {
            let _ = handle.join();
        }
        if let Some(handle) = stderr_reader {
            let _ = handle.join();
        }
    }
    let stdout = stdout
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    let stderr = stderr
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    Ok(CappedOutput {
        status,
        stdout,
        stderr,
        truncated: was_truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    #[cfg(unix)]
    #[test]
    fn kills_a_command_that_exceeds_the_deadline() {
        let started = Instant::now();
        let error = output_with_timeout(
            Command::new("sh").args(["-c", "sleep 10"]),
            Duration::from_millis(200),
        )
        .expect_err("must time out");
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "killed promptly"
        );
    }

    #[cfg(unix)]
    #[test]
    fn drains_output_larger_than_the_pipe_buffer() {
        // 256 KiB; a non-draining wait would block until the timeout kills it.
        let output = output_with_timeout(
            Command::new("sh").args(["-c", "head -c 262144 /dev/zero"]),
            Duration::from_secs(10),
        )
        .expect("must complete");
        assert!(output.status.success());
        assert_eq!(output.stdout.len(), 262_144);
    }

    #[cfg(unix)]
    #[test]
    fn stops_reading_at_the_stdout_cap() {
        let output = output_with_timeout_capped(
            Command::new("sh").args(["-c", "head -c 262144 /dev/zero"]),
            Duration::from_secs(10),
            1024,
        )
        .expect("must complete");
        assert!(output.truncated, "reader must report the cap");
        assert_eq!(output.stdout.len(), 1024);
    }

    #[cfg(unix)]
    #[test]
    fn a_capped_command_is_killed_promptly() {
        let started = Instant::now();
        let output = output_with_timeout_capped(
            // `yes` would produce output forever without the cap.
            Command::new("sh").args(["-c", "yes x"]),
            Duration::from_secs(10),
            512,
        )
        .expect("must complete");
        assert!(output.truncated);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn a_short_command_is_not_marked_truncated() {
        let output = output_with_timeout_capped(
            Command::new("sh").args(["-c", "printf out"]),
            Duration::from_secs(10),
            1024,
        )
        .expect("must complete");
        assert!(!output.truncated);
        assert_eq!(output.stdout, b"out");
    }

    #[cfg(unix)]
    #[test]
    fn passes_through_status_and_streams() {
        let output = output_with_timeout(
            Command::new("sh").args(["-c", "printf out; printf err >&2; exit 3"]),
            Duration::from_secs(10),
        )
        .expect("must complete");
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"out");
        assert_eq!(output.stderr, b"err");
    }
}

//! Lightweight MCP `stdio` shim that auto-spawns and forwards JSON-RPC lines to the daemon.
//!
//! Only raw JSON-RPC bytes received from the daemon are ever written to `stdout`. All diagnostics
//! go strictly to `stderr`.

use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Result, SetuError};

use super::ipc::LocalStream;
use super::paths::RepoPaths;

const CONNECT_TIMEOUT: Duration = Duration::from_millis(2_000);
const MAX_BACKOFF: Duration = Duration::from_millis(50);

fn spawn_daemon(paths: &RepoPaths, idle_timeout: Duration) -> Result<()> {
    let exe = std::env::current_exe()?;
    let cache_root = paths.cache_dir.parent().unwrap_or(&paths.cache_dir);
    let idle_secs = idle_timeout.as_secs().max(1);

    let stderr_stdio = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.log_path)
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());

    Command::new(exe)
        .arg("daemon")
        .arg("--root")
        .arg(&paths.repo_root)
        .arg("--cache-dir")
        .arg(cache_root)
        .arg("--idle-secs")
        .arg(idle_secs.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr_stdio)
        .spawn()?;

    Ok(())
}

fn connect_or_spawn(paths: &RepoPaths, idle_timeout: Duration) -> Result<LocalStream> {
    if let Ok(stream) = LocalStream::connect(&paths.endpoint_path) {
        return Ok(stream);
    }

    spawn_daemon(paths, idle_timeout)?;

    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let mut backoff = Duration::from_millis(5);
    loop {
        if let Ok(stream) = LocalStream::connect(&paths.endpoint_path) {
            return Ok(stream);
        }
        if Instant::now() >= deadline {
            return Err(SetuError::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "timed out waiting for daemon at {}",
                    paths.endpoint_path.display()
                ),
            )));
        }
        thread::sleep(backoff);
        backoff = (backoff + Duration::from_millis(5)).min(MAX_BACKOFF);
    }
}

/// Connects to (or spawns) the repository daemon and bridges `stdin`/`stdout` line-by-line.
pub(crate) fn run_stdio_shim(paths: &RepoPaths, idle_timeout: Duration) -> Result<()> {
    let mut write_stream = connect_or_spawn(paths, idle_timeout)?;
    let read_stream = write_stream.try_clone()?;

    let reader_handle = thread::spawn(move || {
        let mut reader = BufReader::new(read_stream);
        let stdout = io::stdout();
        let mut out = stdout.lock();
        let mut line = String::new();

        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if out.write_all(line.as_bytes()).is_err() || out.flush().is_err() {
                        break;
                    }
                }
            }
        }
    });

    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if write_stream.write_all(line.as_bytes()).is_err() || write_stream.flush().is_err()
                {
                    break;
                }
            }
            Err(err) => return Err(SetuError::Io(err)),
        }
    }

    let _ = write_stream.shutdown_write();
    let _ = reader_handle.join();
    Ok(())
}

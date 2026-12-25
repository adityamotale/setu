//! Background indexing daemon with instant handshake and idle self-reclaim.
//!
//! Binds the local IPC endpoint before opening `WorkspaceIndex` so MCP shims connect and complete
//! `initialize` / `ping` / `tools/list` in `< 5 ms` even while a cold index runs in the background.

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::Result;
use crate::graph::GraphEngine;
use crate::lsp::{LspPool, LspPoolConfig};
use crate::mcp::{
    ControlOutcome, handle_control_method, handle_jsonrpc_line_with_sync, internal_error_line,
};
use crate::workspace::WorkspaceIndex;

use super::ipc::{LocalListener, LocalStream};
use super::paths::RepoPaths;

const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(15);
const LSP_REAP_INTERVAL: Duration = Duration::from_secs(10);
pub(crate) const DEFAULT_SYNC_COOLDOWN: Duration = Duration::from_millis(1_000);

/// Runtime configuration for `run_daemon`.
pub(crate) struct DaemonConfig {
    pub(crate) paths: RepoPaths,
    pub(crate) idle_timeout: Duration,
    pub(crate) sync_cooldown: Duration,
}

struct DaemonState {
    workspace: Option<WorkspaceIndex>,
    graph_engine: GraphEngine,
    lsp_pool: LspPool,
    init_error: Option<String>,
    active_clients: usize,
    last_activity: Instant,
}

type SharedState = Arc<(Mutex<DaemonState>, Condvar)>;

struct ClientGuard {
    shared: SharedState,
}

impl Drop for ClientGuard {
    fn drop(&mut self) {
        let mut state = lock_state(&self.shared.0);
        state.active_clients = state.active_clients.saturating_sub(1);
        state.last_activity = Instant::now();
    }
}

fn lock_state(mutex: &Mutex<DaemonState>) -> std::sync::MutexGuard<'_, DaemonState> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs the daemon until no clients are connected for at least `cfg.idle_timeout`.
pub(crate) fn run_daemon(cfg: DaemonConfig) -> Result<()> {
    let listener = LocalListener::bind(&cfg.paths.endpoint_path)?;
    listener.set_nonblocking(true)?;

    let shared: SharedState = Arc::new((
        Mutex::new(DaemonState {
            workspace: None,
            graph_engine: GraphEngine::new(cfg.paths.repo_root.clone()),
            lsp_pool: LspPool::new(cfg.paths.repo_root.clone(), LspPoolConfig::default()),
            init_error: None,
            active_clients: 0,
            last_activity: Instant::now(),
        }),
        Condvar::new(),
    ));

    // Index on a background thread so control handshakes never block on cold indexing.
    let init_shared = Arc::clone(&shared);
    let repo_root = cfg.paths.repo_root.clone();
    let db_dir = cfg.paths.db_dir.clone();
    let sync_cooldown = cfg.sync_cooldown;
    let init_handle = thread::spawn(move || {
        let result = WorkspaceIndex::open(&repo_root, &db_dir).and_then(|mut ws| {
            ws.set_sync_cooldown(sync_cooldown);
            let stats = ws.sync()?;
            eprintln!(
                "daemon indexed {}: added={} updated={} removed={} unchanged={} sync_ms={}",
                repo_root.display(),
                stats.added,
                stats.updated,
                stats.removed,
                stats.unchanged,
                stats.elapsed_ms
            );
            Ok(ws)
        });

        let (lock, cvar) = &*init_shared;
        let mut state = lock_state(lock);
        match result {
            Ok(ws) => state.workspace = Some(ws),
            Err(err) => {
                eprintln!("daemon init error: {err}");
                state.init_error = Some(err.to_string());
            }
        }
        cvar.notify_all();
    });

    let mut last_reap = Instant::now();
    loop {
        match listener.accept() {
            Ok(stream) => {
                {
                    let mut state = lock_state(&shared.0);
                    state.active_clients = state.active_clients.saturating_add(1);
                    state.last_activity = Instant::now();
                }
                let client_shared = Arc::clone(&shared);
                thread::spawn(move || handle_client(stream, client_shared));
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                if last_reap.elapsed() >= LSP_REAP_INTERVAL {
                    let reaped = {
                        let mut state = lock_state(&shared.0);
                        state.lsp_pool.reap_idle()
                    };
                    if reaped > 0 {
                        eprintln!("daemon reaped {reaped} idle LSP server(s)");
                    }
                    last_reap = Instant::now();
                }
                let is_idle = {
                    let state = lock_state(&shared.0);
                    state.active_clients == 0 && state.last_activity.elapsed() >= cfg.idle_timeout
                };
                if is_idle {
                    break;
                }
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(err) => {
                eprintln!("daemon accept error: {err}");
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
        }
    }

    listener.cleanup();
    let _ = init_handle.join();
    {
        let mut state = lock_state(&shared.0);
        state.lsp_pool.shutdown_all();
    }
    Ok(())
}

fn handle_client(stream: LocalStream, shared: SharedState) {
    let _guard = ClientGuard {
        shared: Arc::clone(&shared),
    };

    let mut write_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("daemon stream clone error: {err}");
            return;
        }
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }

                let response = match handle_control_method(trimmed) {
                    ControlOutcome::Handled(opt) => opt,
                    ControlOutcome::NeedsWorkspace => Some(dispatch_tool_call(&shared, trimmed)),
                };

                {
                    let mut state = lock_state(&shared.0);
                    state.last_activity = Instant::now();
                }

                if let Some(resp) = response
                    && (write_stream.write_all(resp.as_bytes()).is_err()
                        || write_stream.write_all(b"\n").is_err()
                        || write_stream.flush().is_err())
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

fn dispatch_tool_call(shared: &SharedState, line: &str) -> String {
    let (lock, cvar) = &**shared;
    let mut state = lock_state(lock);
    while state.workspace.is_none() && state.init_error.is_none() {
        state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
    }

    if let Some(err) = state.init_error.as_deref() {
        return internal_error_line(line, format!("workspace init error: {err}"));
    }

    let DaemonState {
        workspace,
        graph_engine,
        lsp_pool,
        ..
    } = &mut *state;

    let Some(workspace) = workspace.as_mut() else {
        return internal_error_line(line, "workspace unavailable");
    };

    handle_jsonrpc_line_with_sync(workspace, graph_engine, lsp_pool, line, true)
        .unwrap_or_else(|| internal_error_line(line, "missing tool response"))
}

//! Warm, lazy LSP server pool with pre-query disk sync and idle RAM reclaim.
//!
//! Servers are keyed by `(LspServerKind, project_root)` so `.ts`/`.tsx`/`.js`/`.jsx` files in
//! the same project share a single process, while distinct manifest roots stay isolated.
//! Each query validates and syncs the target document from disk using its content hash before
//! issuing the JSON-RPC request. Failed or exited servers are evicted so subsequent queries
//! respawn cleanly.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{Result, SetuError};
use crate::io::hash_content;
use crate::lsp::client::{
    LspCallHierarchyItem, LspCapabilities, LspClient, LspDiagnostic, LspIncomingCall, LspLocation,
    LspOutgoingCall,
};
use crate::lsp::config::{self, LspServerKind, LspServerSpec};
use crate::lsp::coords::{self, LspPosition};
use crate::lsp::roots;
use crate::types::Language;

type ServerKey = (LspServerKind, PathBuf);
type DiscoverFn = Box<dyn Fn(Language) -> Result<LspServerSpec> + Send>;
type SpawnFn = Box<dyn Fn(&LspServerSpec, &Path) -> Result<LspClient> + Send>;

/// Outcome of syncing a modified file with its LSP server and collecting diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileDiagnostics {
    pub(crate) file: PathBuf,
    pub(crate) language: Language,
    pub(crate) diagnostics: Vec<LspDiagnostic>,
    pub(crate) skipped_reason: Option<String>,
}

/// Timeout policy for `LspPool` lifecycle and query operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LspPoolConfig {
    pub(crate) idle_timeout: Duration,
    pub(crate) init_timeout: Duration,
    pub(crate) request_timeout: Duration,
    pub(crate) shutdown_timeout: Duration,
}

impl Default for LspPoolConfig {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(300),
            init_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(15),
            shutdown_timeout: Duration::from_secs(2),
        }
    }
}

struct SyncedDoc {
    uri: String,
    version: i32,
    content_hash: u64,
}

struct PooledServer {
    client: LspClient,
    last_used: Instant,
    opened_docs: HashMap<PathBuf, SyncedDoc>,
}

struct PreparedDoc {
    abs_path: PathBuf,
    uri: String,
    language_id: &'static str,
    text: String,
    content_hash: u64,
}

/// Manages long-lived, lazily spawned `LspClient` instances scoped to `repo_root`.
pub(crate) struct LspPool {
    repo_root: PathBuf,
    config: LspPoolConfig,
    servers: HashMap<ServerKey, PooledServer>,
    discover: DiscoverFn,
    spawn: SpawnFn,
}

impl LspPool {
    /// Creates a pool using host `PATH` / `SETU_LSP_*` discovery and stdio subprocess spawning.
    pub(crate) fn new(repo_root: PathBuf, config: LspPoolConfig) -> Self {
        Self {
            repo_root,
            config,
            servers: HashMap::new(),
            discover: Box::new(config::discover_server),
            spawn: Box::new(LspClient::spawn),
        }
    }

    #[cfg(test)]
    fn with_hooks(
        repo_root: PathBuf,
        config: LspPoolConfig,
        discover: DiscoverFn,
        spawn: SpawnFn,
    ) -> Self {
        Self {
            repo_root,
            config,
            servers: HashMap::new(),
            discover,
            spawn,
        }
    }

    /// Returns negotiated capabilities for `lang` after ensuring `file_path` is synced.
    pub(crate) fn capabilities(
        &mut self,
        lang: Language,
        file_path: &Path,
    ) -> Result<LspCapabilities> {
        self.with_synced_server(lang, file_path, |client, _uri, _timeout| {
            Ok(client.capabilities())
        })
    }

    /// Queries `textDocument/references` for `file_path` at `pos`.
    pub(crate) fn references(
        &mut self,
        lang: Language,
        file_path: &Path,
        pos: LspPosition,
        include_declaration: bool,
    ) -> Result<Vec<LspLocation>> {
        self.with_synced_server(lang, file_path, |client, uri, timeout| {
            client.references(uri, pos, include_declaration, timeout)
        })
    }

    /// Queries `textDocument/definition` for `file_path` at `pos`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn definition(
        &mut self,
        lang: Language,
        file_path: &Path,
        pos: LspPosition,
    ) -> Result<Vec<LspLocation>> {
        self.with_synced_server(lang, file_path, |client, uri, timeout| {
            client.definition(uri, pos, timeout)
        })
    }

    /// Queries `textDocument/prepareCallHierarchy` for `file_path` at `pos`.
    pub(crate) fn prepare_call_hierarchy(
        &mut self,
        lang: Language,
        file_path: &Path,
        pos: LspPosition,
    ) -> Result<Vec<LspCallHierarchyItem>> {
        self.with_synced_server(lang, file_path, |client, uri, timeout| {
            client.prepare_call_hierarchy(uri, pos, timeout)
        })
    }

    /// Queries `callHierarchy/incomingCalls` for `item` on the server owning `file_path`.
    pub(crate) fn incoming_calls(
        &mut self,
        lang: Language,
        file_path: &Path,
        item: &LspCallHierarchyItem,
    ) -> Result<Vec<LspIncomingCall>> {
        self.with_synced_server(lang, file_path, |client, _uri, timeout| {
            client.incoming_calls(item, timeout)
        })
    }

    /// Queries `callHierarchy/outgoingCalls` for `item` on the server owning `file_path`.
    pub(crate) fn outgoing_calls(
        &mut self,
        lang: Language,
        file_path: &Path,
        item: &LspCallHierarchyItem,
    ) -> Result<Vec<LspOutgoingCall>> {
        self.with_synced_server(lang, file_path, |client, _uri, timeout| {
            client.outgoing_calls(item, timeout)
        })
    }

    /// Returns `true` if the server owning `file_path` is currently indexing.
    pub(crate) fn is_indexing(&self, lang: Language, file_path: &Path) -> bool {
        let Ok(spec) = (self.discover)(lang) else {
            return false;
        };
        let abs_path = self.resolve_abs_path(file_path);
        let project_root = roots::resolve_project_root(&self.repo_root, &abs_path, lang);
        self.servers
            .get(&(spec.kind, project_root))
            .is_some_and(|server| server.client.is_indexing())
    }

    /// Waits for an actively indexing server owning `file_path` to reach readiness.
    ///
    /// Returns `true` if ready, `false` if still indexing after `init_timeout`.
    pub(crate) fn wait_until_ready(&mut self, lang: Language, file_path: &Path) -> bool {
        let Ok(spec) = (self.discover)(lang) else {
            return true;
        };
        let abs_path = self.resolve_abs_path(file_path);
        let project_root = roots::resolve_project_root(&self.repo_root, &abs_path, lang);
        let timeout = self.config.init_timeout;
        let Some(server) = self.servers.get_mut(&(spec.kind, project_root)) else {
            return true;
        };
        let ready = server.client.wait_until_ready(timeout);
        server.last_used = Instant::now();
        ready
    }

    /// Sends best-effort `textDocument/didClose` for any active server tracking `file_path`.
    pub(crate) fn notify_file_deleted(&mut self, file_path: &Path) {
        let abs_path = self.resolve_abs_path(file_path);
        for server in self.servers.values_mut() {
            if let Some(doc) = server.opened_docs.remove(&abs_path) {
                let _ = server.client.did_close(&doc.uri);
            }
        }
    }

    /// Syncs modified `files` with warm (or lazily spawned) LSP servers and collects
    /// errors & warnings (`severity <= 2`) bounded by `settle_timeout`.
    ///
    /// Unsupported languages (e.g., `Language::C`), missing binaries, and server errors degrade
    /// gracefully into per-file `skipped_reason` entries and never panic or fail the caller.
    pub(crate) fn sync_and_diagnostics(
        &mut self,
        files: &[(Language, PathBuf)],
        settle_timeout: Duration,
    ) -> Vec<FileDiagnostics> {
        let mut results: Vec<FileDiagnostics> = Vec::with_capacity(files.len());
        let mut grouped: HashMap<ServerKey, Vec<(usize, PreparedDoc)>> = HashMap::new();
        let mut key_order: Vec<ServerKey> = Vec::new();

        for (lang, file_path) in files {
            let abs_path = self.resolve_abs_path(file_path);
            let idx = results.len();
            results.push(FileDiagnostics {
                file: file_path.clone(),
                language: *lang,
                diagnostics: Vec::new(),
                skipped_reason: None,
            });

            if config::lsp_language_id(*lang, &abs_path).is_none() {
                results[idx].skipped_reason = Some(format!("no LSP for {lang:?}"));
                continue;
            }

            let doc = match self.prepare_document(*lang, &abs_path) {
                Ok(d) => d,
                Err(err) => {
                    results[idx].skipped_reason = Some(format!("unavailable ({err})"));
                    continue;
                }
            };

            let key = match self.acquire_server_key(*lang, &abs_path) {
                Ok(k) => k,
                Err(err) => {
                    results[idx].skipped_reason = Some(format!("unavailable ({err})"));
                    continue;
                }
            };

            if !grouped.contains_key(&key) {
                key_order.push(key.clone());
            }
            grouped.entry(key).or_default().push((idx, doc));
        }

        let deadline = Instant::now() + settle_timeout;
        for key in key_order {
            let Some(entries) = grouped.remove(&key) else {
                continue;
            };
            let mut evict = false;
            let request_timeout = self.config.request_timeout;

            if let Some(server) = self.servers.get_mut(&key) {
                let mut uris = Vec::with_capacity(entries.len());
                let mut synced: Vec<(usize, String)> = Vec::with_capacity(entries.len());
                let all_uris: Vec<String> = entries.iter().map(|(_, d)| d.uri.clone()).collect();
                let before_gens = server.client.snapshot_diag_generations(&all_uris);

                for (idx, doc) in entries {
                    match sync_document(server, &doc) {
                        Ok(()) => {
                            uris.push(doc.uri.clone());
                            synced.push((idx, doc.uri));
                        }
                        Err(err) => {
                            if is_dead_server_error(&err) {
                                evict = true;
                            }
                            results[idx].skipped_reason = Some(format!("unavailable ({err})"));
                        }
                    }
                }

                if !uris.is_empty() && !evict {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    let fresh = server
                        .client
                        .wait_for_diagnostics(&uris, &before_gens, remaining);
                    let supports_pull = server.client.capabilities().diagnostic;
                    server.last_used = Instant::now();

                    for (idx, uri) in synced {
                        let diags = if !fresh.contains(&uri) && supports_pull {
                            let pull_timeout = request_timeout.min(Duration::from_millis(800));
                            match server.client.pull_diagnostics(&uri, pull_timeout) {
                                Ok(d) => d,
                                Err(err) => {
                                    if is_dead_server_error(&err) {
                                        evict = true;
                                    }
                                    server.client.diagnostics_for(&uri)
                                }
                            }
                        } else {
                            server.client.diagnostics_for(&uri)
                        };
                        results[idx].diagnostics =
                            diags.into_iter().filter(|d| d.severity <= 2).collect();
                    }
                }
                if !server.client.is_alive() {
                    evict = true;
                }
            }

            if evict {
                self.servers.remove(&key);
            }
        }

        results
    }

    /// Evicts and shuts down all servers idle for at least `config.idle_timeout`.
    pub(crate) fn reap_idle(&mut self) -> usize {
        self.reap_idle_at(Instant::now())
    }

    fn reap_idle_at(&mut self, now: Instant) -> usize {
        let idle_timeout = self.config.idle_timeout;
        let expired: Vec<ServerKey> = self
            .servers
            .iter()
            .filter(|(_, server)| now.saturating_duration_since(server.last_used) >= idle_timeout)
            .map(|(key, _)| key.clone())
            .collect();

        let reaped = expired.len();
        for key in expired {
            if let Some(mut server) = self.servers.remove(&key) {
                let _ = server.client.shutdown(self.config.shutdown_timeout);
            }
        }
        reaped
    }

    /// Number of currently cached language server instances.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn active_server_count(&self) -> usize {
        self.servers.len()
    }

    /// Performs best-effort `shutdown` + `exit` on every active server and clears the pool.
    pub(crate) fn shutdown_all(&mut self) {
        let shutdown_timeout = self.config.shutdown_timeout;
        for (_, mut server) in self.servers.drain() {
            let _ = server.client.shutdown(shutdown_timeout);
        }
    }

    fn resolve_abs_path(&self, file_path: &Path) -> PathBuf {
        if file_path.is_absolute() {
            file_path.to_path_buf()
        } else {
            self.repo_root.join(file_path)
        }
    }

    fn prepare_document(&self, lang: Language, abs_path: &Path) -> Result<PreparedDoc> {
        let language_id = config::lsp_language_id(lang, abs_path)
            .ok_or_else(|| SetuError::Lsp(format!("unsupported LSP language: {lang:?}")))?;
        let bytes = std::fs::read(abs_path).map_err(|err| {
            SetuError::Lsp(format!("failed to read '{}': {err}", abs_path.display()))
        })?;
        let text = String::from_utf8(bytes).map_err(|_| {
            SetuError::Lsp(format!("file is not valid UTF-8: '{}'", abs_path.display()))
        })?;
        let content_hash = hash_content(text.as_bytes());
        let uri = coords::path_to_file_uri(abs_path)?;
        Ok(PreparedDoc {
            abs_path: abs_path.to_path_buf(),
            uri,
            language_id,
            text,
            content_hash,
        })
    }

    fn acquire_server_key(&mut self, lang: Language, abs_path: &Path) -> Result<ServerKey> {
        let spec = (self.discover)(lang)?;
        let project_root = roots::resolve_project_root(&self.repo_root, abs_path, lang);
        let key = (spec.kind, project_root);

        if let Some(entry) = self.servers.get(&key)
            && !entry.client.is_alive()
        {
            self.servers.remove(&key);
        }

        if !self.servers.contains_key(&key) {
            let mut client = (self.spawn)(&spec, &key.1)?;
            if let Err(err) = client.initialize(&key.1, self.config.init_timeout) {
                let _ = client.shutdown(self.config.shutdown_timeout);
                return Err(err);
            }
            self.servers.insert(
                key.clone(),
                PooledServer {
                    client,
                    last_used: Instant::now(),
                    opened_docs: HashMap::new(),
                },
            );
        }

        if let Some(entry) = self.servers.get_mut(&key) {
            entry.last_used = Instant::now();
        }
        Ok(key)
    }

    fn with_synced_server<T, F>(&mut self, lang: Language, file_path: &Path, op: F) -> Result<T>
    where
        F: FnOnce(&LspClient, &str, Duration) -> Result<T>,
    {
        let abs_path = self.resolve_abs_path(file_path);
        let doc = self.prepare_document(lang, &abs_path)?;
        let key = self.acquire_server_key(lang, &abs_path)?;
        let request_timeout = self.config.request_timeout;

        let result = {
            let Some(server) = self.servers.get_mut(&key) else {
                return Err(SetuError::Lsp(
                    "acquired LSP server missing from pool".to_string(),
                ));
            };
            sync_document(server, &doc).and_then(|()| {
                let out = op(&server.client, &doc.uri, request_timeout)?;
                server.last_used = Instant::now();
                Ok(out)
            })
        };

        if let Err(ref err) = result {
            let dead = self
                .servers
                .get(&key)
                .is_some_and(|server| !server.client.is_alive());
            if dead || is_dead_server_error(err) {
                self.servers.remove(&key);
            }
        }
        result
    }
}

impl Drop for LspPool {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

fn sync_document(server: &mut PooledServer, doc: &PreparedDoc) -> Result<()> {
    match server.opened_docs.get_mut(&doc.abs_path) {
        None => {
            server
                .client
                .did_open(&doc.uri, doc.language_id, 1, &doc.text)?;
            server.opened_docs.insert(
                doc.abs_path.clone(),
                SyncedDoc {
                    uri: doc.uri.clone(),
                    version: 1,
                    content_hash: doc.content_hash,
                },
            );
            Ok(())
        }
        Some(existing) if existing.content_hash == doc.content_hash => Ok(()),
        Some(existing) => {
            let next_version = existing.version.saturating_add(1);
            server
                .client
                .did_change(&doc.uri, next_version, &doc.text)?;
            existing.uri.clone_from(&doc.uri);
            existing.version = next_version;
            existing.content_hash = doc.content_hash;
            Ok(())
        }
    }
}

fn is_dead_server_error(err: &SetuError) -> bool {
    match err {
        SetuError::Lsp(msg) => {
            msg.contains("closed stdout unexpectedly") || msg.contains("stdin is closed")
        }
        SetuError::Io(io_err) => matches!(
            io_err.kind(),
            ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::fs;
    use std::io::{self, BufReader, Read, Write};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use super::{LspPool, LspPoolConfig};
    use crate::error::{Result, SetuError};
    use crate::lsp::client::{LspCapabilities, LspClient};
    use crate::lsp::config::{self, LspServerKind, LspServerSpec};
    use crate::lsp::coords::{LspPosition, LspRange};
    use crate::lsp::transport::{LspTransport, read_lsp_frame, write_lsp_frame};
    use crate::types::Language;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "setu_lsp_pool_test_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    #[derive(Default)]
    struct SharedPipe {
        buf: VecDeque<u8>,
        closed: bool,
    }

    #[derive(Clone, Default)]
    struct Pipe {
        inner: Arc<(Mutex<SharedPipe>, Condvar)>,
    }

    impl Pipe {
        fn close(&self) {
            let (lock, cv) = &*self.inner;
            let mut state = lock.lock().unwrap();
            state.closed = true;
            cv.notify_all();
        }
    }

    struct PipeReader(Pipe);
    struct PipeWriter(Pipe);

    impl Read for PipeReader {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            let (lock, cv) = &*self.0.inner;
            let mut state = lock.lock().unwrap();
            while state.buf.is_empty() && !state.closed {
                state = cv.wait(state).unwrap();
            }
            if state.buf.is_empty() {
                return Ok(0);
            }
            let count = dst.len().min(state.buf.len());
            for slot in &mut dst[..count] {
                *slot = state.buf.pop_front().unwrap();
            }
            Ok(count)
        }
    }

    impl Write for PipeWriter {
        fn write(&mut self, src: &[u8]) -> io::Result<usize> {
            let (lock, cv) = &*self.0.inner;
            let mut state = lock.lock().unwrap();
            if state.closed {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
            }
            state.buf.extend(src);
            cv.notify_all();
            Ok(src.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for PipeWriter {
        fn drop(&mut self) {
            self.0.close();
        }
    }

    fn send_json(writer: &mut PipeWriter, value: &Value) {
        let bytes = serde_json::to_vec(value).unwrap();
        let _ = write_lsp_frame(writer, &bytes);
    }

    fn recv_json(reader: &mut BufReader<PipeReader>) -> Option<Value> {
        match read_lsp_frame(reader) {
            Ok(Some(bytes)) => serde_json::from_slice(&bytes).ok(),
            _ => None,
        }
    }

    fn fake_spec(lang: Language) -> Result<LspServerSpec> {
        let (kind, default_language_id) = match lang {
            Language::Rust => (LspServerKind::RustAnalyzer, "rust"),
            Language::Python => (LspServerKind::Pyright, "python"),
            Language::TypeScript => (LspServerKind::Vtsls, "typescript"),
            Language::JavaScript => (LspServerKind::Vtsls, "javascript"),
            Language::Go => (LspServerKind::Gopls, "go"),
            _ => {
                return Err(SetuError::Lsp(format!(
                    "no LSP server configured for language {lang:?}"
                )));
            }
        };
        Ok(LspServerSpec {
            kind,
            binary: PathBuf::from("mock-lsp"),
            args: Vec::new(),
            default_language_id,
        })
    }

    #[derive(Default)]
    struct ServerLog {
        messages: Mutex<Vec<Value>>,
        shutdown_received: AtomicUsize,
        exit_received: AtomicUsize,
    }

    fn spawn_scripted_mock<F>(handler: F) -> (LspClient, thread::JoinHandle<()>)
    where
        F: FnOnce(&mut BufReader<PipeReader>, &mut PipeWriter) + Send + 'static,
    {
        let c2s = Pipe::default();
        let s2c = Pipe::default();
        let transport = LspTransport::from_io(PipeReader(s2c.clone()), PipeWriter(c2s.clone()));
        let handle = thread::spawn(move || {
            let mut reader = BufReader::new(PipeReader(c2s));
            let mut writer = PipeWriter(s2c);
            handler(&mut reader, &mut writer);
        });
        (LspClient::from_transport(transport), handle)
    }

    fn run_standard_mock(
        reader: &mut BufReader<PipeReader>,
        writer: &mut PipeWriter,
        log: &Arc<ServerLog>,
    ) {
        while let Some(msg) = recv_json(reader) {
            log.messages.lock().unwrap().push(msg.clone());
            let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
            let id = msg.get("id").cloned();

            match method {
                "initialize" => {
                    send_json(
                        writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "capabilities": {
                                    "referencesProvider": true,
                                    "definitionProvider": true,
                                    "callHierarchyProvider": true
                                }
                            }
                        }),
                    );
                }
                "textDocument/references" => {
                    let uri = msg["params"]["textDocument"]["uri"].clone();
                    send_json(
                        writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": [{
                                "uri": uri,
                                "range": {
                                    "start": { "line": 1, "character": 2 },
                                    "end": { "line": 1, "character": 5 }
                                }
                            }]
                        }),
                    );
                }
                "textDocument/definition" => {
                    let uri = msg["params"]["textDocument"]["uri"].clone();
                    send_json(
                        writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "uri": uri,
                                "range": {
                                    "start": { "line": 0, "character": 3 },
                                    "end": { "line": 0, "character": 8 }
                                }
                            }
                        }),
                    );
                }
                "textDocument/prepareCallHierarchy" => {
                    let uri = msg["params"]["textDocument"]["uri"].clone();
                    send_json(
                        writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": [{
                                "name": "target",
                                "kind": 12,
                                "uri": uri,
                                "range": {
                                    "start": { "line": 0, "character": 0 },
                                    "end": { "line": 2, "character": 1 }
                                },
                                "selectionRange": {
                                    "start": { "line": 0, "character": 3 },
                                    "end": { "line": 0, "character": 9 }
                                },
                                "data": { "opaque": 42 }
                            }]
                        }),
                    );
                }
                "callHierarchy/incomingCalls" => {
                    let item = msg["params"]["item"].clone();
                    assert_eq!(item["data"]["opaque"], 42);
                    send_json(
                        writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": [{
                                "from": {
                                    "name": "caller",
                                    "kind": 12,
                                    "uri": item["uri"],
                                    "range": item["range"],
                                    "selectionRange": item["selectionRange"]
                                },
                                "fromRanges": [{
                                    "start": { "line": 1, "character": 4 },
                                    "end": { "line": 1, "character": 10 }
                                }]
                            }]
                        }),
                    );
                }
                "callHierarchy/outgoingCalls" => {
                    let item = msg["params"]["item"].clone();
                    assert_eq!(item["data"]["opaque"], 42);
                    send_json(
                        writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": [{
                                "to": {
                                    "name": "callee",
                                    "kind": 12,
                                    "uri": item["uri"],
                                    "range": item["range"],
                                    "selectionRange": item["selectionRange"]
                                },
                                "fromRanges": [{
                                    "start": { "line": 1, "character": 2 },
                                    "end": { "line": 1, "character": 8 }
                                }]
                            }]
                        }),
                    );
                }
                "shutdown" => {
                    log.shutdown_received.fetch_add(1, Ordering::Relaxed);
                    send_json(
                        writer,
                        &json!({ "jsonrpc": "2.0", "id": id, "result": null }),
                    );
                }
                "exit" => {
                    log.exit_received.fetch_add(1, Ordering::Relaxed);
                    break;
                }
                _ => {}
            }
        }
    }

    struct TestHarness {
        pool: LspPool,
        spawns: Arc<AtomicUsize>,
        logs: Arc<Mutex<Vec<Arc<ServerLog>>>>,
        handles: Arc<Mutex<Vec<thread::JoinHandle<()>>>>,
    }

    fn make_standard_pool(repo_root: PathBuf, config: LspPoolConfig) -> TestHarness {
        let spawns = Arc::new(AtomicUsize::new(0));
        let logs = Arc::new(Mutex::new(Vec::new()));
        let handles = Arc::new(Mutex::new(Vec::new()));

        let spawns_c = Arc::clone(&spawns);
        let logs_c = Arc::clone(&logs);
        let handles_c = Arc::clone(&handles);

        let pool = LspPool::with_hooks(
            repo_root,
            config,
            Box::new(fake_spec),
            Box::new(move |_spec, _root| {
                spawns_c.fetch_add(1, Ordering::Relaxed);
                let log = Arc::new(ServerLog::default());
                let log_thread = Arc::clone(&log);
                let (client, handle) =
                    spawn_scripted_mock(move |r, w| run_standard_mock(r, w, &log_thread));
                logs_c.lock().unwrap().push(log);
                handles_c.lock().unwrap().push(handle);
                Ok(client)
            }),
        );

        TestHarness {
            pool,
            spawns,
            logs,
            handles,
        }
    }

    fn pos(line: u32, character: u32) -> LspPosition {
        LspPosition { line, character }
    }

    fn test_config() -> LspPoolConfig {
        LspPoolConfig {
            idle_timeout: Duration::from_secs(60),
            init_timeout: Duration::from_secs(2),
            request_timeout: Duration::from_secs(2),
            shutdown_timeout: Duration::from_secs(2),
        }
    }

    #[test]
    fn lazy_spawn_and_workspace_and_js_ts_sharing() {
        let root = temp_dir("reuse");
        write_file(
            &root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"a\", \"b\"]\n",
        );
        let a_rs = root.join("a/src/lib.rs");
        let b_rs = root.join("b/src/lib.rs");
        write_file(&a_rs, "pub fn a() {}\n");
        write_file(&b_rs, "pub fn b() {}\n");

        let TestHarness {
            mut pool,
            spawns,
            logs: _logs,
            handles,
        } = make_standard_pool(root.clone(), test_config());
        assert_eq!(pool.active_server_count(), 0);

        pool.capabilities(Language::Rust, &a_rs).unwrap();
        pool.capabilities(Language::Rust, &b_rs).unwrap();
        assert_eq!(spawns.load(Ordering::Relaxed), 1);
        assert_eq!(pool.active_server_count(), 1);

        // .ts and .js in same project root share one Vtsls instance
        let web = root.join("web");
        write_file(&web.join("tsconfig.json"), "{}");
        let app_ts = web.join("app.ts");
        let util_js = web.join("util.js");
        write_file(&app_ts, "export const a = 1;\n");
        write_file(&util_js, "export const b = 2;\n");

        pool.capabilities(Language::TypeScript, &app_ts).unwrap();
        pool.capabilities(Language::JavaScript, &util_js).unwrap();
        assert_eq!(spawns.load(Ordering::Relaxed), 2);
        assert_eq!(pool.active_server_count(), 2);

        pool.shutdown_all();
        assert_eq!(pool.active_server_count(), 0);
        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn multi_root_isolation_for_separate_python_projects() {
        let root = temp_dir("multi_py");
        let svc_a = root.join("services/a");
        let svc_b = root.join("services/b");
        write_file(&svc_a.join("pyproject.toml"), "[project]\nname = \"a\"\n");
        write_file(&svc_b.join("pyproject.toml"), "[project]\nname = \"b\"\n");
        let file_a = svc_a.join("main.py");
        let file_b = svc_b.join("main.py");
        write_file(&file_a, "def a(): pass\n");
        write_file(&file_b, "def b(): pass\n");

        let TestHarness {
            mut pool,
            spawns,
            logs: _logs,
            handles,
        } = make_standard_pool(root.clone(), test_config());
        pool.capabilities(Language::Python, &file_a).unwrap();
        pool.capabilities(Language::Python, &file_b).unwrap();

        assert_eq!(spawns.load(Ordering::Relaxed), 2);
        assert_eq!(pool.active_server_count(), 2);

        pool.shutdown_all();
        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pre_query_disk_sync_lifecycle() {
        let root = temp_dir("sync");
        let file = root.join("src/lib.rs");
        write_file(&root.join("Cargo.toml"), "[package]\nname = \"s\"\n");
        write_file(&file, "fn v1() {}\n");

        let TestHarness {
            mut pool,
            spawns: _spawns,
            logs,
            handles,
        } = make_standard_pool(root.clone(), test_config());

        // Query 1: opens at version 1
        pool.references(Language::Rust, Path::new("src/lib.rs"), pos(0, 3), true)
            .unwrap();
        // Query 2 on unchanged file: no redundant didOpen/didChange
        pool.references(Language::Rust, &file, pos(0, 3), false)
            .unwrap();
        // Modify on disk -> Query 3 sends didChange version 2
        write_file(&file, "fn v2() {}\n");
        pool.definition(Language::Rust, &file, pos(0, 3)).unwrap();
        // Notify deleted -> sends didClose
        pool.notify_file_deleted(&file);

        pool.shutdown_all();
        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }

        let log = logs.lock().unwrap()[0].clone();
        let msgs = log.messages.lock().unwrap();
        let opens: Vec<&Value> = msgs
            .iter()
            .filter(|m| m.get("method").and_then(Value::as_str) == Some("textDocument/didOpen"))
            .collect();
        let changes: Vec<&Value> = msgs
            .iter()
            .filter(|m| m.get("method").and_then(Value::as_str) == Some("textDocument/didChange"))
            .collect();
        let closes: Vec<&Value> = msgs
            .iter()
            .filter(|m| m.get("method").and_then(Value::as_str) == Some("textDocument/didClose"))
            .collect();

        assert_eq!(opens.len(), 1);
        assert_eq!(opens[0]["params"]["textDocument"]["version"], 1);
        assert_eq!(opens[0]["params"]["textDocument"]["text"], "fn v1() {}\n");

        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0]["params"]["textDocument"]["version"], 2);
        assert_eq!(
            changes[0]["params"]["contentChanges"][0]["text"],
            "fn v2() {}\n"
        );

        assert_eq!(closes.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn semantic_query_passthrough_including_call_hierarchy() {
        let root = temp_dir("queries");
        let file = root.join("src/main.rs");
        write_file(&root.join("Cargo.toml"), "[package]\nname = \"q\"\n");
        write_file(&file, "fn target() {\n  callee();\n}\n");

        let TestHarness {
            mut pool,
            spawns: _spawns,
            logs: _logs,
            handles,
        } = make_standard_pool(root.clone(), test_config());

        let caps = pool.capabilities(Language::Rust, &file).unwrap();
        assert_eq!(
            caps,
            LspCapabilities {
                references: true,
                definition: true,
                call_hierarchy: true,
                diagnostic: false,
            }
        );

        let refs = pool
            .references(Language::Rust, &file, pos(0, 3), true)
            .unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(
            refs[0].range,
            LspRange {
                start: pos(1, 2),
                end: pos(1, 5),
            }
        );

        let defs = pool.definition(Language::Rust, &file, pos(0, 3)).unwrap();
        assert_eq!(defs.len(), 1);

        let items = pool
            .prepare_call_hierarchy(Language::Rust, &file, pos(0, 3))
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "target");

        let incoming = pool
            .incoming_calls(Language::Rust, &file, &items[0])
            .unwrap();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].from.name, "caller");

        let outgoing = pool
            .outgoing_calls(Language::Rust, &file, &items[0])
            .unwrap();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].to.name, "callee");

        pool.shutdown_all();
        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reap_idle_evicts_only_expired_servers() {
        let root = temp_dir("reap");
        let rs_file = root.join("src/lib.rs");
        let py_file = root.join("app.py");
        write_file(&root.join("Cargo.toml"), "[package]\nname = \"r\"\n");
        write_file(&root.join("pyproject.toml"), "[project]\nname = \"r\"\n");
        write_file(&rs_file, "fn main() {}\n");
        write_file(&py_file, "def main(): pass\n");

        let TestHarness {
            mut pool,
            spawns: _spawns,
            logs,
            handles,
        } = make_standard_pool(
            root.clone(),
            LspPoolConfig {
                idle_timeout: Duration::from_secs(10),
                init_timeout: Duration::from_secs(2),
                request_timeout: Duration::from_secs(2),
                shutdown_timeout: Duration::from_secs(2),
            },
        );

        pool.capabilities(Language::Rust, &rs_file).unwrap();
        pool.capabilities(Language::Python, &py_file).unwrap();
        assert_eq!(pool.active_server_count(), 2);

        let now = Instant::now();
        let rs_key = (LspServerKind::RustAnalyzer, root.clone());
        let py_key = (LspServerKind::Pyright, root.clone());
        pool.servers.get_mut(&rs_key).unwrap().last_used = now - Duration::from_secs(15);
        pool.servers.get_mut(&py_key).unwrap().last_used = now - Duration::from_secs(2);

        let reaped = pool.reap_idle_at(now);
        assert_eq!(reaped, 1);
        assert_eq!(pool.reap_idle(), 0);
        assert_eq!(pool.active_server_count(), 1);
        assert!(!pool.servers.contains_key(&rs_key));
        assert!(pool.servers.contains_key(&py_key));

        pool.shutdown_all();
        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }

        let captured = logs.lock().unwrap();
        assert_eq!(captured[0].shutdown_received.load(Ordering::Relaxed), 1);
        assert_eq!(captured[0].exit_received.load(Ordering::Relaxed), 1);
        assert_eq!(captured[1].shutdown_received.load(Ordering::Relaxed), 1);
        assert_eq!(captured[1].exit_received.load(Ordering::Relaxed), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn init_failure_does_not_cache_broken_server() {
        let root = temp_dir("init_fail");
        let file = root.join("src/lib.rs");
        write_file(&root.join("Cargo.toml"), "[package]\nname = \"f\"\n");
        write_file(&file, "fn main() {}\n");

        let handles = Arc::new(Mutex::new(Vec::new()));
        let handles_c = Arc::clone(&handles);
        let mut pool = LspPool::with_hooks(
            root.clone(),
            test_config(),
            Box::new(fake_spec),
            Box::new(move |_spec, _root| {
                let (client, handle) = spawn_scripted_mock(|r, w| {
                    let init = recv_json(r).unwrap();
                    send_json(
                        w,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": init["id"],
                            "error": { "code": -32603, "message": "init boom" }
                        }),
                    );
                    while let Some(msg) = recv_json(r) {
                        if msg.get("method").and_then(Value::as_str) == Some("shutdown") {
                            send_json(
                                w,
                                &json!({ "jsonrpc": "2.0", "id": msg["id"], "result": null }),
                            );
                        } else if msg.get("method").and_then(Value::as_str) == Some("exit") {
                            break;
                        }
                    }
                });
                handles_c.lock().unwrap().push(handle);
                Ok(client)
            }),
        );

        let err = pool.capabilities(Language::Rust, &file).unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));
        assert!(err.to_string().contains("init boom"));
        assert_eq!(pool.active_server_count(), 0);

        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dead_server_eviction_on_unexpected_eof_and_respawn() {
        let root = temp_dir("eof");
        let file = root.join("src/lib.rs");
        write_file(&root.join("Cargo.toml"), "[package]\nname = \"e\"\n");
        write_file(&file, "fn main() {}\n");

        let attempt = Arc::new(AtomicUsize::new(0));
        let attempt_c = Arc::clone(&attempt);
        let handles = Arc::new(Mutex::new(Vec::new()));
        let handles_c = Arc::clone(&handles);

        let mut pool = LspPool::with_hooks(
            root.clone(),
            test_config(),
            Box::new(fake_spec),
            Box::new(move |_spec, _root| {
                let id = attempt_c.fetch_add(1, Ordering::Relaxed);
                let (client, handle) = if id == 0 {
                    // First server initializes, then drops stdout on the first references query
                    spawn_scripted_mock(|r, w| {
                        while let Some(msg) = recv_json(r) {
                            match msg.get("method").and_then(Value::as_str) {
                                Some("initialize") => {
                                    send_json(
                                        w,
                                        &json!({
                                            "jsonrpc": "2.0",
                                            "id": msg["id"],
                                            "result": { "capabilities": { "referencesProvider": true } }
                                        }),
                                    );
                                }
                                Some("textDocument/references") => break,
                                _ => {}
                            }
                        }
                    })
                } else {
                    let log = Arc::new(ServerLog::default());
                    spawn_scripted_mock(move |r, w| run_standard_mock(r, w, &log))
                };
                handles_c.lock().unwrap().push(handle);
                Ok(client)
            }),
        );

        let err = pool
            .references(Language::Rust, &file, pos(0, 3), true)
            .unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));
        assert_eq!(pool.active_server_count(), 0);

        let refs = pool
            .references(Language::Rust, &file, pos(0, 3), true)
            .unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(attempt.load(Ordering::Relaxed), 2);
        assert_eq!(pool.active_server_count(), 1);

        pool.shutdown_all();
        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn negative_unsupported_language_and_missing_file() {
        let root = temp_dir("neg");
        let md = root.join("README.md");
        write_file(&md, "# hi\n");

        let TestHarness {
            mut pool,
            spawns,
            logs: _logs,
            handles,
        } = make_standard_pool(root.clone(), test_config());

        let err = pool.capabilities(Language::Markdown, &md).unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));
        assert_eq!(spawns.load(Ordering::Relaxed), 0);

        let missing = root.join("missing.rs");
        let err = pool.capabilities(Language::Rust, &missing).unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));
        assert_eq!(spawns.load(Ordering::Relaxed), 0);

        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn drop_sends_shutdown_and_exit_to_active_servers() {
        let root = temp_dir("drop");
        let file = root.join("src/lib.rs");
        write_file(&root.join("Cargo.toml"), "[package]\nname = \"d\"\n");
        write_file(&file, "fn main() {}\n");

        let TestHarness {
            mut pool,
            spawns: _spawns,
            logs,
            handles,
        } = make_standard_pool(root.clone(), test_config());
        pool.capabilities(Language::Rust, &file).unwrap();
        assert_eq!(pool.active_server_count(), 1);

        drop(pool);
        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }

        let log = logs.lock().unwrap()[0].clone();
        assert_eq!(log.shutdown_received.load(Ordering::Relaxed), 1);
        assert_eq!(log.exit_received.load(Ordering::Relaxed), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_and_diagnostics_captures_errors_and_skips_unsupported_languages() {
        let root = temp_dir("diag_pool");
        write_file(&root.join("Cargo.toml"), "[package]\nname = \"d\"\n");
        let rs_file = root.join("src/lib.rs");
        let c_file = root.join("src/main.c");
        write_file(&rs_file, "fn broken() { let x: u32 = \"nope\"; }\n");
        write_file(&c_file, "int main() { return 0; }\n");

        let spawns = Arc::new(AtomicUsize::new(0));
        let spawns_c = Arc::clone(&spawns);
        let handles = Arc::new(Mutex::new(Vec::new()));
        let handles_c = Arc::clone(&handles);

        let mut pool = LspPool::with_hooks(
            root.clone(),
            test_config(),
            Box::new(fake_spec),
            Box::new(move |_spec, _root| {
                spawns_c.fetch_add(1, Ordering::Relaxed);
                let (client, handle) = spawn_scripted_mock(|r, w| {
                    while let Some(msg) = recv_json(r) {
                        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
                        let id = msg.get("id").cloned();
                        match method {
                            "initialize" => {
                                send_json(
                                    w,
                                    &json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": { "capabilities": {} }
                                    }),
                                );
                            }
                            "textDocument/didOpen" => {
                                let uri = msg["params"]["textDocument"]["uri"].clone();
                                send_json(
                                    w,
                                    &json!({
                                        "jsonrpc": "2.0",
                                        "method": "textDocument/publishDiagnostics",
                                        "params": {
                                            "uri": uri,
                                            "diagnostics": [{
                                                "range": {
                                                    "start": { "line": 0, "character": 27 },
                                                    "end": { "line": 0, "character": 33 }
                                                },
                                                "severity": 1,
                                                "message": "mismatched types"
                                            }]
                                        }
                                    }),
                                );
                            }
                            "shutdown" => {
                                send_json(
                                    w,
                                    &json!({ "jsonrpc": "2.0", "id": id, "result": null }),
                                );
                            }
                            "exit" => break,
                            _ => {}
                        }
                    }
                });
                handles_c.lock().unwrap().push(handle);
                Ok(client)
            }),
        );

        let files = vec![
            (Language::Rust, rs_file.clone()),
            (Language::C, c_file.clone()),
        ];
        let out = pool.sync_and_diagnostics(&files, Duration::from_secs(2));
        assert_eq!(out.len(), 2);
        assert_eq!(spawns.load(Ordering::Relaxed), 1);

        assert!(out[0].skipped_reason.is_none());
        assert_eq!(out[0].diagnostics.len(), 1);
        assert_eq!(out[0].diagnostics[0].severity, 1);
        assert_eq!(out[0].diagnostics[0].message, "mismatched types");

        assert!(out[1].diagnostics.is_empty());
        assert!(
            out[1]
                .skipped_reason
                .as_deref()
                .is_some_and(|s| s.contains("no LSP"))
        );

        pool.shutdown_all();
        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore]
    fn live_rust_analyzer_smoke() {
        if config::discover_server(Language::Rust).is_err() {
            eprintln!("skipping live_rust_analyzer_smoke: rust-analyzer not installed");
            return;
        }
        let mut pool = LspPool::new(PathBuf::from("."), LspPoolConfig::default());
        let caps = pool
            .capabilities(Language::Rust, Path::new("src/error.rs"))
            .unwrap();
        assert!(caps.references || caps.definition);
        pool.shutdown_all();
    }
}

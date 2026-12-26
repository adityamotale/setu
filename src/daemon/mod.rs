//! Daemon, local IPC, per-repo path resolution, and `< 50 ms` MCP `stdio` shim.

mod ipc;
mod paths;
mod server;
mod shim;

pub(crate) use paths::resolve_repo_paths;
pub(crate) use server::{DEFAULT_SYNC_COOLDOWN, DaemonConfig, run_daemon};
pub(crate) use shim::run_stdio_shim;

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::path::PathBuf;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use serde_json::Value;

    use super::ipc::LocalStream;
    use super::paths::{RepoPaths, resolve_repo_paths};
    use super::server::{DEFAULT_SYNC_COOLDOWN, DaemonConfig, run_daemon};

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn unique_temp(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("setu_daemon_{label}_{nanos}"))
    }

    fn create_sample_repo(label: &str) -> (TempDirGuard, TempDirGuard, RepoPaths) {
        let repo = TempDirGuard(unique_temp(&format!("{label}_repo")));
        let cache = TempDirGuard(unique_temp(&format!("{label}_cache")));
        fs::create_dir_all(repo.0.join("src")).unwrap();
        fs::write(
            repo.0.join("src/engine.rs"),
            "pub struct ObsoleteZzzWidget {}\npub fn process_invoice() -> u32 { 42 }\n",
        )
        .unwrap();
        fs::write(
            repo.0.join("src/view.tsx"),
            "export function InvoiceCard() { return <div>Total Balance</div>; }\n",
        )
        .unwrap();
        fs::write(
            repo.0.join("README.md"),
            "# Sample Billing\nHandles invoice rendering.\n",
        )
        .unwrap();

        let paths = resolve_repo_paths(&repo.0, Some(&cache.0)).unwrap();
        (repo, cache, paths)
    }

    fn wait_connect(endpoint: &std::path::Path) -> LocalStream {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Ok(stream) = LocalStream::connect(endpoint) {
                return stream;
            }
            assert!(
                Instant::now() < deadline,
                "timed out connecting to {}",
                endpoint.display()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn send_and_recv(
        writer: &mut LocalStream,
        reader: &mut BufReader<LocalStream>,
        payload: &str,
    ) -> Value {
        writer.write_all(payload.as_bytes()).unwrap();
        writer.write_all(b"\n").unwrap();
        writer.flush().unwrap();

        let mut line = String::new();
        let read = reader.read_line(&mut line).unwrap();
        assert!(read > 0, "unexpected EOF waiting for response");
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn stale_socket_recovery_and_idle_shutdown() {
        let (_repo, _cache, paths) = create_sample_repo("stale_idle");

        // Pre-create a stale endpoint file before starting the daemon.
        fs::write(&paths.endpoint_path, "stale").unwrap();
        assert!(paths.endpoint_path.exists());

        let cfg = DaemonConfig {
            paths: paths.clone(),
            idle_timeout: Duration::from_millis(150),
            sync_cooldown: DEFAULT_SYNC_COOLDOWN,
        };
        let handle = thread::spawn(move || run_daemon(cfg));

        {
            let mut stream = wait_connect(&paths.endpoint_path);
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let ping = send_and_recv(
                &mut stream,
                &mut reader,
                r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            );
            assert_eq!(ping["result"], serde_json::json!({}));
        }

        let start = Instant::now();
        while !handle.is_finished() && start.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(15));
        }
        assert!(handle.is_finished(), "daemon did not exit on idle timeout");
        handle.join().unwrap().unwrap();
        assert!(
            !paths.endpoint_path.exists(),
            "endpoint file should be cleaned up on exit"
        );
    }

    #[test]
    fn fast_handshake_mcp_roundtrip_and_live_sync() {
        let (repo, _cache, paths) = create_sample_repo("roundtrip");
        let cfg = DaemonConfig {
            paths: paths.clone(),
            idle_timeout: Duration::from_millis(200),
            sync_cooldown: Duration::ZERO,
        };
        let handle = thread::spawn(move || run_daemon(cfg));

        {
            let mut stream = wait_connect(&paths.endpoint_path);
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            let t0 = Instant::now();
            let init = send_and_recv(
                &mut stream,
                &mut reader,
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
            );
            // Send notification (must produce zero response bytes).
            stream
                .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
                .unwrap();
            stream.flush().unwrap();

            let list = send_and_recv(
                &mut stream,
                &mut reader,
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
            );
            let handshake_ms = t0.elapsed().as_millis();
            assert_eq!(init["id"], 1);
            assert_eq!(init["result"]["serverInfo"]["name"], "setu");
            assert_eq!(list["id"], 2);
            assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 3);
            assert!(
                handshake_ms < 500,
                "control handshake took too long: {handshake_ms}ms"
            );

            let map = send_and_recv(
                &mut stream,
                &mut reader,
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_repo_map","arguments":{"max_tokens":1000}}}"#,
            );
            assert_eq!(map["result"]["isError"], false);
            assert!(
                map["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("src/engine.rs")
            );

            let sym = send_and_recv(
                &mut stream,
                &mut reader,
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"search","arguments":{"query":"ObsoleteZzzWidget","mode":"symbol"}}}"#,
            );
            assert_eq!(sym["result"]["isError"], false);
            assert!(
                sym["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("ObsoleteZzzWidget")
            );

            let anc = send_and_recv(
                &mut stream,
                &mut reader,
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"search","arguments":{"query":"Total Balance","scope":"ui_text"}}}"#,
            );
            assert_eq!(anc["result"]["isError"], false);
            assert!(
                anc["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("InvoiceCard")
            );

            // Live incremental sync: rename symbol on disk while daemon is running.
            fs::write(
                repo.0.join("src/engine.rs"),
                "pub struct UpdatedLedgerCore {}\npub fn reconcile_ledger_totals() -> u32 { 7 }\n",
            )
            .unwrap();

            let added = send_and_recv(
                &mut stream,
                &mut reader,
                r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"search","arguments":{"query":"UpdatedLedgerCore","mode":"symbol"}}}"#,
            );
            assert!(
                added["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("UpdatedLedgerCore")
            );

            let removed = send_and_recv(
                &mut stream,
                &mut reader,
                r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"search","arguments":{"query":"ObsoleteZzzWidget","mode":"symbol"}}}"#,
            );
            assert_eq!(
                removed["result"]["content"][0]["text"].as_str().unwrap(),
                "no symbols matched"
            );
        }

        handle.join().unwrap().unwrap();
    }
}

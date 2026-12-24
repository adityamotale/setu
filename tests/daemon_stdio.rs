//! End-to-end integration test for the compiled `setu serve` MCP `stdio` shim.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn unique_temp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!("setu_e2e_{label}_{nanos}"))
}

#[test]
fn binary_stdio_shim_end_to_end() {
    let repo = TempDirGuard(unique_temp("repo"));
    let cache = TempDirGuard(unique_temp("cache"));
    fs::create_dir_all(repo.0.join("src")).unwrap();
    fs::write(
        repo.0.join("src/engine.rs"),
        "pub struct BillingEngine {}\npub fn process_invoice() -> u32 { 42 }\n",
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_setu");
    let mut child = Command::new(bin)
        .arg("serve")
        .arg("--root")
        .arg(&repo.0)
        .arg("--cache-dir")
        .arg(&cache.0)
        .arg("--idle-secs")
        .arg("1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let payload = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search_symbols","arguments":{"query":"BillingEngine"}}}"#,
        "\n"
    );

    let start = Instant::now();
    {
        let stdin = child.stdin.as_mut().unwrap();
        stdin.write_all(payload.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }
    drop(child.stdin.take());

    let output = child.wait_with_output().unwrap();
    let elapsed_ms = start.elapsed().as_millis();
    assert!(
        output.status.success(),
        "shim exited with {:?}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "expected 3 JSON-RPC lines, got:\n{stdout}");

    let init: Value = serde_json::from_str(lines[0]).unwrap();
    let list: Value = serde_json::from_str(lines[1]).unwrap();
    let call: Value = serde_json::from_str(lines[2]).unwrap();

    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], 1);
    assert_eq!(list["jsonrpc"], "2.0");
    assert_eq!(list["id"], 2);
    assert_eq!(call["jsonrpc"], "2.0");
    assert_eq!(call["id"], 3);
    assert!(
        call["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("BillingEngine")
    );
    eprintln!("binary_stdio_shim_end_to_end elapsed_ms={elapsed_ms}");
}

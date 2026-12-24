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
    fs::create_dir_all(repo.0.join("tests")).unwrap();
    fs::write(
        repo.0.join("src/engine.rs"),
        "pub struct BillingEngine {}\n\
         pub fn process_invoice() -> Result<u32, &'static str> {\n\
             Err(\"invoice_failed_prod\")\n\
         }\n",
    )
    .unwrap();
    fs::write(
        repo.0.join("tests/engine_test.rs"),
        "fn check_invoice() -> Result<(), &'static str> {\n\
             Err(\"invoice_failed_test\")\n\
         }\n",
    )
    .unwrap();
    fs::write(repo.0.join("README.md"), "# Billing Guide\nSome docs.\n").unwrap();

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
        "\n",
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"inspect_symbol","arguments":{}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"inspect_symbol","arguments":{"name":"Billing Guide","file_path":"README.md"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"search_anchored","arguments":{"query":"invoice_failed","include_tests":false}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"search_symbols","arguments":{"query":"process_invoice"}}}"#,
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
    assert_eq!(lines.len(), 7, "expected 7 JSON-RPC lines, got:\n{stdout}");

    let init: Value = serde_json::from_str(lines[0]).unwrap();
    let list: Value = serde_json::from_str(lines[1]).unwrap();
    let call: Value = serde_json::from_str(lines[2]).unwrap();
    let inspect_missing: Value = serde_json::from_str(lines[3]).unwrap();
    let inspect_unsupported: Value = serde_json::from_str(lines[4]).unwrap();
    let anchor_prod: Value = serde_json::from_str(lines[5]).unwrap();
    let search_after: Value = serde_json::from_str(lines[6]).unwrap();

    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], 1);

    assert_eq!(list["jsonrpc"], "2.0");
    assert_eq!(list["id"], 2);
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 4);
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "get_repo_map",
            "search_symbols",
            "search_anchored",
            "inspect_symbol"
        ]
    );

    assert_eq!(call["jsonrpc"], "2.0");
    assert_eq!(call["id"], 3);
    assert!(
        call["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("BillingEngine")
    );

    assert_eq!(inspect_missing["id"], 4);
    assert_eq!(inspect_missing["result"]["isError"], true);

    assert_eq!(inspect_unsupported["id"], 5);
    assert_eq!(inspect_unsupported["result"]["isError"], true);

    assert_eq!(anchor_prod["id"], 6);
    assert_eq!(anchor_prod["result"]["isError"], false);
    let anchor_text = anchor_prod["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(anchor_text.contains("invoice_failed_prod"));
    assert!(!anchor_text.contains("invoice_failed_test"));

    assert_eq!(search_after["id"], 7);
    assert_eq!(search_after["result"]["isError"], false);
    assert!(
        search_after["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("process_invoice")
    );
    eprintln!("binary_stdio_shim_end_to_end elapsed_ms={elapsed_ms}");
}

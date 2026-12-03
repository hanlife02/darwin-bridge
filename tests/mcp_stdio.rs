use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

#[test]
fn mcp_stdio_roundtrip_and_host_injection_guard() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let ssh_cfg = tmp.path().join("ssh_config");
    fs::write(
        &ssh_cfg,
        r#"
Host mini
    HostName 192.168.1.50
    User hanlife02
    Port 22
"#,
    )
    .expect("write ssh config fixture");

    let bin = env!("CARGO_BIN_EXE_darwin-bridge");
    let mut child = Command::new(bin)
        .arg("serve")
        .env("DARWIN_BRIDGE_SSH_CONFIG", &ssh_cfg)
        .env("DARWIN_BRIDGE_SOCKET_DIR", tmp.path().join("sock"))
        .env("DARWIN_BRIDGE_STATE_DIR", tmp.path().join("state"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn darwin-bridge serve");

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");

    let requests = [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26", "capabilities": {} }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "ping"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/list"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "darwin_list_hosts", "arguments": {} }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "darwin_exec",
                "arguments": { "host": "-oProxyCommand=id", "command": "uname" }
            }
        }),
    ];

    for req in &requests {
        writeln!(stdin, "{req}").expect("write request");
    }
    stdin.flush().expect("flush");
    drop(stdin);

    let mut responses: Vec<Value> = BufReader::new(stdout)
        .lines()
        .map(|l| serde_json::from_str(&l.expect("read line")).expect("valid json"))
        .collect();

    let status = child.wait().expect("wait child");
    assert!(status.success(), "server must exit 0 on EOF");

    responses.sort_by_key(|v| v["id"].as_i64().unwrap_or(0));
    assert_eq!(responses.len(), 5);

    assert_eq!(responses[0]["id"], 1);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(
        responses[0]["result"]["serverInfo"]["name"],
        "darwin-bridge"
    );

    assert_eq!(responses[1]["id"], 2);
    assert_eq!(responses[1]["result"], json!({}));

    assert_eq!(responses[2]["id"], 3);
    assert_eq!(
        responses[2]["result"]["tools"].as_array().unwrap().len(),
        14
    );

    assert_eq!(responses[3]["id"], 4);
    let list_text = responses[3]["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    let list_payload: Value = serde_json::from_str(list_text).expect("json text");
    assert_eq!(list_payload["hosts"][0]["alias"], "mini");
    assert_eq!(list_payload["hosts"][0]["hostname"], "192.168.1.50");

    assert_eq!(responses[4]["id"], 5);
    assert_eq!(responses[4]["result"]["isError"], true);
    let err_msg = responses[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(err_msg.contains("invalid host alias"));
}

use std::io::{self, BufRead, BufReader, Write};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{json, Value};

use crate::config::RuntimeConfig;
use crate::error::Result;
use crate::mcp::protocol::{
    initialize_result, negotiate_protocol_version, JsonRpcRequest, JsonRpcResponse,
};
use crate::mcp::tools::{call_tool, tool_definitions};

/// Runs the newline-delimited JSON-RPC MCP server on stdin/stdout.
pub fn serve_stdio(config: RuntimeConfig) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    serve_streams(BufReader::new(stdin.lock()), stdout, config)
}

/// Generic stream implementation so protocol framing can be tested purely in-memory.
pub fn serve_streams<R: BufRead, W: Write + Send + 'static>(
    mut reader: R,
    writer: W,
    config: RuntimeConfig,
) -> Result<()> {
    let writer = Arc::new(Mutex::new(writer));
    let mut workers = Vec::new();
    let debug_log = std::env::var("DARWIN_BRIDGE_LOG")
        .map(|v| v.eq_ignore_ascii_case("debug"))
        .unwrap_or(false);

    let mut line = String::new();
    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
            Ok(req) => req,
            Err(err) => {
                if debug_log {
                    eprintln!("[darwin-bridge] parse error: {err}");
                }
                write_response(
                    &writer,
                    &JsonRpcResponse::err(Value::Null, -32700, format!("Parse error: {err}")),
                )?;
                continue;
            }
        };

        let Some(id) = req.id.clone() else {
            // Notifications (such as `notifications/initialized`) MUST NOT receive a response.
            continue;
        };

        match req.method.as_str() {
            "initialize" => {
                let requested = req.params.get("protocolVersion").and_then(Value::as_str);
                let version = negotiate_protocol_version(requested);
                write_response(
                    &writer,
                    &JsonRpcResponse::ok(id, initialize_result(version)),
                )?;
            }
            "ping" => {
                write_response(&writer, &JsonRpcResponse::ok(id, json!({})))?;
            }
            "tools/list" => {
                let tools = tool_definitions();
                write_response(&writer, &JsonRpcResponse::ok(id, json!({ "tools": tools })))?;
            }
            "resources/list" => {
                write_response(
                    &writer,
                    &JsonRpcResponse::ok(id, json!({ "resources": [] })),
                )?;
            }
            "resources/templates/list" => {
                write_response(
                    &writer,
                    &JsonRpcResponse::ok(id, json!({ "resourceTemplates": [] })),
                )?;
            }
            "prompts/list" => {
                write_response(&writer, &JsonRpcResponse::ok(id, json!({ "prompts": [] })))?;
            }
            "tools/call" => {
                let Some(tool_name) = req
                    .params
                    .get("name")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                else {
                    write_response(
                        &writer,
                        &JsonRpcResponse::err(id, -32602, "Missing required string param 'name'"),
                    )?;
                    continue;
                };
                let args = req
                    .params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let writer_cloned = Arc::clone(&writer);
                let config_cloned = config.clone();

                let handle = thread::spawn(move || {
                    let result = call_tool(&tool_name, args, &config_cloned);
                    let resp = match serde_json::to_value(result) {
                        Ok(val) => JsonRpcResponse::ok(id, val),
                        Err(err) => JsonRpcResponse::err(id, -32603, err.to_string()),
                    };
                    let _ = write_response(&writer_cloned, &resp);
                });
                workers.push(handle);
            }
            other => {
                write_response(
                    &writer,
                    &JsonRpcResponse::err(id, -32601, format!("Method not found: {other}")),
                )?;
            }
        }
    }

    for handle in workers {
        let _ = handle.join();
    }
    Ok(())
}

fn write_response<W: Write>(writer: &Arc<Mutex<W>>, resp: &JsonRpcResponse) -> Result<()> {
    let encoded = serde_json::to_string(resp)?;
    let mut guard = writer
        .lock()
        .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "stdout mutex poisoned"))?;
    guard.write_all(encoded.as_bytes())?;
    guard.write_all(b"\n")?;
    guard.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[derive(Clone, Default)]
    struct SharedSink(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn handles_initialize_notification_ping_and_tools_list() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cfg = RuntimeConfig {
            home_dir: tmp.path().to_path_buf(),
            ssh_config_path: tmp.path().join("ssh_config"),
            socket_dir: tmp.path().join("sock"),
            state_dir: tmp.path().join("state"),
        };

        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
            "\n"
        );

        let sink = SharedSink::default();
        serve_streams(Cursor::new(input.as_bytes()), sink.clone(), cfg).expect("serve");

        let out = String::from_utf8(sink.0.lock().unwrap().clone()).expect("utf8");
        let lines: Vec<Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid json line"))
            .collect();

        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["id"], 1);
        assert_eq!(lines[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(lines[1]["id"], 2);
        assert_eq!(lines[2]["id"], 3);
        assert_eq!(lines[2]["result"]["tools"].as_array().unwrap().len(), 14);
    }
}

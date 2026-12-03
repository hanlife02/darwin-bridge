use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::RuntimeConfig;
use crate::error::{BridgeError, Result};
use crate::mcp::protocol::{CallToolResult, ToolDefinition};
use crate::ssh::bg::BgJobManager;
use crate::ssh::files::{edit_file, find_files, grep_files, list_dir, read_file, write_file};
use crate::ssh::host::{build_remote_script, HostAlias, JobId};
use crate::ssh::probe::probe_host;
use crate::ssh::ssh_config::parse_ssh_config;
use crate::ssh::transport::{ExecOptions, SshTransport};
use crate::ssh::tunnel::TunnelManager;

/// Returns the static catalog of all 14 `darwin-bridge` MCP tools.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "darwin_list_hosts".into(),
            description: "List configured SSH host aliases from ~/.ssh/config (including Include files) and show whether each ControlMaster socket is currently active.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_host_info".into(),
            description: "Probe a remote SSH host (especially macOS/Darwin) in a single round-trip: OS, arch, sw_vers, CPU/RAM, disk, $HOME, and available developer tools.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "SSH host alias from ~/.ssh/config or user@hostname." },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 120, "default": 20 }
                },
                "required": ["host"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_disconnect".into(),
            description: "Close an active OpenSSH ControlMaster connection for a host, or close all active ControlMaster sockets.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "SSH host alias to disconnect (omit when all=true)." },
                    "all": { "type": "boolean", "default": false, "description": "Disconnect all active ControlMaster sockets." }
                },
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_exec".into(),
            description: "Run a non-interactive shell command on a remote macOS host over multiplexed SSH with Homebrew/Cargo PATH defaults.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string" },
                    "command": { "type": "string" },
                    "cwd": { "type": "string", "description": "Optional remote working directory." },
                    "env": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "Optional POSIX environment variables."
                    },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 3600, "default": 60 },
                    "login_shell": { "type": "boolean", "default": false, "description": "Run via remote login shell ($SHELL -l -c) to load ~/.zprofile / ~/.zshrc." }
                },
                "required": ["host", "command"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_read_file".into(),
            description: "Read a UTF-8 text file from a remote macOS host with optional 1-indexed line range and byte cap.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string" },
                    "path": { "type": "string" },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 },
                    "max_bytes": { "type": "integer", "minimum": 1024, "maximum": 2097152 }
                },
                "required": ["host", "path"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_write_file".into(),
            description: "Atomically create or overwrite (or append to) a UTF-8 file on a remote macOS host.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string" },
                    "path": { "type": "string" },
                    "content": { "type": "string" },
                    "create_parents": { "type": "boolean", "default": true },
                    "append": { "type": "boolean", "default": false }
                },
                "required": ["host", "path", "content"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_edit_file".into(),
            description: "Atomically replace an exact target substring inside a remote macOS file (fails if missing or ambiguous unless replace_all=true).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string" },
                    "path": { "type": "string" },
                    "target": { "type": "string" },
                    "replacement": { "type": "string" },
                    "replace_all": { "type": "boolean", "default": false }
                },
                "required": ["host", "path", "target", "replacement"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_list_dir".into(),
            description: "List entries with type, size, mtime, and permissions in a remote macOS directory.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string" },
                    "path": { "type": "string" },
                    "include_hidden": { "type": "boolean", "default": false },
                    "max_entries": { "type": "integer", "minimum": 1, "maximum": 2000, "default": 200 }
                },
                "required": ["host", "path"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_find_files".into(),
            description: "Search for file paths under a remote macOS directory (auto-prunes .git, node_modules, target, .DS_Store).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string" },
                    "path": { "type": "string" },
                    "pattern": { "type": "string", "description": "Optional case-insensitive filename glob (e.g. '*.rs')." },
                    "max_depth": { "type": "integer", "minimum": 1, "maximum": 64 },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 2000, "default": 200 }
                },
                "required": ["host", "path"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_grep".into(),
            description: "Search file contents in a remote macOS directory using ripgrep (or BSD grep fallback).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string" },
                    "path": { "type": "string" },
                    "pattern": { "type": "string" },
                    "glob": { "type": "string" },
                    "case_sensitive": { "type": "boolean", "default": true },
                    "max_results": { "type": "integer", "minimum": 1, "maximum": 2000, "default": 200 }
                },
                "required": ["host", "path", "pattern"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_upload".into(),
            description: "Upload a local file or directory to a remote macOS host via multiplexed scp.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string" },
                    "local_path": { "type": "string" },
                    "remote_path": { "type": "string" },
                    "recursive": { "type": "boolean", "default": false },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 3600, "default": 120 }
                },
                "required": ["host", "local_path", "remote_path"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_download".into(),
            description: "Download a file or directory from a remote macOS host to the local machine via multiplexed scp.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "host": { "type": "string" },
                    "remote_path": { "type": "string" },
                    "local_path": { "type": "string" },
                    "recursive": { "type": "boolean", "default": false },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 3600, "default": 120 }
                },
                "required": ["host", "remote_path", "local_path"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_tunnel".into(),
            description: "Open, list, or close local SSH (-L) port forwarding tunnels to a remote macOS host.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["open", "list", "close"] },
                    "host": { "type": "string", "description": "Required when action=open." },
                    "local_port": { "type": "integer", "minimum": 1, "maximum": 65535 },
                    "remote_port": { "type": "integer", "minimum": 1, "maximum": 65535 },
                    "local_bind": { "type": "string", "default": "127.0.0.1" },
                    "remote_host": { "type": "string", "default": "127.0.0.1" },
                    "tunnel_id": { "type": "string", "description": "Required when action=close." }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        },
        ToolDefinition {
            name: "darwin_bg_job".into(),
            description: "Start, inspect, read logs from, stop, or list detached background jobs on a remote macOS host.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["start", "status", "logs", "stop", "list"] },
                    "host": { "type": "string" },
                    "job_id": { "type": "string" },
                    "command": { "type": "string", "description": "Required when action=start." },
                    "cwd": { "type": "string" },
                    "login_shell": { "type": "boolean", "default": false },
                    "tail_lines": { "type": "integer", "minimum": 1, "maximum": 5000, "default": 100 },
                    "force": { "type": "boolean", "default": false }
                },
                "required": ["action", "host"],
                "additionalProperties": false
            }),
        },
    ]
}

/// Dispatches an MCP `tools/call` invocation and wraps any domain error into an MCP tool error.
pub fn call_tool(name: &str, args: Value, config: &RuntimeConfig) -> CallToolResult {
    match dispatch_tool(name, args, config) {
        Ok(res) => res,
        Err(err) => CallToolResult::error(err.to_string()),
    }
}

fn dispatch_tool(name: &str, args: Value, config: &RuntimeConfig) -> Result<CallToolResult> {
    let transport = SshTransport::new(config.clone());

    match name {
        "darwin_list_hosts" => {
            let entries = parse_ssh_config(&config.ssh_config_path)?;
            let enriched: Vec<Value> = entries
                .into_iter()
                .map(|entry| {
                    let active = HostAlias::parse(&entry.alias)
                        .map(|h| transport.is_control_master_active(&h))
                        .unwrap_or(false);
                    json!({
                        "alias": entry.alias,
                        "hostname": entry.hostname,
                        "user": entry.user,
                        "port": entry.port,
                        "identity_files": entry.identity_files,
                        "proxy_jump": entry.proxy_jump,
                        "forward_agent": entry.forward_agent,
                        "source_file": entry.source_file,
                        "control_master_active": active,
                    })
                })
                .collect();
            Ok(CallToolResult::json_pretty(&json!({
                "ssh_config": config.ssh_config_path.display().to_string(),
                "hosts": enriched
            }))?)
        }
        "darwin_host_info" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: String,
                #[serde(default = "default_probe_timeout")]
                timeout_secs: u64,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let info = probe_host(&transport, &host, p.timeout_secs.clamp(1, 120))?;
            Ok(CallToolResult::json_pretty(&info)?)
        }
        "darwin_disconnect" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: Option<String>,
                #[serde(default)]
                all: bool,
            }
            let p: Args = parse_args(args)?;
            if p.all {
                let closed = transport.disconnect_all()?;
                Ok(CallToolResult::json_pretty(&json!({
                    "all": true,
                    "closed_sockets": closed
                }))?)
            } else {
                let raw_host = p.host.ok_or_else(|| {
                    BridgeError::InvalidArgument("specify 'host' or set all=true".into())
                })?;
                let host = HostAlias::parse(&raw_host)?;
                let closed = transport.disconnect(&host)?;
                Ok(CallToolResult::json_pretty(&json!({
                    "host": host.as_str(),
                    "disconnected": closed
                }))?)
            }
        }
        "darwin_exec" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: String,
                command: String,
                cwd: Option<String>,
                #[serde(default)]
                env: BTreeMap<String, String>,
                #[serde(default = "default_exec_timeout")]
                timeout_secs: u64,
                #[serde(default)]
                login_shell: bool,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let script = build_remote_script(&p.command, p.cwd.as_deref(), &p.env, p.login_shell)?;
            let out = transport.run_remote(
                &host,
                &script,
                ExecOptions {
                    timeout_secs: p.timeout_secs.clamp(1, 3600),
                    ..ExecOptions::default()
                },
            )?;
            Ok(CallToolResult::json_pretty(&json!({
                "host": host.as_str(),
                "exit_code": out.exit_code,
                "stdout": out.stdout,
                "stderr": out.stderr,
                "stdout_truncated": out.stdout_truncated,
                "stderr_truncated": out.stderr_truncated,
                "duration_ms": out.duration_ms
            }))?)
        }
        "darwin_read_file" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: String,
                path: String,
                start_line: Option<usize>,
                end_line: Option<usize>,
                max_bytes: Option<usize>,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let res = read_file(
                &transport,
                &host,
                &p.path,
                p.start_line,
                p.end_line,
                p.max_bytes,
            )?;
            Ok(CallToolResult::json_pretty(&res)?)
        }
        "darwin_write_file" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: String,
                path: String,
                content: String,
                #[serde(default = "default_true")]
                create_parents: bool,
                #[serde(default)]
                append: bool,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let bytes_written = write_file(
                &transport,
                &host,
                &p.path,
                &p.content,
                p.create_parents,
                p.append,
            )?;
            Ok(CallToolResult::json_pretty(&json!({
                "host": host.as_str(),
                "path": p.path,
                "bytes_written": bytes_written,
                "append": p.append
            }))?)
        }
        "darwin_edit_file" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: String,
                path: String,
                target: String,
                replacement: String,
                #[serde(default)]
                replace_all: bool,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let res = edit_file(
                &transport,
                &host,
                &p.path,
                &p.target,
                &p.replacement,
                p.replace_all,
            )?;
            Ok(CallToolResult::json_pretty(&res)?)
        }
        "darwin_list_dir" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: String,
                path: String,
                #[serde(default)]
                include_hidden: bool,
                max_entries: Option<usize>,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let res = list_dir(&transport, &host, &p.path, p.include_hidden, p.max_entries)?;
            Ok(CallToolResult::json_pretty(&res)?)
        }
        "darwin_find_files" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: String,
                path: String,
                pattern: Option<String>,
                max_depth: Option<u32>,
                max_results: Option<usize>,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let files = find_files(
                &transport,
                &host,
                &p.path,
                p.pattern.as_deref(),
                p.max_depth,
                p.max_results,
            )?;
            Ok(CallToolResult::json_pretty(&json!({
                "path": p.path,
                "count": files.len(),
                "files": files
            }))?)
        }
        "darwin_grep" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: String,
                path: String,
                pattern: String,
                glob: Option<String>,
                #[serde(default = "default_true")]
                case_sensitive: bool,
                max_results: Option<usize>,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let matches = grep_files(
                &transport,
                &host,
                &p.path,
                &p.pattern,
                p.glob.as_deref(),
                p.case_sensitive,
                p.max_results,
            )?;
            Ok(CallToolResult::json_pretty(&json!({
                "path": p.path,
                "count": matches.len(),
                "matches": matches
            }))?)
        }
        "darwin_upload" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: String,
                local_path: String,
                remote_path: String,
                #[serde(default)]
                recursive: bool,
                #[serde(default = "default_transfer_timeout")]
                timeout_secs: u64,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let out = transport.scp_upload(
                &host,
                &PathBuf::from(&p.local_path),
                &p.remote_path,
                p.recursive,
                p.timeout_secs.clamp(1, 3600),
            )?;
            if out.exit_code != 0 {
                return Err(BridgeError::SshExecution {
                    host: host.to_string(),
                    message: out.stderr.trim().to_string(),
                });
            }
            Ok(CallToolResult::json_pretty(&json!({
                "host": host.as_str(),
                "local_path": p.local_path,
                "remote_path": p.remote_path,
                "duration_ms": out.duration_ms
            }))?)
        }
        "darwin_download" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                host: String,
                remote_path: String,
                local_path: String,
                #[serde(default)]
                recursive: bool,
                #[serde(default = "default_transfer_timeout")]
                timeout_secs: u64,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let out = transport.scp_download(
                &host,
                &p.remote_path,
                &PathBuf::from(&p.local_path),
                p.recursive,
                p.timeout_secs.clamp(1, 3600),
            )?;
            if out.exit_code != 0 {
                return Err(BridgeError::SshExecution {
                    host: host.to_string(),
                    message: out.stderr.trim().to_string(),
                });
            }
            Ok(CallToolResult::json_pretty(&json!({
                "host": host.as_str(),
                "remote_path": p.remote_path,
                "local_path": p.local_path,
                "duration_ms": out.duration_ms
            }))?)
        }
        "darwin_tunnel" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                action: String,
                host: Option<String>,
                local_port: Option<u16>,
                remote_port: Option<u16>,
                #[serde(default = "default_localhost")]
                local_bind: String,
                #[serde(default = "default_localhost")]
                remote_host: String,
                tunnel_id: Option<String>,
            }
            let p: Args = parse_args(args)?;
            let manager = TunnelManager::new(config.clone());
            match p.action.as_str() {
                "open" => {
                    let raw_host = p.host.ok_or_else(|| {
                        BridgeError::InvalidArgument("host is required for action=open".into())
                    })?;
                    let host = HostAlias::parse(&raw_host)?;
                    let local_port = p.local_port.ok_or_else(|| {
                        BridgeError::InvalidArgument(
                            "local_port is required for action=open".into(),
                        )
                    })?;
                    let remote_port = p.remote_port.ok_or_else(|| {
                        BridgeError::InvalidArgument(
                            "remote_port is required for action=open".into(),
                        )
                    })?;
                    let rec = manager.open(
                        &host,
                        local_port,
                        remote_port,
                        &p.local_bind,
                        &p.remote_host,
                    )?;
                    Ok(CallToolResult::json_pretty(&rec)?)
                }
                "list" => {
                    let tunnels = manager.list()?;
                    Ok(CallToolResult::json_pretty(&json!({ "tunnels": tunnels }))?)
                }
                "close" => {
                    let id = p.tunnel_id.ok_or_else(|| {
                        BridgeError::InvalidArgument(
                            "tunnel_id is required for action=close".into(),
                        )
                    })?;
                    let closed = manager.close(&id)?;
                    Ok(CallToolResult::json_pretty(&json!({
                        "tunnel_id": id,
                        "closed": closed
                    }))?)
                }
                other => Err(BridgeError::InvalidArgument(format!(
                    "unknown darwin_tunnel action '{other}'"
                ))),
            }
        }
        "darwin_bg_job" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                action: String,
                host: String,
                job_id: Option<String>,
                command: Option<String>,
                cwd: Option<String>,
                #[serde(default)]
                login_shell: bool,
                #[serde(default = "default_tail_lines")]
                tail_lines: usize,
                #[serde(default)]
                force: bool,
            }
            let p: Args = parse_args(args)?;
            let host = HostAlias::parse(&p.host)?;
            let manager = BgJobManager::new(&transport);
            match p.action.as_str() {
                "start" => {
                    let command = p.command.ok_or_else(|| {
                        BridgeError::InvalidArgument("command is required for action=start".into())
                    })?;
                    let status = manager.start(
                        &host,
                        &command,
                        p.cwd.as_deref(),
                        p.job_id.as_deref(),
                        p.login_shell,
                    )?;
                    Ok(CallToolResult::json_pretty(&status)?)
                }
                "status" => {
                    let raw_id = p.job_id.ok_or_else(|| {
                        BridgeError::InvalidArgument("job_id is required for action=status".into())
                    })?;
                    let id = JobId::parse(&raw_id)?;
                    let status = manager.status(&host, &id)?;
                    Ok(CallToolResult::json_pretty(&status)?)
                }
                "logs" => {
                    let raw_id = p.job_id.ok_or_else(|| {
                        BridgeError::InvalidArgument("job_id is required for action=logs".into())
                    })?;
                    let id = JobId::parse(&raw_id)?;
                    let logs = manager.logs(&host, &id, p.tail_lines)?;
                    Ok(CallToolResult::json_pretty(&json!({
                        "job_id": id.as_str(),
                        "logs": logs
                    }))?)
                }
                "stop" => {
                    let raw_id = p.job_id.ok_or_else(|| {
                        BridgeError::InvalidArgument("job_id is required for action=stop".into())
                    })?;
                    let id = JobId::parse(&raw_id)?;
                    let stopped = manager.stop(&host, &id, p.force)?;
                    Ok(CallToolResult::json_pretty(&json!({
                        "job_id": id.as_str(),
                        "stopped": stopped
                    }))?)
                }
                "list" => {
                    let jobs = manager.list(&host)?;
                    Ok(CallToolResult::json_pretty(&json!({ "jobs": jobs }))?)
                }
                other => Err(BridgeError::InvalidArgument(format!(
                    "unknown darwin_bg_job action '{other}'"
                ))),
            }
        }
        other => Err(BridgeError::InvalidArgument(format!(
            "unknown tool '{other}'"
        ))),
    }
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T> {
    serde_json::from_value(args).map_err(|err| BridgeError::InvalidArgument(err.to_string()))
}

fn default_probe_timeout() -> u64 {
    20
}

fn default_exec_timeout() -> u64 {
    60
}

fn default_transfer_timeout() -> u64 {
    120
}

fn default_tail_lines() -> usize {
    100
}

fn default_true() -> bool {
    true
}

fn default_localhost() -> String {
    "127.0.0.1".into()
}

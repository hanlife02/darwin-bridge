use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::RuntimeConfig;
use crate::error::{BridgeError, Result};
use crate::ssh::host::HostAlias;

const DEFAULT_MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const CONTROL_PERSIST_SECS: &str = "600";

/// Options controlling a single non-interactive SSH command execution.
#[derive(Debug, Clone)]
pub struct ExecOptions {
    pub timeout_secs: u64,
    pub connect_timeout_secs: u64,
    pub max_output_bytes: usize,
    pub stdin_bytes: Option<Vec<u8>>,
}

impl Default for ExecOptions {
    fn default() -> Self {
        Self {
            timeout_secs: 60,
            connect_timeout_secs: 10,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            stdin_bytes: None,
        }
    }
}

/// Captured output from an SSH / SCP command invocation.
#[derive(Debug, Clone)]
pub struct SshOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub duration_ms: u64,
}

/// Multiplexed OpenSSH transport using `ControlMaster=auto`.
#[derive(Debug, Clone)]
pub struct SshTransport {
    config: RuntimeConfig,
}

impl SshTransport {
    pub fn new(config: RuntimeConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &RuntimeConfig {
        &self.config
    }

    /// Executes `remote_cmd` on `host` without a PTY, using ControlMaster multiplexing.
    pub fn run_remote(
        &self,
        host: &HostAlias,
        remote_cmd: &str,
        opts: ExecOptions,
    ) -> Result<SshOutput> {
        self.config.ensure_socket_dir()?;
        let sock_path = self.config.control_socket_path(host)?;
        let sock_str = sock_path.to_string_lossy().into_owned();

        let mut cmd = Command::new("ssh");
        cmd.arg("-T")
            .arg("-o")
            .arg("BatchMode=yes")
            .arg("-o")
            .arg(format!("ConnectTimeout={}", opts.connect_timeout_secs))
            .arg("-o")
            .arg("ServerAliveInterval=15")
            .arg("-o")
            .arg("ServerAliveCountMax=3")
            .arg("-o")
            .arg("ControlMaster=auto")
            .arg("-o")
            .arg(format!("ControlPath={sock_str}"))
            .arg("-o")
            .arg(format!("ControlPersist={CONTROL_PERSIST_SECS}"));

        if self.config.ssh_config_path.exists() {
            cmd.arg("-F").arg(&self.config.ssh_config_path);
        }

        cmd.arg("--")
            .arg(host.as_str())
            .arg(remote_cmd)
            .stdin(if opts.stdin_bytes.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        run_command_with_timeout(
            cmd,
            host.as_str(),
            opts.stdin_bytes,
            opts.max_output_bytes,
            Duration::from_secs(opts.timeout_secs.max(1)),
        )
    }

    /// Checks whether a live `ControlMaster` socket exists for `host`.
    pub fn is_control_master_active(&self, host: &HostAlias) -> bool {
        let Ok(sock_path) = self.config.control_socket_path(host) else {
            return false;
        };
        if !sock_path.exists() {
            return false;
        }
        let mut cmd = Command::new("ssh");
        cmd.arg("-O")
            .arg("check")
            .arg("-o")
            .arg(format!("ControlPath={}", sock_path.display()));
        if self.config.ssh_config_path.exists() {
            cmd.arg("-F").arg(&self.config.ssh_config_path);
        }
        cmd.arg("--")
            .arg(host.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        cmd.status().map(|s| s.success()).unwrap_or(false)
    }

    /// Closes the `ControlMaster` connection for `host`. Returns `true` if a master was closed.
    pub fn disconnect(&self, host: &HostAlias) -> Result<bool> {
        let sock_path = self.config.control_socket_path(host)?;
        if !sock_path.exists() {
            return Ok(false);
        }

        let mut cmd = Command::new("ssh");
        cmd.arg("-O")
            .arg("exit")
            .arg("-o")
            .arg(format!("ControlPath={}", sock_path.display()));
        if self.config.ssh_config_path.exists() {
            cmd.arg("-F").arg(&self.config.ssh_config_path);
        }
        cmd.arg("--")
            .arg(host.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let status = cmd.status().map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                BridgeError::SshNotFound
            } else {
                BridgeError::Io(err)
            }
        })?;
        if sock_path.exists() {
            let _ = std::fs::remove_file(&sock_path);
        }
        Ok(status.success())
    }

    /// Closes all active `ControlMaster` sockets under `socket_dir`.
    pub fn disconnect_all(&self) -> Result<Vec<String>> {
        if !self.config.socket_dir.exists() {
            return Ok(Vec::new());
        }
        let mut closed = Vec::new();
        for entry in std::fs::read_dir(&self.config.socket_dir)? {
            let entry = entry?;
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.ends_with(".sock") {
                continue;
            }
            let _ = Command::new("ssh")
                .arg("-O")
                .arg("exit")
                .arg("-o")
                .arg(format!("ControlPath={}", path.display()))
                .arg("--")
                .arg("placeholder")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = std::fs::remove_file(&path);
            closed.push(name.to_string());
        }
        Ok(closed)
    }

    /// Uploads a local file or directory to `remote_path` on `host` using `scp`.
    pub fn scp_upload(
        &self,
        host: &HostAlias,
        local_path: &Path,
        remote_path: &str,
        recursive: bool,
        timeout_secs: u64,
    ) -> Result<SshOutput> {
        if !local_path.exists() {
            return Err(BridgeError::InvalidArgument(format!(
                "local path does not exist: {}",
                local_path.display()
            )));
        }
        let remote_spec = format!("{}:{}", host.as_str(), remote_path);
        let mut cmd = self.base_scp_command(host, recursive)?;
        cmd.arg("--").arg(local_path).arg(&remote_spec);
        run_command_with_timeout(
            cmd,
            host.as_str(),
            None,
            DEFAULT_MAX_OUTPUT_BYTES,
            Duration::from_secs(timeout_secs.max(1)),
        )
    }

    /// Downloads `remote_path` from `host` to `local_path` using `scp`.
    pub fn scp_download(
        &self,
        host: &HostAlias,
        remote_path: &str,
        local_path: &Path,
        recursive: bool,
        timeout_secs: u64,
    ) -> Result<SshOutput> {
        if let Some(parent) = local_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let remote_spec = format!("{}:{}", host.as_str(), remote_path);
        let mut cmd = self.base_scp_command(host, recursive)?;
        cmd.arg("--").arg(&remote_spec).arg(local_path);
        run_command_with_timeout(
            cmd,
            host.as_str(),
            None,
            DEFAULT_MAX_OUTPUT_BYTES,
            Duration::from_secs(timeout_secs.max(1)),
        )
    }

    fn base_scp_command(&self, host: &HostAlias, recursive: bool) -> Result<Command> {
        self.config.ensure_socket_dir()?;
        let sock_path = self.config.control_socket_path(host)?;
        let mut cmd = Command::new("scp");
        if recursive {
            cmd.arg("-r");
        }
        cmd.arg("-p")
            .arg("-o")
            .arg("BatchMode=yes")
            .arg("-o")
            .arg("ConnectTimeout=10")
            .arg("-o")
            .arg("ControlMaster=auto")
            .arg("-o")
            .arg(format!("ControlPath={}", sock_path.display()))
            .arg("-o")
            .arg(format!("ControlPersist={CONTROL_PERSIST_SECS}"));
        if self.config.ssh_config_path.exists() {
            cmd.arg("-F").arg(&self.config.ssh_config_path);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(cmd)
    }
}

/// Runs a subprocess while draining stdout/stderr in separate threads with a cap and deadline.
fn run_command_with_timeout(
    mut cmd: Command,
    host: &str,
    stdin_bytes: Option<Vec<u8>>,
    max_output_bytes: usize,
    timeout: Duration,
) -> Result<SshOutput> {
    let start = Instant::now();
    let mut child = cmd.spawn().map_err(|err| {
        if err.kind() == io::ErrorKind::NotFound {
            BridgeError::SshNotFound
        } else {
            BridgeError::Io(err)
        }
    })?;

    let stdin_handle = stdin_bytes.and_then(|bytes| {
        child.stdin.take().map(|mut stdin| {
            thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
                let _ = stdin.flush();
            })
        })
    });

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let cap = max_output_bytes.max(1024);

    let stdout_handle = thread::spawn(move || read_bounded(stdout_pipe, cap));
    let stderr_handle = thread::spawn(move || read_bounded(stderr_pipe, cap));

    let status = wait_with_deadline(&mut child, timeout, host)?;

    if let Some(handle) = stdin_handle {
        let _ = handle.join();
    }
    let (stdout_raw, stdout_truncated) = stdout_handle.join().unwrap_or_default();
    let (stderr_raw, stderr_truncated) = stderr_handle.join().unwrap_or_default();

    let exit_code = status.code().unwrap_or(-1);
    let stderr = enrich_ssh_stderr(host, &String::from_utf8_lossy(&stderr_raw));

    Ok(SshOutput {
        exit_code,
        stdout: String::from_utf8_lossy(&stdout_raw).into_owned(),
        stderr,
        stdout_truncated,
        stderr_truncated,
        duration_ms: start.elapsed().as_millis() as u64,
    })
}

fn wait_with_deadline(
    child: &mut Child,
    timeout: Duration,
    host: &str,
) -> Result<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(BridgeError::SshExecution {
                host: host.to_string(),
                message: format!("timed out after {}s", timeout.as_secs()),
            });
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn read_bounded<R: Read>(pipe: Option<R>, cap: usize) -> (Vec<u8>, bool) {
    let Some(mut reader) = pipe else {
        return (Vec::new(), false);
    };
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if kept.len() < cap {
                    let remaining = cap - kept.len();
                    let take = remaining.min(n);
                    kept.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
        }
    }
    (kept, truncated)
}

/// Appends actionable operator hints for common non-interactive SSH failures.
pub(crate) fn enrich_ssh_stderr(host: &str, stderr: &str) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("host key verification failed") {
        return format!(
            "{stderr}\nHint: Run `ssh {host}` once in an interactive terminal to verify and trust the host key."
        );
    }
    if lower.contains("permission denied") {
        return format!(
            "{stderr}\nHint: Verify SSH key authentication (`ssh-add -l` or `~/.ssh/config` IdentityFile) for `{host}` since BatchMode=yes disables password prompts."
        );
    }
    stderr.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrich_ssh_stderr_adds_actionable_hints() {
        let host_key = enrich_ssh_stderr("mini", "Host key verification failed.");
        assert!(host_key.contains("ssh mini"));

        let perm = enrich_ssh_stderr("mini", "Permission denied (publickey).");
        assert!(perm.contains("BatchMode=yes"));
    }
}

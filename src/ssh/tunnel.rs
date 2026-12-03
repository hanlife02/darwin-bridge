use std::fs::{self, OpenOptions};
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::RuntimeConfig;
use crate::error::{BridgeError, Result};
use crate::ssh::host::HostAlias;

/// Persisted metadata for an open SSH `-L` port-forwarding tunnel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunnelRecord {
    pub id: String,
    pub host: String,
    pub pid: u32,
    pub local_bind: String,
    pub local_port: u16,
    pub remote_host: String,
    pub remote_port: u16,
    pub created_epoch: u64,
    pub log_path: String,
}

/// Manages local SSH `-L` port forwarding tunnels and persists state in `state_dir`.
#[derive(Debug, Clone)]
pub struct TunnelManager {
    config: RuntimeConfig,
}

impl TunnelManager {
    pub fn new(config: RuntimeConfig) -> Self {
        Self { config }
    }

    fn state_file(&self) -> PathBuf {
        self.config.state_dir.join("tunnels.json")
    }

    fn logs_dir(&self) -> PathBuf {
        self.config.state_dir.join("tunnels")
    }

    /// Opens a background SSH `-L` tunnel and waits until the local port is bound or SSH fails.
    pub fn open(
        &self,
        host: &HostAlias,
        local_port: u16,
        remote_port: u16,
        local_bind: &str,
        remote_host: &str,
    ) -> Result<TunnelRecord> {
        if local_port == 0 || remote_port == 0 {
            return Err(BridgeError::TunnelError(
                "local_port and remote_port must be 1..=65535".into(),
            ));
        }
        validate_bind_host(local_bind)?;
        validate_bind_host(remote_host)?;

        self.config.ensure_state_dir()?;
        fs::create_dir_all(self.logs_dir())?;

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let id = format!(
            "tun-{}-{}-{}",
            sanitize_id_part(host.as_str()),
            local_port,
            now % 100_000
        );
        let log_path = self.logs_dir().join(format!("{id}.log"));
        let log_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)?;

        let forward_spec = format!("{local_bind}:{local_port}:{remote_host}:{remote_port}");
        let mut cmd = Command::new("ssh");
        cmd.arg("-N")
            .arg("-T")
            .arg("-o")
            .arg("BatchMode=yes")
            .arg("-o")
            .arg("ConnectTimeout=10")
            .arg("-o")
            .arg("ControlMaster=no")
            .arg("-o")
            .arg("ExitOnForwardFailure=yes")
            .arg("-o")
            .arg("ServerAliveInterval=15")
            .arg("-o")
            .arg("ServerAliveCountMax=3")
            .arg("-L")
            .arg(&forward_spec);

        if self.config.ssh_config_path.exists() {
            cmd.arg("-F").arg(&self.config.ssh_config_path);
        }

        cmd.arg("--")
            .arg(host.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log_file));

        let mut child = cmd.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                BridgeError::SshNotFound
            } else {
                BridgeError::Io(err)
            }
        })?;

        let deadline = Instant::now() + Duration::from_secs(10);
        let probe_addr: Option<SocketAddr> = format!("{local_bind}:{local_port}").parse().ok();

        loop {
            if let Some(status) = child.try_wait()? {
                let err_log = fs::read_to_string(&log_path).unwrap_or_default();
                let detail = err_log.trim();
                return Err(BridgeError::TunnelError(format!(
                    "ssh tunnel exited early ({status}): {}",
                    if detail.is_empty() {
                        "check SSH auth or port availability"
                    } else {
                        detail
                    }
                )));
            }

            if let Some(addr) = probe_addr {
                // Once SSH binds the port, binding the same address fails with AddrInUse.
                if let Err(err) = TcpListener::bind(addr) {
                    if err.kind() == std::io::ErrorKind::AddrInUse {
                        break;
                    }
                }
            }

            if Instant::now() >= deadline {
                // If no early exit occurred, assume non-numeric bind host or slow jump host is live.
                break;
            }
            thread::sleep(Duration::from_millis(80));
        }

        let record = TunnelRecord {
            id,
            host: host.to_string(),
            pid: child.id(),
            local_bind: local_bind.to_string(),
            local_port,
            remote_host: remote_host.to_string(),
            remote_port,
            created_epoch: now,
            log_path: log_path.display().to_string(),
        };

        let mut records = self.load_and_prune()?;
        records.push(record.clone());
        self.save_records(&records)?;
        Ok(record)
    }

    /// Lists live tunnels after pruning dead PIDs.
    pub fn list(&self) -> Result<Vec<TunnelRecord>> {
        self.load_and_prune()
    }

    /// Closes an active tunnel by `id`, verifying the target PID is still an `ssh` forwarder.
    pub fn close(&self, id: &str) -> Result<bool> {
        let mut records = self.load_and_prune()?;
        let Some(pos) = records.iter().position(|r| r.id == id) else {
            return Ok(false);
        };
        let record = records.remove(pos);

        if is_matching_tunnel_pid(record.pid, &record) {
            let status = Command::new("kill")
                .arg("-TERM")
                .arg(record.pid.to_string())
                .status()?;
            if !status.success() {
                return Err(BridgeError::TunnelError(format!(
                    "failed to terminate tunnel pid {}",
                    record.pid
                )));
            }
        }
        self.save_records(&records)?;
        Ok(true)
    }

    fn load_and_prune(&self) -> Result<Vec<TunnelRecord>> {
        let path = self.state_file();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&path)?;
        if raw.trim().is_empty() {
            return Ok(Vec::new());
        }
        let records: Vec<TunnelRecord> = serde_json::from_str(&raw)?;
        let before = records.len();
        let active: Vec<TunnelRecord> = records
            .into_iter()
            .filter(|r| is_matching_tunnel_pid(r.pid, r))
            .collect();
        if active.len() != before {
            self.save_records(&active)?;
        }
        Ok(active)
    }

    fn save_records(&self, records: &[TunnelRecord]) -> Result<()> {
        self.config.ensure_state_dir()?;
        let path = self.state_file();
        let tmp = self.config.state_dir.join("tunnels.json.tmp");
        let payload = serde_json::to_string_pretty(records)?;
        fs::write(&tmp, payload)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }
}

fn validate_bind_host(host: &str) -> Result<()> {
    let trimmed = host.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-' | b'_'))
    {
        return Err(BridgeError::TunnelError(format!(
            "invalid bind host '{host}'"
        )));
    }
    Ok(())
}

fn sanitize_id_part(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(16)
        .collect()
}

fn is_matching_tunnel_pid(pid: u32, record: &TunnelRecord) -> bool {
    let Ok(output) = Command::new("ps")
        .arg("-p")
        .arg(pid.to_string())
        .arg("-o")
        .arg("command=")
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let cmdline = String::from_utf8_lossy(&output.stdout);
    let forward = format!(
        "{}:{}:{}:{}",
        record.local_bind, record.local_port, record.remote_host, record.remote_port
    );
    cmdline.contains("ssh") && cmdline.contains(&forward)
}

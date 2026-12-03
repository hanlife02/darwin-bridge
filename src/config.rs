use std::env;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::error::{BridgeError, Result};
use crate::ssh::host::HostAlias;

/// Maximum safe UNIX domain socket path length for macOS (`sun_path` is 104 bytes).
const MAX_SOCKET_PATH_BYTES: usize = 100;

/// Runtime directory and path resolution for `darwin-bridge`.
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub home_dir: PathBuf,
    pub ssh_config_path: PathBuf,
    pub socket_dir: PathBuf,
    pub state_dir: PathBuf,
}

impl RuntimeConfig {
    /// Resolves paths from environment variables (`DARWIN_BRIDGE_*`, `PLUGIN_DATA`, `HOME`).
    pub fn from_env() -> Result<Self> {
        let home_dir = env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                BridgeError::InvalidArgument("HOME environment variable is not set".into())
            })?;

        let ssh_config_path = env::var_os("DARWIN_BRIDGE_SSH_CONFIG")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| home_dir.join(".ssh").join("config"));

        let uid = current_uid(&home_dir)?;
        let socket_dir = env::var_os("DARWIN_BRIDGE_SOCKET_DIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(format!("/tmp/db-{uid}")));

        let state_dir = env::var_os("PLUGIN_DATA")
            .or_else(|| env::var_os("DARWIN_BRIDGE_STATE_DIR"))
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| home_dir.join(".local").join("state").join("darwin-bridge"));

        Ok(Self {
            home_dir,
            ssh_config_path,
            socket_dir,
            state_dir,
        })
    }

    /// Ensures the OpenSSH ControlMaster socket directory exists with strict ownership
    /// (`0o700`, non-symlink, owned by current user).
    pub fn ensure_socket_dir(&self) -> Result<&Path> {
        ensure_private_dir(&self.socket_dir, &self.home_dir)?;
        Ok(&self.socket_dir)
    }

    /// Ensures the persistent state directory exists with strict ownership (`0o700`).
    pub fn ensure_state_dir(&self) -> Result<&Path> {
        fs::create_dir_all(&self.state_dir)?;
        fs::set_permissions(&self.state_dir, fs::Permissions::from_mode(0o700))?;
        Ok(&self.state_dir)
    }

    /// Returns a deterministic, macOS-safe `ControlMaster` socket path (`< 100` bytes).
    pub fn control_socket_path(&self, host: &HostAlias) -> Result<PathBuf> {
        let hash = fnv1a64(host.as_str().as_bytes());
        let path = self.socket_dir.join(format!("h-{hash:016x}.sock"));
        let len = path.as_os_str().as_encoded_bytes().len();
        if len >= MAX_SOCKET_PATH_BYTES {
            return Err(BridgeError::SocketPathTooLong {
                path: path.display().to_string(),
                len,
            });
        }
        Ok(path)
    }
}

fn current_uid(home_dir: &Path) -> Result<u32> {
    if let Ok(uid_str) = env::var("UID") {
        if let Ok(uid) = uid_str.parse::<u32>() {
            return Ok(uid);
        }
    }
    if home_dir.exists() {
        return Ok(fs::metadata(home_dir)?.uid());
    }
    Ok(fs::metadata("/tmp")?.uid())
}

fn ensure_private_dir(dir: &Path, home_dir: &Path) -> Result<()> {
    let expected_uid = current_uid(home_dir)?;
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(BridgeError::SocketDirUnsafe {
                    path: dir.display().to_string(),
                    reason: "directory must not be a symlink".into(),
                });
            }
            if !meta.is_dir() {
                return Err(BridgeError::SocketDirUnsafe {
                    path: dir.display().to_string(),
                    reason: "path exists and is not a directory".into(),
                });
            }
            if meta.uid() != expected_uid {
                return Err(BridgeError::SocketDirUnsafe {
                    path: dir.display().to_string(),
                    reason: format!("owned by uid {} instead of {}", meta.uid(), expected_uid),
                });
            }
            if meta.mode() & 0o077 != 0 {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir)?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

/// 64-bit FNV-1a hash used solely for deterministic short ControlMaster socket filenames.
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn control_socket_path_is_short_and_deterministic() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = RuntimeConfig {
            home_dir: dir.path().to_path_buf(),
            ssh_config_path: dir.path().join("config"),
            socket_dir: PathBuf::from("/tmp/db-501"),
            state_dir: dir.path().join("state"),
        };
        let host = HostAlias::parse("mini.tailnet.ts.net").expect("valid host");
        let sock1 = cfg.control_socket_path(&host).expect("sock path");
        let sock2 = cfg.control_socket_path(&host).expect("sock path");
        assert_eq!(sock1, sock2);
        assert!(sock1.as_os_str().as_encoded_bytes().len() < MAX_SOCKET_PATH_BYTES);
    }

    #[test]
    fn rejects_symlink_socket_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        fs::create_dir(&real).expect("create real");
        let link = dir.path().join("link");
        symlink(&real, &link).expect("create symlink");

        let cfg = RuntimeConfig {
            home_dir: dir.path().to_path_buf(),
            ssh_config_path: dir.path().join("config"),
            socket_dir: link,
            state_dir: dir.path().join("state"),
        };
        let err = cfg.ensure_socket_dir().expect_err("must reject symlink");
        assert!(matches!(err, BridgeError::SocketDirUnsafe { .. }));
    }
}

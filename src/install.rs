use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{BridgeError, Result};

const PLUGIN_FILES: &[&str] = &[
    "plugin.json",
    "mcp_config.json",
    "README.md",
    "LICENSE",
    "CHANGELOG.md",
    "assets/logo.svg",
    "scripts/run-mcp.sh",
    "skills/darwin-bridge/SKILL.md",
    "rules/AGENTS.md",
];

/// Summary of an Antigravity plugin installation.
#[derive(Debug, Clone, Serialize)]
pub struct InstallReport {
    pub target_dir: String,
    pub binary_path: String,
    pub copied_files: Vec<String>,
}

/// Copies the Antigravity plugin bundle and compiled `darwin-bridge` binary into `target_dir`.
pub fn install_plugin(
    source_root: &Path,
    target_dir: &Path,
    binary_path: &Path,
) -> Result<InstallReport> {
    if !source_root.join("plugin.json").exists() {
        return Err(BridgeError::InvalidArgument(format!(
            "source directory does not contain plugin.json: {}",
            source_root.display()
        )));
    }
    if !binary_path.exists() {
        return Err(BridgeError::InvalidArgument(format!(
            "binary not found: {}",
            binary_path.display()
        )));
    }

    fs::create_dir_all(target_dir)?;
    let mut copied_files = Vec::new();

    for rel in PLUGIN_FILES {
        let src = source_root.join(rel);
        if !src.exists() {
            return Err(BridgeError::InvalidArgument(format!(
                "missing required plugin file: {}",
                src.display()
            )));
        }
        let dst = target_dir.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &dst)?;
        if rel.ends_with(".sh") {
            fs::set_permissions(&dst, fs::Permissions::from_mode(0o755))?;
        }
        copied_files.push((*rel).to_string());
    }

    let bin_dir = target_dir.join("bin");
    fs::create_dir_all(&bin_dir)?;
    let target_bin = bin_dir.join("darwin-bridge");
    fs::copy(binary_path, &target_bin)?;
    fs::set_permissions(&target_bin, fs::Permissions::from_mode(0o755))?;
    copied_files.push("bin/darwin-bridge".into());

    Ok(InstallReport {
        target_dir: target_dir.display().to_string(),
        binary_path: target_bin.display().to_string(),
        copied_files,
    })
}

/// Returns the default Antigravity global plugin install path (`~/.gemini/config/plugins/darwin-bridge`).
pub fn default_install_dir(home_dir: &Path) -> PathBuf {
    home_dir
        .join(".gemini")
        .join("config")
        .join("plugins")
        .join("darwin-bridge")
}

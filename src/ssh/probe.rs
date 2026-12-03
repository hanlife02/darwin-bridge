use std::collections::BTreeMap;

use serde::Serialize;

use crate::error::{BridgeError, Result};
use crate::ssh::host::HostAlias;
use crate::ssh::transport::{ExecOptions, SshTransport};

const PROBE_SCRIPT: &str = concat!(
    "export PATH=\"/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH\"; ",
    "printf '__DB_UNAME_S__\\n'; uname -s; ",
    "printf '__DB_UNAME_M__\\n'; uname -m; ",
    "printf '__DB_HOSTNAME__\\n'; hostname; ",
    "printf '__DB_SW_VERS__\\n'; sw_vers 2>/dev/null || true; ",
    "printf '__DB_SYSCTL__\\n'; ",
    "if command -v sysctl >/dev/null 2>&1; then ",
    "sysctl -n hw.ncpu 2>/dev/null || true; ",
    "sysctl -n hw.memsize 2>/dev/null || true; ",
    "sysctl -n machdep.cpu.brand_string 2>/dev/null || true; ",
    "fi; ",
    "printf '__DB_HOME__\\n'; printf '%s\\n' \"$HOME\"; ",
    "printf '__DB_SHELL__\\n'; printf '%s\\n' \"${SHELL:-}\"; ",
    "printf '__DB_UPTIME__\\n'; uptime; ",
    "printf '__DB_DF__\\n'; df -h / | tail -n 1; ",
    "printf '__DB_TOOLS__\\n'; ",
    "for t in brew git rg xcodebuild cargo rustc node python3 agy tmux; do ",
    "if p=$(command -v \"$t\" 2>/dev/null); then printf '%s=%s\\n' \"$t\" \"$p\"; fi; ",
    "done"
);

/// Structured system and developer environment facts from a remote host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostProbeInfo {
    pub host: String,
    pub os: String,
    pub is_darwin: bool,
    pub arch: String,
    pub hostname: String,
    pub product_name: Option<String>,
    pub product_version: Option<String>,
    pub build_version: Option<String>,
    pub cpu_count: Option<u32>,
    pub memory_bytes: Option<u64>,
    pub cpu_brand: Option<String>,
    pub home_dir: Option<String>,
    pub shell: Option<String>,
    pub uptime: Option<String>,
    pub disk_root: Option<String>,
    pub tools: BTreeMap<String, String>,
    pub control_master_active: bool,
}

/// Probes a remote host over SSH in a single round-trip.
pub fn probe_host(
    transport: &SshTransport,
    host: &HostAlias,
    timeout_secs: u64,
) -> Result<HostProbeInfo> {
    let out = transport.run_remote(
        host,
        PROBE_SCRIPT,
        ExecOptions {
            timeout_secs,
            connect_timeout_secs: timeout_secs.min(15),
            ..ExecOptions::default()
        },
    )?;

    if out.exit_code != 0 {
        let msg = if out.stderr.trim().is_empty() {
            format!("remote probe exited with code {}", out.exit_code)
        } else {
            out.stderr.trim().to_string()
        };
        return Err(BridgeError::SshExecution {
            host: host.to_string(),
            message: msg,
        });
    }

    let mut info = parse_probe_output(host.as_str(), &out.stdout);
    info.control_master_active = transport.is_control_master_active(host);
    Ok(info)
}

/// Parses the delimited probe output produced by `PROBE_SCRIPT`.
pub fn parse_probe_output(host: &str, raw: &str) -> HostProbeInfo {
    let mut sections: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut current_section = "";

    for line in raw.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.starts_with("__DB_") && trimmed.ends_with("__") {
            current_section = trimmed;
            sections.entry(current_section).or_default();
        } else if !current_section.is_empty() {
            sections.entry(current_section).or_default().push(trimmed);
        }
    }

    let first_non_empty = |key: &str| -> Option<String> {
        sections
            .get(key)?
            .iter()
            .map(|s| s.trim())
            .find(|s| !s.is_empty())
            .map(ToString::to_string)
    };

    let os = first_non_empty("__DB_UNAME_S__").unwrap_or_else(|| "unknown".into());
    let arch = first_non_empty("__DB_UNAME_M__").unwrap_or_else(|| "unknown".into());
    let hostname = first_non_empty("__DB_HOSTNAME__").unwrap_or_else(|| host.into());

    let mut product_name = None;
    let mut product_version = None;
    let mut build_version = None;
    if let Some(lines) = sections.get("__DB_SW_VERS__") {
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let val = v.trim().to_string();
                match k.trim() {
                    "ProductName" => product_name = Some(val),
                    "ProductVersion" => product_version = Some(val),
                    "BuildVersion" => build_version = Some(val),
                    _ => {}
                }
            }
        }
    }

    let mut cpu_count = None;
    let mut memory_bytes = None;
    let mut cpu_brand = None;
    if let Some(lines) = sections.get("__DB_SYSCTL__") {
        let non_empty: Vec<&str> = lines
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(ncpu) = non_empty.first() {
            cpu_count = ncpu.parse::<u32>().ok();
        }
        if let Some(mem) = non_empty.get(1) {
            memory_bytes = mem.parse::<u64>().ok();
        }
        if let Some(brand) = non_empty.get(2) {
            cpu_brand = Some((*brand).to_string());
        }
    }

    let mut tools = BTreeMap::new();
    if let Some(lines) = sections.get("__DB_TOOLS__") {
        for line in lines {
            if let Some((name, path)) = line.split_once('=') {
                let name = name.trim();
                let path = path.trim();
                if !name.is_empty() && !path.is_empty() {
                    tools.insert(name.to_string(), path.to_string());
                }
            }
        }
    }

    HostProbeInfo {
        host: host.to_string(),
        is_darwin: os.eq_ignore_ascii_case("Darwin"),
        os,
        arch,
        hostname,
        product_name,
        product_version,
        build_version,
        cpu_count,
        memory_bytes,
        cpu_brand,
        home_dir: first_non_empty("__DB_HOME__"),
        shell: first_non_empty("__DB_SHELL__"),
        uptime: first_non_empty("__DB_UPTIME__"),
        disk_root: first_non_empty("__DB_DF__"),
        tools,
        control_master_active: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_darwin_arm64_probe_output() {
        let raw = "\
__DB_UNAME_S__
Darwin
__DB_UNAME_M__
arm64
__DB_HOSTNAME__
mac-mini.local
__DB_SW_VERS__
ProductName:\t\tmacOS
ProductVersion:\t\t15.3.1
BuildVersion:\t\t24D70
__DB_SYSCTL__
10
34359738368
Apple M4
__DB_HOME__
/Users/ethan
__DB_SHELL__
/bin/zsh
__DB_UPTIME__
15:30  up 4 days,  2:10, 1 user, load averages: 1.42 1.38 1.29
__DB_DF__
/dev/disk3s1s1   460Gi   18Gi   310Gi     6%    /
__DB_TOOLS__
brew=/opt/homebrew/bin/brew
git=/usr/bin/git
cargo=/Users/ethan/.cargo/bin/cargo
";
        let info = parse_probe_output("mini", raw);
        assert!(info.is_darwin);
        assert_eq!(info.arch, "arm64");
        assert_eq!(info.product_name.as_deref(), Some("macOS"));
        assert_eq!(info.product_version.as_deref(), Some("15.3.1"));
        assert_eq!(info.cpu_count, Some(10));
        assert_eq!(info.memory_bytes, Some(34_359_738_368));
        assert_eq!(info.cpu_brand.as_deref(), Some("Apple M4"));
        assert_eq!(
            info.tools.get("brew").map(String::as_str),
            Some("/opt/homebrew/bin/brew")
        );
    }

    #[test]
    fn parses_linux_probe_output_cleanly() {
        let raw = "\
__DB_UNAME_S__
Linux
__DB_UNAME_M__
x86_64
__DB_HOSTNAME__
devbox
__DB_SW_VERS__
__DB_SYSCTL__
__DB_HOME__
/home/ethan
__DB_SHELL__
/bin/bash
__DB_UPTIME__
up 1 day
__DB_DF__
/dev/sda1 100G 20G 80G 20% /
__DB_TOOLS__
git=/usr/bin/git
";
        let info = parse_probe_output("devbox", raw);
        assert!(!info.is_darwin);
        assert_eq!(info.os, "Linux");
        assert_eq!(info.product_name, None);
        assert_eq!(info.cpu_count, None);
    }
}

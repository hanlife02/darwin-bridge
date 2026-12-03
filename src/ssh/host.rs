use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{BridgeError, Result};

/// Default macOS developer PATH prepended to non-interactive SSH commands so Homebrew,
/// Cargo, and user local tools are found on Apple Silicon and Intel Macs.
pub const MACOS_DEFAULT_PATH: &str =
    "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// Validated SSH host alias (never starts with `-`, preventing option injection).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HostAlias(String);

impl HostAlias {
    /// Parses and validates an SSH host alias.
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 253 || trimmed.starts_with('-') {
            return Err(BridgeError::InvalidHost(raw.to_string()));
        }
        let valid = trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'@' | b'-'));
        if !valid {
            return Err(BridgeError::InvalidHost(raw.to_string()));
        }
        Ok(Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for HostAlias {
    type Error = BridgeError;

    fn try_from(value: String) -> Result<Self> {
        Self::parse(&value)
    }
}

impl From<HostAlias> for String {
    fn from(value: HostAlias) -> Self {
        value.0
    }
}

impl fmt::Display for HostAlias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Validated remote background job identifier (`[a-z0-9_-]{1,48}`), safe for path joining.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct JobId(String);

impl JobId {
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 48 {
            return Err(BridgeError::InvalidJobId(raw.to_string()));
        }
        let valid = trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'));
        if !valid {
            return Err(BridgeError::InvalidJobId(raw.to_string()));
        }
        Ok(Self(trimmed.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for JobId {
    type Error = BridgeError;

    fn try_from(value: String) -> Result<Self> {
        Self::parse(&value)
    }
}

impl From<JobId> for String {
    fn from(value: JobId) -> Self {
        value.0
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Quotes a string safely for POSIX `/bin/sh` using single quotes.
pub fn posix_shell_quote(input: &str) -> Result<String> {
    if input.contains('\0') {
        return Err(BridgeError::InvalidArgument(
            "argument must not contain NUL bytes".into(),
        ));
    }
    let mut quoted = String::with_capacity(input.len() + 2);
    quoted.push('\'');
    for ch in input.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    Ok(quoted)
}

/// Validates a POSIX shell environment variable name.
pub fn validate_env_key(key: &str) -> Result<()> {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return Err(BridgeError::InvalidArgument(
            "environment variable name cannot be empty".into(),
        ));
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return Err(BridgeError::InvalidArgument(format!(
            "invalid environment variable name '{key}'"
        )));
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(BridgeError::InvalidArgument(format!(
            "invalid environment variable name '{key}'"
        )));
    }
    Ok(())
}

/// Wraps a remote command with macOS PATH defaults, optional `cwd`, optional `env`,
/// and optional login shell invocation (`/bin/zsh -l -c`).
pub fn build_remote_script(
    command: &str,
    cwd: Option<&str>,
    env: &BTreeMap<String, String>,
    login_shell: bool,
) -> Result<String> {
    if command.trim().is_empty() {
        return Err(BridgeError::InvalidArgument(
            "remote command cannot be empty".into(),
        ));
    }
    if command.contains('\0') {
        return Err(BridgeError::InvalidArgument(
            "remote command must not contain NUL bytes".into(),
        ));
    }

    let mut script = String::from(
        "export PATH=\"/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH\"; ",
    );

    if let Some(dir) = cwd {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            script.push_str("cd -- ");
            script.push_str(&posix_shell_quote(trimmed)?);
            script.push_str(" && ");
        }
    }

    for (key, value) in env {
        validate_env_key(key)?;
        script.push_str("export ");
        script.push_str(key);
        script.push('=');
        script.push_str(&posix_shell_quote(value)?);
        script.push_str("; ");
    }

    if login_shell {
        script.push_str("exec \"${SHELL:-/bin/zsh}\" -l -c ");
        script.push_str(&posix_shell_quote(command)?);
    } else {
        script.push_str(command);
    }

    Ok(script)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_alias_rejects_option_injection_and_spaces() {
        assert!(HostAlias::parse("mini").is_ok());
        assert!(HostAlias::parse("ethan@100.64.0.2").is_ok());
        assert!(HostAlias::parse("mac-studio.local").is_ok());
        assert!(HostAlias::parse("-oProxyCommand=id").is_err());
        assert!(HostAlias::parse("").is_err());
        assert!(HostAlias::parse("mini host").is_err());
        assert!(HostAlias::parse("mini;id").is_err());
    }

    #[test]
    fn job_id_rejects_traversal() {
        assert!(JobId::parse("build-01_test").is_ok());
        assert!(JobId::parse("../etc").is_err());
        assert!(JobId::parse("UpperCase").is_err());
        assert!(JobId::parse("").is_err());
    }

    #[test]
    fn posix_shell_quote_escapes_single_quotes_and_rejects_nul() {
        assert_eq!(posix_shell_quote("hello").unwrap(), "'hello'");
        assert_eq!(posix_shell_quote("a'b").unwrap(), "'a'\\''b'");
        assert!(posix_shell_quote("bad\0str").is_err());
    }

    #[test]
    fn build_remote_script_applies_cwd_and_env() {
        let mut env = BTreeMap::new();
        env.insert("RUST_LOG".into(), "debug".into());
        let script = build_remote_script("cargo test", Some("/tmp/my repo"), &env, false).unwrap();
        assert!(script.contains("/opt/homebrew/bin"));
        assert!(script.contains("cd -- '/tmp/my repo' && "));
        assert!(script.contains("export RUST_LOG='debug'; cargo test"));
    }
}

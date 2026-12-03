use std::path::Path;

use serde::Serialize;

use crate::error::{BridgeError, Result};
use crate::ssh::host::{posix_shell_quote, HostAlias};
use crate::ssh::transport::{ExecOptions, SshTransport};

const DEFAULT_READ_MAX_BYTES: usize = 256 * 1024;
const HARD_READ_MAX_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_MAX_ENTRIES: usize = 200;

/// Result of reading a remote file (optionally line-bounded).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadFileResult {
    pub path: String,
    pub content: String,
    pub total_lines: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub truncated: bool,
    pub bytes_read: usize,
}

/// Result of editing a remote file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EditFileResult {
    pub path: String,
    pub replacements: usize,
    pub bytes_before: usize,
    pub bytes_after: usize,
    pub changed: bool,
}

/// Metadata entry for a remote directory listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DirEntry {
    pub name: String,
    pub kind: String,
    pub size: u64,
    pub modified_epoch: i64,
    pub permissions: String,
}

/// Result of listing a remote directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListDirResult {
    pub path: String,
    pub entries: Vec<DirEntry>,
    pub truncated: bool,
}

/// Pure text replacement helper enforcing exact match semantics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOutcome {
    pub updated: String,
    pub replacements: usize,
}

pub fn apply_edit(
    original: &str,
    target: &str,
    replacement: &str,
    replace_all: bool,
) -> Result<EditOutcome> {
    if target.is_empty() {
        return Err(BridgeError::InvalidArgument(
            "edit target string cannot be empty".into(),
        ));
    }
    let count = original.matches(target).count();
    if count == 0 {
        return Err(BridgeError::EditConflict(
            "target text not found in remote file".into(),
        ));
    }
    if count > 1 && !replace_all {
        return Err(BridgeError::EditConflict(format!(
            "target text matched {count} times; provide more surrounding context or set replace_all=true"
        )));
    }
    let updated = if replace_all {
        original.replace(target, replacement)
    } else {
        original.replacen(target, replacement, 1)
    };
    Ok(EditOutcome {
        updated,
        replacements: if replace_all { count } else { 1 },
    })
}

/// Reads a remote UTF-8 text file with optional 1-indexed line bounds.
pub fn read_file(
    transport: &SshTransport,
    host: &HostAlias,
    remote_path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
    max_bytes: Option<usize>,
) -> Result<ReadFileResult> {
    validate_remote_path(remote_path)?;
    let cap = max_bytes
        .unwrap_or(DEFAULT_READ_MAX_BYTES)
        .clamp(1024, HARD_READ_MAX_BYTES);

    let quoted = posix_shell_quote(remote_path)?;
    let script = format!("cat -- {quoted}");
    let out = transport.run_remote(
        host,
        &script,
        ExecOptions {
            max_output_bytes: cap + 1,
            timeout_secs: 30,
            ..ExecOptions::default()
        },
    )?;

    if out.exit_code != 0 {
        return Err(BridgeError::SshExecution {
            host: host.to_string(),
            message: non_empty_err(&out.stderr, out.exit_code),
        });
    }
    if out.stdout.as_bytes().contains(&0) {
        return Err(BridgeError::FileTooLarge(format!(
            "remote file '{remote_path}' appears to be binary (contains NUL bytes)"
        )));
    }
    if out.stdout_truncated && start_line.is_none() && end_line.is_none() {
        return Err(BridgeError::FileTooLarge(format!(
            "remote file '{remote_path}' exceeds {cap} bytes; pass start_line/end_line or increase max_bytes (up to {HARD_READ_MAX_BYTES})"
        )));
    }

    let lines: Vec<&str> = out.stdout.lines().collect();
    let total_lines = lines.len();
    if total_lines == 0 {
        return Ok(ReadFileResult {
            path: remote_path.to_string(),
            content: String::new(),
            total_lines: 0,
            start_line: 0,
            end_line: 0,
            truncated: out.stdout_truncated,
            bytes_read: 0,
        });
    }

    let start = start_line.unwrap_or(1).max(1);
    let end = end_line.unwrap_or(total_lines).min(total_lines);
    if start > total_lines || start > end {
        return Ok(ReadFileResult {
            path: remote_path.to_string(),
            content: String::new(),
            total_lines,
            start_line: start,
            end_line: end,
            truncated: out.stdout_truncated,
            bytes_read: 0,
        });
    }

    let sliced = lines[start - 1..end].join("\n");
    let bytes_read = sliced.len();
    Ok(ReadFileResult {
        path: remote_path.to_string(),
        content: sliced,
        total_lines,
        start_line: start,
        end_line: end,
        truncated: out.stdout_truncated,
        bytes_read,
    })
}

/// Writes or appends UTF-8 text to a remote file atomically (for overwrite) or directly (for append).
pub fn write_file(
    transport: &SshTransport,
    host: &HostAlias,
    remote_path: &str,
    content: &str,
    create_parents: bool,
    append: bool,
) -> Result<usize> {
    validate_remote_path(remote_path)?;
    let quoted_target = posix_shell_quote(remote_path)?;
    let parent = Path::new(remote_path)
        .parent()
        .and_then(|p| p.to_str())
        .filter(|p| !p.is_empty())
        .unwrap_or(".");
    let quoted_parent = posix_shell_quote(parent)?;

    let mkdir_prefix = if create_parents {
        format!("mkdir -p -- {quoted_parent} && ")
    } else {
        String::new()
    };

    let script = if append {
        format!("{mkdir_prefix}cat >> {quoted_target}")
    } else {
        format!(
            "{mkdir_prefix}tmp=$(mktemp {quoted_parent}/.darwin-bridge.XXXXXX) || exit 1; \
             if cat > \"$tmp\"; then mv -f -- \"$tmp\" {quoted_target}; \
             else status=$?; rm -f -- \"$tmp\"; exit \"$status\"; fi"
        )
    };

    let out = transport.run_remote(
        host,
        &script,
        ExecOptions {
            timeout_secs: 60,
            stdin_bytes: Some(content.as_bytes().to_vec()),
            ..ExecOptions::default()
        },
    )?;

    if out.exit_code != 0 {
        return Err(BridgeError::SshExecution {
            host: host.to_string(),
            message: non_empty_err(&out.stderr, out.exit_code),
        });
    }

    Ok(content.len())
}

/// Atomically replaces `target` text with `replacement` inside a remote file.
pub fn edit_file(
    transport: &SshTransport,
    host: &HostAlias,
    remote_path: &str,
    target: &str,
    replacement: &str,
    replace_all: bool,
) -> Result<EditFileResult> {
    validate_remote_path(remote_path)?;
    let quoted = posix_shell_quote(remote_path)?;
    let read_out = transport.run_remote(
        host,
        &format!("cat -- {quoted}"),
        ExecOptions {
            max_output_bytes: HARD_READ_MAX_BYTES + 1,
            timeout_secs: 30,
            ..ExecOptions::default()
        },
    )?;
    if read_out.exit_code != 0 {
        return Err(BridgeError::SshExecution {
            host: host.to_string(),
            message: non_empty_err(&read_out.stderr, read_out.exit_code),
        });
    }
    if read_out.stdout_truncated {
        return Err(BridgeError::FileTooLarge(format!(
            "remote file '{remote_path}' exceeds edit limit ({HARD_READ_MAX_BYTES} bytes)"
        )));
    }
    if read_out.stdout.as_bytes().contains(&0) {
        return Err(BridgeError::EditConflict(format!(
            "remote file '{remote_path}' appears to be binary"
        )));
    }

    let bytes_before = read_out.stdout.len();
    let outcome = apply_edit(&read_out.stdout, target, replacement, replace_all)?;
    let changed = outcome.updated != read_out.stdout;
    if changed {
        write_file(transport, host, remote_path, &outcome.updated, false, false)?;
    }
    Ok(EditFileResult {
        path: remote_path.to_string(),
        replacements: outcome.replacements,
        bytes_before,
        bytes_after: outcome.updated.len(),
        changed,
    })
}

/// Lists entries in a remote directory using BSD `stat` (with GNU `stat` fallback).
pub fn list_dir(
    transport: &SshTransport,
    host: &HostAlias,
    remote_path: &str,
    include_hidden: bool,
    max_entries: Option<usize>,
) -> Result<ListDirResult> {
    validate_remote_path(remote_path)?;
    let cap = max_entries.unwrap_or(DEFAULT_MAX_ENTRIES).clamp(1, 2000);
    let quoted = posix_shell_quote(remote_path)?;
    let ls_flag = if include_hidden { "-1A" } else { "-1" };
    let script = format!(
        "cd -- {quoted} || exit 1; \
         for name in $(LC_ALL=C ls {ls_flag}); do \
           if /usr/bin/stat -f '%HT\t%z\t%m\t%Sp\t%N' -- \"$name\" 2>/dev/null; then :; \
           elif stat -c '%F\t%s\t%Y\t%A\t%n' -- \"$name\" 2>/dev/null; then :; \
           else printf 'Unknown\t0\t0\t----------\t%s\\n' \"$name\"; fi; \
         done"
    );

    let out = transport.run_remote(host, &script, ExecOptions::default())?;
    if out.exit_code != 0 {
        return Err(BridgeError::SshExecution {
            host: host.to_string(),
            message: non_empty_err(&out.stderr, out.exit_code),
        });
    }

    let (entries, truncated) = parse_dir_entries(&out.stdout, cap);
    Ok(ListDirResult {
        path: remote_path.to_string(),
        entries,
        truncated,
    })
}

/// Parses tab-separated BSD/GNU `stat` lines into `DirEntry` values.
pub fn parse_dir_entries(raw: &str, max_entries: usize) -> (Vec<DirEntry>, bool) {
    let mut entries = Vec::new();
    let mut truncated = false;
    for line in raw.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.splitn(5, '\t').collect();
        if parts.len() < 5 {
            continue;
        }
        if entries.len() >= max_entries {
            truncated = true;
            break;
        }
        let raw_kind = parts[0].to_ascii_lowercase();
        let kind = if raw_kind.contains("directory") {
            "dir"
        } else if raw_kind.contains("symbolic") {
            "symlink"
        } else if raw_kind.contains("regular") {
            "file"
        } else {
            "other"
        }
        .to_string();

        let size = parts[1].trim().parse::<u64>().unwrap_or(0);
        let modified_epoch = parts[2].trim().parse::<i64>().unwrap_or(0);
        let permissions = parts[3].trim().to_string();
        let name = parts[4].to_string();

        entries.push(DirEntry {
            name,
            kind,
            size,
            modified_epoch,
            permissions,
        });
    }
    (entries, truncated)
}

/// Searches for file paths under `remote_dir`, pruning noisy build/VCS directories.
pub fn find_files(
    transport: &SshTransport,
    host: &HostAlias,
    remote_dir: &str,
    pattern: Option<&str>,
    max_depth: Option<u32>,
    max_results: Option<usize>,
) -> Result<Vec<String>> {
    validate_remote_path(remote_dir)?;
    let quoted_dir = posix_shell_quote(remote_dir)?;
    let depth_clause = max_depth
        .map(|d| format!("-maxdepth {d} "))
        .unwrap_or_default();
    let name_clause = match pattern.map(str::trim).filter(|p| !p.is_empty()) {
        Some(pat) => format!("-iname {} ", posix_shell_quote(pat)?),
        None => String::new(),
    };
    let limit = max_results.unwrap_or(DEFAULT_MAX_ENTRIES).clamp(1, 2000);

    let script = format!(
        "find {quoted_dir} {depth_clause}\\( -name .git -o -name node_modules -o -name target -o -name .DS_Store \\) -prune -o {name_clause}-print | head -n {limit}"
    );
    let out = transport.run_remote(host, &script, ExecOptions::default())?;
    if out.exit_code != 0 {
        return Err(BridgeError::SshExecution {
            host: host.to_string(),
            message: non_empty_err(&out.stderr, out.exit_code),
        });
    }
    Ok(out
        .stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect())
}

/// Searches file contents under `remote_dir` using `rg` (or BSD `grep -rnE` fallback).
pub fn grep_files(
    transport: &SshTransport,
    host: &HostAlias,
    remote_dir: &str,
    pattern: &str,
    glob: Option<&str>,
    case_sensitive: bool,
    max_results: Option<usize>,
) -> Result<Vec<String>> {
    validate_remote_path(remote_dir)?;
    if pattern.is_empty() {
        return Err(BridgeError::InvalidArgument(
            "grep pattern cannot be empty".into(),
        ));
    }
    let quoted_dir = posix_shell_quote(remote_dir)?;
    let quoted_pat = posix_shell_quote(pattern)?;
    let limit = max_results.unwrap_or(DEFAULT_MAX_ENTRIES).clamp(1, 2000);

    let rg_case = if case_sensitive { "" } else { "-i " };
    let grep_case = if case_sensitive { "" } else { "-i " };
    let rg_glob = match glob.map(str::trim).filter(|g| !g.is_empty()) {
        Some(g) => format!("-g {} ", posix_shell_quote(g)?),
        None => String::new(),
    };
    let grep_include = match glob.map(str::trim).filter(|g| !g.is_empty()) {
        Some(g) => format!("--include={} ", posix_shell_quote(g)?),
        None => String::new(),
    };

    let script = format!(
        "export PATH=\"/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:$HOME/.cargo/bin:$PATH\"; \
         if command -v rg >/dev/null 2>&1; then \
           rg --no-heading --line-number --color=never {rg_case}{rg_glob}-e {quoted_pat} -- {quoted_dir} | head -n {limit}; \
         else \
           grep -rnE {grep_case}{grep_include}--exclude-dir=.git --exclude-dir=node_modules --exclude-dir=target -e {quoted_pat} -- {quoted_dir} | head -n {limit}; \
         fi"
    );

    let out = transport.run_remote(host, &script, ExecOptions::default())?;
    // `rg` and `grep` return exit code 1 when zero matches are found.
    if out.exit_code != 0 && out.exit_code != 1 {
        return Err(BridgeError::SshExecution {
            host: host.to_string(),
            message: non_empty_err(&out.stderr, out.exit_code),
        });
    }
    Ok(out
        .stdout
        .lines()
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect())
}

fn validate_remote_path(path: &str) -> Result<()> {
    if path.trim().is_empty() {
        return Err(BridgeError::InvalidArgument(
            "remote path cannot be empty".into(),
        ));
    }
    if path.contains('\0') {
        return Err(BridgeError::InvalidArgument(
            "remote path must not contain NUL bytes".into(),
        ));
    }
    Ok(())
}

fn non_empty_err(stderr: &str, code: i32) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        format!("remote command exited with code {code}")
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_edit_enforces_exact_match_rules() {
        let ok = apply_edit("hello world", "world", "darwin", false).unwrap();
        assert_eq!(ok.updated, "hello darwin");
        assert_eq!(ok.replacements, 1);

        let missing = apply_edit("hello world", "missing", "x", false).unwrap_err();
        assert!(matches!(missing, BridgeError::EditConflict(_)));

        let ambiguous = apply_edit("foo bar foo", "foo", "baz", false).unwrap_err();
        assert!(matches!(ambiguous, BridgeError::EditConflict(_)));

        let all = apply_edit("foo bar foo", "foo", "baz", true).unwrap();
        assert_eq!(all.updated, "baz bar baz");
        assert_eq!(all.replacements, 2);
    }

    #[test]
    fn parse_dir_entries_handles_bsd_stat_output() {
        let raw = "Directory\t128\t1733200000\tdrwxr-xr-x\tsrc\nRegular File\t4096\t1733200100\t-rw-r--r--\tCargo.toml\n";
        let (entries, truncated) = parse_dir_entries(raw, 10);
        assert!(!truncated);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].kind, "dir");
        assert_eq!(entries[0].name, "src");
        assert_eq!(entries[1].kind, "file");
        assert_eq!(entries[1].size, 4096);
    }
}

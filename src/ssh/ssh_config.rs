use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::Result;
use crate::ssh::host::HostAlias;

const MAX_INCLUDE_DEPTH: usize = 8;

/// Resolved SSH host configuration entry parsed from `~/.ssh/config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SshHostEntry {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_files: Vec<String>,
    pub proxy_jump: Option<String>,
    pub forward_agent: Option<bool>,
    pub source_file: String,
}

#[derive(Debug, Clone)]
struct HostBlock {
    patterns: Vec<String>,
    source_file: String,
    hostname: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    identity_files: Vec<String>,
    proxy_jump: Option<String>,
    forward_agent: Option<bool>,
}

impl HostBlock {
    fn new(patterns: Vec<String>, source_file: &Path) -> Self {
        Self {
            patterns,
            source_file: source_file.display().to_string(),
            hostname: None,
            user: None,
            port: None,
            identity_files: Vec::new(),
            proxy_jump: None,
            forward_agent: None,
        }
    }
}

/// Parses an OpenSSH client config file (and its `Include` directives) and resolves
/// concrete host entries using OpenSSH's first-match-wins semantics.
pub fn parse_ssh_config(path: &Path) -> Result<Vec<SshHostEntry>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let ssh_base = path.parent().unwrap_or_else(|| Path::new("/"));
    let mut visited = BTreeSet::new();
    let mut blocks = Vec::new();
    parse_file_recursive(path, ssh_base, 0, &mut visited, &mut blocks)?;

    let mut concrete_aliases = Vec::new();
    let mut seen_aliases = BTreeSet::new();
    for block in &blocks {
        for pat in &block.patterns {
            if is_concrete_alias(pat) && seen_aliases.insert(pat.clone()) {
                concrete_aliases.push((pat.clone(), block.source_file.clone()));
            }
        }
    }

    let mut entries = Vec::with_capacity(concrete_aliases.len());
    for (alias, primary_source) in concrete_aliases {
        let mut entry = SshHostEntry {
            alias: alias.clone(),
            hostname: None,
            user: None,
            port: None,
            identity_files: Vec::new(),
            proxy_jump: None,
            forward_agent: None,
            source_file: primary_source,
        };

        for block in &blocks {
            if patterns_match(&block.patterns, &alias) {
                if entry.hostname.is_none() {
                    entry.hostname = block.hostname.clone();
                }
                if entry.user.is_none() {
                    entry.user = block.user.clone();
                }
                if entry.port.is_none() {
                    entry.port = block.port;
                }
                if entry.proxy_jump.is_none() {
                    entry.proxy_jump = block.proxy_jump.clone();
                }
                if entry.forward_agent.is_none() {
                    entry.forward_agent = block.forward_agent;
                }
                for identity in &block.identity_files {
                    if !entry.identity_files.contains(identity) {
                        entry.identity_files.push(identity.clone());
                    }
                }
            }
        }

        entries.push(entry);
    }

    Ok(entries)
}

fn parse_file_recursive(
    path: &Path,
    ssh_base: &Path,
    depth: usize,
    visited: &mut BTreeSet<PathBuf>,
    blocks: &mut Vec<HostBlock>,
) -> Result<()> {
    if depth >= MAX_INCLUDE_DEPTH || !path.exists() {
        return Ok(());
    }
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canonical) {
        return Ok(());
    }

    let content = fs::read_to_string(path)?;
    let mut current: Option<HostBlock> = None;

    for raw_line in content.lines() {
        let stripped = strip_comment(raw_line).trim();
        if stripped.is_empty() {
            continue;
        }
        let Some((key, rest)) = split_directive(stripped) else {
            continue;
        };
        let key_lower = key.to_ascii_lowercase();

        if key_lower == "match" {
            // `Match` blocks are conditional; flush current `Host` block and skip until next `Host`.
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            continue;
        }

        if key_lower == "host" {
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            let patterns = split_args(rest);
            if !patterns.is_empty() {
                current = Some(HostBlock::new(patterns, path));
            }
            continue;
        }

        if key_lower == "include" {
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            for pattern in split_args(rest) {
                for target in expand_include_paths(&pattern, ssh_base)? {
                    parse_file_recursive(&target, ssh_base, depth + 1, visited, blocks)?;
                }
            }
            continue;
        }

        let block = current.get_or_insert_with(|| HostBlock::new(vec!["*".into()], path));
        let value = unquote(rest.trim());
        match key_lower.as_str() {
            "hostname" => {
                if block.hostname.is_none() && !value.is_empty() {
                    block.hostname = Some(value);
                }
            }
            "user" => {
                if block.user.is_none() && !value.is_empty() {
                    block.user = Some(value);
                }
            }
            "port" => {
                if block.port.is_none() {
                    if let Ok(port) = value.parse::<u16>() {
                        block.port = Some(port);
                    }
                }
            }
            "identityfile" => {
                if !value.is_empty() {
                    block.identity_files.push(value);
                }
            }
            "proxyjump" => {
                if block.proxy_jump.is_none() && !value.is_empty() {
                    block.proxy_jump = Some(value);
                }
            }
            "forwardagent" => {
                if block.forward_agent.is_none() {
                    block.forward_agent = parse_yes_no(&value);
                }
            }
            _ => {}
        }
    }

    if let Some(block) = current {
        blocks.push(block);
    }

    Ok(())
}

fn expand_include_paths(pattern: &str, ssh_base: &Path) -> Result<Vec<PathBuf>> {
    let expanded = if let Some(rest) = pattern.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| ssh_base.parent().unwrap_or(ssh_base).to_path_buf());
        home.join(rest)
    } else {
        let candidate = PathBuf::from(pattern);
        if candidate.is_absolute() {
            candidate
        } else {
            ssh_base.join(candidate)
        }
    };

    let Some(file_name) = expanded.file_name().and_then(|n| n.to_str()) else {
        return Ok(Vec::new());
    };
    if !file_name.contains('*') && !file_name.contains('?') {
        return Ok(if expanded.exists() {
            vec![expanded]
        } else {
            Vec::new()
        });
    }

    let Some(parent) = expanded.parent() else {
        return Ok(Vec::new());
    };
    if !parent.is_dir() {
        return Ok(Vec::new());
    }

    let mut matches = Vec::new();
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if wildcard_match(file_name, name) {
                    matches.push(path);
                }
            }
        }
    }
    matches.sort();
    Ok(matches)
}

fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (idx, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn split_directive(line: &str) -> Option<(&str, &str)> {
    let mut split_at = None;
    for (idx, ch) in line.char_indices() {
        if ch.is_whitespace() || ch == '=' {
            split_at = Some((idx, ch.len_utf8()));
            break;
        }
    }
    let (idx, sep_len) = split_at?;
    let key = &line[..idx];
    let rest = line[idx + sep_len..].trim_start_matches([' ', '\t', '=']);
    if key.is_empty() || rest.is_empty() {
        return None;
    }
    Some((key, rest))
}

fn split_args(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut in_quotes = false;
    for ch in input.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !buf.is_empty() {
                    out.push(std::mem::take(&mut buf));
                }
            }
            c => buf.push(c),
        }
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    out
}

fn unquote(value: &str) -> String {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

fn parse_yes_no(val: &str) -> Option<bool> {
    match val.to_ascii_lowercase().as_str() {
        "yes" | "true" | "1" => Some(true),
        "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

fn is_concrete_alias(pattern: &str) -> bool {
    !pattern.starts_with('!')
        && !pattern.contains('*')
        && !pattern.contains('?')
        && HostAlias::parse(pattern).is_ok()
}

fn patterns_match(patterns: &[String], alias: &str) -> bool {
    let mut matched_positive = false;
    for pattern in patterns {
        if let Some(neg) = pattern.strip_prefix('!') {
            if wildcard_match(neg, alias) {
                return false;
            }
        } else if wildcard_match(pattern, alias) {
            matched_positive = true;
        }
    }
    matched_positive
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    wildcard_match_slice(&p, &t)
}

fn wildcard_match_slice(pattern: &[char], text: &[char]) -> bool {
    match (pattern.first(), text.first()) {
        (None, None) => true,
        (Some('*'), _) => {
            wildcard_match_slice(&pattern[1..], text)
                || (!text.is_empty() && wildcard_match_slice(pattern, &text[1..]))
        }
        (Some('?'), Some(_)) => wildcard_match_slice(&pattern[1..], &text[1..]),
        (Some(pc), Some(tc)) if pc == tc => wildcard_match_slice(&pattern[1..], &text[1..]),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hosts_wildcards_first_match_wins_and_includes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let conf_d = dir.path().join("conf.d");
        fs::create_dir_all(&conf_d).expect("conf.d");

        fs::write(
            conf_d.join("work.conf"),
            r#"
Host studio
    HostName=100.64.0.9
    User=ethan
    Port 2222
    ProxyJump bastion
"#,
        )
        .expect("write include");

        let main_cfg = dir.path().join("config");
        fs::write(
            &main_cfg,
            r#"
Include conf.d/*.conf

Host mini mini.local
    HostName 192.168.1.50
    User hanlife02
    IdentityFile ~/.ssh/id_ed25519

Host *.local
    ForwardAgent yes

Host *
    User fallback_user
    Port 22
    ForwardAgent no
    IdentityFile ~/.ssh/default_key
"#,
        )
        .expect("write config");

        let entries = parse_ssh_config(&main_cfg).expect("parse");
        let aliases: Vec<&str> = entries.iter().map(|e| e.alias.as_str()).collect();
        assert_eq!(aliases, vec!["studio", "mini", "mini.local"]);

        let studio = &entries[0];
        assert_eq!(studio.hostname.as_deref(), Some("100.64.0.9"));
        assert_eq!(studio.user.as_deref(), Some("ethan"));
        assert_eq!(studio.port, Some(2222));
        assert_eq!(studio.proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(studio.forward_agent, Some(false));

        let mini = &entries[1];
        assert_eq!(mini.user.as_deref(), Some("hanlife02"));
        assert_eq!(mini.port, Some(22));
        assert_eq!(mini.forward_agent, Some(false));

        let mini_local = &entries[2];
        assert_eq!(mini_local.forward_agent, Some(true));
    }
}

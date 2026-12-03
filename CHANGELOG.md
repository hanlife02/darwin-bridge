# Changelog

All notable changes to `darwin-bridge` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-03

### Added
- Initial release of `darwin-bridge`, a Rust-powered Antigravity plugin and MCP server for remote macOS (`Darwin`) hosts over SSH.
- Pure Rust `~/.ssh/config` parser supporting `Include` directives, wildcard inheritance, and first-match-wins host resolution.
- OpenSSH `ControlMaster` connection multiplexing with short macOS-safe socket paths (`/tmp/db-<uid>/h-<16hex>.sock`).
- 14 MCP tools (`darwin_list_hosts`, `darwin_host_info`, `darwin_disconnect`, `darwin_exec`, `darwin_read_file`, `darwin_write_file`, `darwin_edit_file`, `darwin_list_dir`, `darwin_find_files`, `darwin_grep`, `darwin_upload`, `darwin_download`, `darwin_tunnel`, `darwin_bg_job`).
- CLI subcommands (`serve`, `hosts`, `doctor`, `exec`, `disconnect`, `install-plugin`) and SemVer release script `scripts/bump-version.sh`.
- Antigravity plugin bundle (`plugin.json`, `mcp_config.json`, `skills/darwin-bridge/SKILL.md`, `rules/AGENTS.md`, `assets/logo.svg`).

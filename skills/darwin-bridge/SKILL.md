---
name: darwin-bridge
description: >-
  Connect Antigravity to remote macOS (Darwin) hosts over multiplexed SSH.
  Use whenever connecting to, inspecting, running commands on, editing files on,
  forwarding ports from, or managing background jobs on a remote Mac (such as `mini`),
  especially when Antigravity's built-in SSH Host fails with `UNSUPPORTED_HOST: Darwin (Linux is required)`.
---

# Darwin Bridge (Remote macOS over SSH)

Antigravity's built-in Remote SSH Host only supports 64-bit Linux targets (`glibc >= 2.26`) and fails on macOS targets with `UNSUPPORTED_HOST: Darwin (Linux is required)`.
`darwin-bridge` bypasses that limitation by operating remote macOS (`Darwin`) machines directly over OpenSSH `ControlMaster` using your existing `~/.ssh/config`.

## Core Workflow

1. **Discover configured hosts**:
   Call `darwin_list_hosts` to list concrete aliases from `~/.ssh/config` (with `HostName`, `User`, `Port`, `ProxyJump`, and active `ControlMaster` status).
2. **Probe a remote Mac**:
   Call `darwin_host_info` with `host` (for example `"mini"`). This verifies connectivity in a single round-trip and returns `os` (`Darwin`), `arch` (`arm64` / `x86_64`), macOS version (`sw_vers`), CPU/memory, disk space, `$HOME`, and available developer tools (`brew`, `git`, `rg`, `cargo`, `rustc`, `xcodebuild`, `node`, `python3`, `agy`, `tmux`).
3. **Explore & read code cleanly**:
   - Use `darwin_list_dir` to inspect directories.
   - Use `darwin_find_files` to find paths (auto-prunes `.git`, `node_modules`, `target`).
   - Use `darwin_grep` to search remote code (`rg` with BSD `grep` fallback).
   - Use `darwin_read_file` with `start_line` / `end_line` for bounded reads.
4. **Modify files safely**:
   - Use `darwin_edit_file` for exact target replacement (fails safely if target is missing or ambiguous unless `replace_all: true`).
   - Use `darwin_write_file` for atomic file creation/overwrite (writes temp file in parent directory and renames).
5. **Run commands, transfers, tunnels, and background jobs**:
   - Use `darwin_exec` for remote commands (automatically prepends Homebrew `/opt/homebrew/bin` and `$HOME/.cargo/bin` to `PATH`).
   - Use `darwin_upload` / `darwin_download` for `scp` transfers over the multiplexed SSH connection.
   - Use `darwin_tunnel` (`action: "open" | "list" | "close"`) for persistent local port forwarding (`-L`) to remote macOS services.
   - Use `darwin_bg_job` (`action: "start" | "status" | "logs" | "stop" | "list"`) for long-running remote tasks whose logs live under `~/.cache/darwin-bridge/jobs/<job_id>/`.
   - Use `darwin_disconnect` to close a host's `ControlMaster` socket (or all sockets with `all: true`).

## Troubleshooting

- **Host key verification failed**: `darwin-bridge` enforces `BatchMode=yes` and strict host key checking. Ask the user to run `ssh <host>` once in their local terminal to accept the host fingerprint (or add key auth).
- **Permission denied**: Verify SSH keys / `ssh-agent` / `~/.ssh/config` `IdentityFile` for the host alias.
- **Command not found on Apple Silicon**: Pass `login_shell: true` to `darwin_exec` if a tool depends on `~/.zshrc` or `~/.zprofile` initialization (such as `nvm`, `pyenv`, or `conda`).

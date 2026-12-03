# darwin-bridge

Rust-powered **Antigravity Plugin & MCP Server** for connecting to and operating remote **macOS (`Darwin`)** hosts over multiplexed OpenSSH.

---

## Why `darwin-bridge`?

Antigravity's built-in Remote SSH Host currently only supports 64-bit Linux (`glibc >= 2.26`) targets and rejects macOS hosts with:

```text
UNSUPPORTED_HOST: The SSH host isn't supported. Antigravity needs a Linux host on x64 or arm64 with glibc 2.26 or newer.
mini reported: unsupported operating system: Darwin (Linux is required).
```

`darwin-bridge` solves this cleanly without modifying Antigravity binaries:
- Packages a standard Antigravity plugin (`plugin.json`, `mcp_config.json`, `skills/darwin-bridge/SKILL.md`, `rules/AGENTS.md`) backed by a single `#![forbid(unsafe_code)]` Rust binary.
- Reuses your existing `~/.ssh/config` (including `Include` directives, `ProxyJump`, `IdentityFile`, `ssh-agent`, and macOS Keychain).
- Maintains persistent OpenSSH `ControlMaster` connections using short macOS-safe UNIX socket paths (`/tmp/db-<uid>/h-<hash>.sock`, always `< 100` bytes).
- Automatically prepends Apple Silicon / Intel macOS developer paths (`/opt/homebrew/bin`, `/usr/local/bin`, `$HOME/.cargo/bin`) on remote execution.

---

## Installation

### Prerequisites
- Rust toolchain (`1.80+`)
- OpenSSH client (`ssh`, `scp`)
- Key-based SSH access to your remote Mac (run `ssh mini` once interactively to trust the host key)

### Build & Install into Antigravity

```bash
cargo build --release
./target/release/darwin-bridge install-plugin
agy plugin validate --strict ~/.gemini/config/plugins/darwin-bridge
```

This installs the plugin bundle and compiled binary into `~/.gemini/config/plugins/darwin-bridge/`.

---

## MCP Tools (14)

| Tool | Description |
| :--- | :--- |
| `darwin_list_hosts` | Parse `~/.ssh/config` (with `Include` & wildcard inheritance) and report active `ControlMaster` state |
| `darwin_host_info` | Single round-trip probe (`uname`, `sw_vers`, `sysctl`, `df`, `$HOME`, `brew`/`git`/`rg`/`cargo`/`xcodebuild`) |
| `darwin_disconnect` | Close one or all `ControlMaster` sockets |
| `darwin_exec` | Run non-interactive commands on the remote Mac with optional `cwd`, `env`, `timeout_secs`, `login_shell` |
| `darwin_read_file` | Bounded UTF-8 file read with optional `start_line` / `end_line` |
| `darwin_write_file` | Atomic create/overwrite (via temp file + `mv`) or append |
| `darwin_edit_file` | Exact-match target replacement (fails safely on 0 or >1 matches unless `replace_all=true`) |
| `darwin_list_dir` | Directory listing using BSD `stat` with GNU fallback |
| `darwin_find_files` | `find` wrapper pruning `.git`, `node_modules`, `target`, `.DS_Store` |
| `darwin_grep` | Remote content search via `rg` (or BSD `grep -rnE` fallback) |
| `darwin_upload` | Upload files/directories via multiplexed `scp` |
| `darwin_download` | Download files/directories via multiplexed `scp` |
| `darwin_tunnel` | Open, list, or close persistent local `-L` SSH port forwards |
| `darwin_bg_job` | Start, check status, tail logs, stop, or list detached remote background jobs |

---

## CLI Usage

```bash
darwin-bridge hosts [--json]
darwin-bridge doctor mini
darwin-bridge exec mini --cwd ~/code -- cargo test
darwin-bridge disconnect mini
darwin-bridge disconnect --all
darwin-bridge serve
darwin-bridge install-plugin
```

---

## Version Management

Versions are kept synchronized across `Cargo.toml`, `plugin.json`, and `CHANGELOG.md` and enforced by `cargo test --test version_sync`.

To bump SemVer and optionally create an annotated Git tag:

```bash
./scripts/bump-version.sh patch        # or minor | major | X.Y.Z
./scripts/bump-version.sh minor --tag
```

---

## License

[MIT](./LICENSE) © 2026 hanlife02

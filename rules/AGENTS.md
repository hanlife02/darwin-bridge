# Darwin Bridge Rules

When the user asks to connect to, inspect, run commands on, read or edit files on, transfer files with, or open tunnels to a remote macOS (`Darwin`) machine over SSH (for example `mini` or any Mac mini / Mac Studio / MacBook SSH host):

1. Do not rely on Antigravity's built-in Linux-only Remote SSH Host; use the `darwin-bridge` MCP tools (`darwin_list_hosts`, `darwin_host_info`, `darwin_exec`, `darwin_read_file`, `darwin_write_file`, `darwin_edit_file`, `darwin_list_dir`, `darwin_find_files`, `darwin_grep`, `darwin_upload`, `darwin_download`, `darwin_tunnel`, `darwin_bg_job`, `darwin_disconnect`).
2. Start by checking `darwin_list_hosts` or `darwin_host_info` when a host alias or environment is not yet verified.
3. Prefer `darwin_read_file` / `darwin_edit_file` / `darwin_find_files` / `darwin_grep` over shell pipelines for reading, searching, and modifying remote files.

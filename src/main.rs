#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process;

use clap::{Parser, Subcommand};

use darwin_bridge::config::RuntimeConfig;
use darwin_bridge::install::{default_install_dir, install_plugin};
use darwin_bridge::mcp::server::serve_stdio;
use darwin_bridge::ssh::host::{build_remote_script, HostAlias};
use darwin_bridge::ssh::probe::probe_host;
use darwin_bridge::ssh::ssh_config::parse_ssh_config;
use darwin_bridge::ssh::transport::{ExecOptions, SshTransport};

#[derive(Parser)]
#[command(
    name = "darwin-bridge",
    version,
    about = "Antigravity plugin and MCP server for remote macOS (Darwin) hosts over SSH"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the MCP stdio server (invoked automatically by Antigravity).
    Serve,

    /// List SSH hosts parsed from ~/.ssh/config.
    Hosts {
        #[arg(long)]
        json: bool,
    },

    /// Probe a remote macOS host over SSH and verify connectivity.
    Doctor {
        host: String,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 20)]
        timeout: u64,
    },

    /// Execute a command on a remote macOS host over multiplexed SSH.
    Exec {
        host: String,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long, default_value_t = 60)]
        timeout: u64,
        #[arg(long)]
        login: bool,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        cmd: Vec<String>,
    },

    /// Disconnect one or all OpenSSH ControlMaster sockets.
    Disconnect {
        host: Option<String>,
        #[arg(long)]
        all: bool,
    },

    /// Install darwin-bridge into ~/.gemini/config/plugins/darwin-bridge.
    InstallPlugin {
        #[arg(long)]
        source: Option<PathBuf>,
        #[arg(long)]
        target: Option<PathBuf>,
    },
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        process::exit(1);
    }
}

fn run() -> darwin_bridge::Result<()> {
    let cli = Cli::parse();
    let config = RuntimeConfig::from_env()?;

    match cli.command {
        Commands::Serve => serve_stdio(config),
        Commands::Hosts { json } => {
            let transport = SshTransport::new(config.clone());
            let entries = parse_ssh_config(&config.ssh_config_path)?;
            if json {
                let enriched: Vec<serde_json::Value> = entries
                    .into_iter()
                    .map(|e| {
                        let active = HostAlias::parse(&e.alias)
                            .map(|h| transport.is_control_master_active(&h))
                            .unwrap_or(false);
                        serde_json::json!({
                            "alias": e.alias,
                            "hostname": e.hostname,
                            "user": e.user,
                            "port": e.port,
                            "proxy_jump": e.proxy_jump,
                            "source_file": e.source_file,
                            "control_master_active": active,
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&enriched)?);
            } else if entries.is_empty() {
                println!(
                    "No concrete SSH hosts found in {}",
                    config.ssh_config_path.display()
                );
            } else {
                for entry in entries {
                    let active = HostAlias::parse(&entry.alias)
                        .map(|h| transport.is_control_master_active(&h))
                        .unwrap_or(false);
                    let marker = if active { "active" } else { "idle" };
                    println!(
                        "{:<20} {:<24} user={:<12} port={:<5} [{}]",
                        entry.alias,
                        entry.hostname.as_deref().unwrap_or("-"),
                        entry.user.as_deref().unwrap_or("-"),
                        entry.port.unwrap_or(22),
                        marker
                    );
                }
            }
            Ok(())
        }
        Commands::Doctor {
            host,
            json,
            timeout,
        } => {
            let transport = SshTransport::new(config);
            let alias = HostAlias::parse(&host)?;
            let info = probe_host(&transport, &alias, timeout)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                println!("Host:      {} ({})", info.host, info.hostname);
                println!("OS/Arch:   {} / {}", info.os, info.arch);
                if let (Some(name), Some(ver)) = (&info.product_name, &info.product_version) {
                    println!("macOS:     {name} {ver}");
                }
                if let Some(brand) = &info.cpu_brand {
                    println!("CPU:       {brand} ({} cores)", info.cpu_count.unwrap_or(0));
                }
                if let Some(home) = &info.home_dir {
                    println!("Home:      {home}");
                }
                println!(
                    "Tools:     {}",
                    info.tools.keys().cloned().collect::<Vec<_>>().join(", ")
                );
                println!(
                    "Multiplex: {}",
                    if info.control_master_active {
                        "active"
                    } else {
                        "inactive"
                    }
                );
            }
            Ok(())
        }
        Commands::Exec {
            host,
            cwd,
            timeout,
            login,
            cmd,
        } => {
            let transport = SshTransport::new(config);
            let alias = HostAlias::parse(&host)?;
            let joined = cmd.join(" ");
            let script = build_remote_script(&joined, cwd.as_deref(), &BTreeMap::new(), login)?;
            let out = transport.run_remote(
                &alias,
                &script,
                ExecOptions {
                    timeout_secs: timeout,
                    ..ExecOptions::default()
                },
            )?;
            if !out.stdout.is_empty() {
                print!("{}", out.stdout);
            }
            if !out.stderr.is_empty() {
                eprint!("{}", out.stderr);
            }
            if out.exit_code != 0 {
                process::exit(out.exit_code);
            }
            Ok(())
        }
        Commands::Disconnect { host, all } => {
            let transport = SshTransport::new(config);
            if all {
                let closed = transport.disconnect_all()?;
                println!("Closed {} socket(s)", closed.len());
                return Ok(());
            }
            let Some(raw) = host else {
                return Err(darwin_bridge::BridgeError::InvalidArgument(
                    "pass <host> or --all".into(),
                ));
            };
            let alias = HostAlias::parse(&raw)?;
            let closed = transport.disconnect(&alias)?;
            println!(
                "{}: {}",
                alias,
                if closed { "disconnected" } else { "not active" }
            );
            Ok(())
        }
        Commands::InstallPlugin { source, target } => {
            let source_root = match source {
                Some(p) => p,
                None => std::env::current_dir()?,
            };
            let target_dir = target.unwrap_or_else(|| default_install_dir(&config.home_dir));
            let binary_path = std::env::current_exe()?;
            let report = install_plugin(&source_root, &target_dir, &binary_path)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
    }
}

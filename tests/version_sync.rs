use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use serde_json::Value;

fn root_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn cargo_plugin_and_changelog_versions_match() {
    let root = root_dir();
    let cargo_version = env!("CARGO_PKG_VERSION");

    let plugin_raw = fs::read_to_string(root.join("plugin.json")).expect("read plugin.json");
    let plugin_json: Value = serde_json::from_str(&plugin_raw).expect("parse plugin.json");
    assert_eq!(
        plugin_json["version"].as_str(),
        Some(cargo_version),
        "plugin.json version must match Cargo.toml"
    );

    let changelog = fs::read_to_string(root.join("CHANGELOG.md")).expect("read CHANGELOG.md");
    let expected_heading = format!("## [{cargo_version}]");
    let top_release = changelog
        .lines()
        .find(|line| line.starts_with("## ["))
        .expect("CHANGELOG.md must contain a release heading");
    assert!(
        top_release.starts_with(&expected_heading),
        "top CHANGELOG heading '{top_release}' must start with '{expected_heading}'"
    );
}

#[test]
fn plugin_bundle_files_and_mcp_config_are_valid() {
    let root = root_dir();

    let mcp_raw = fs::read_to_string(root.join("mcp_config.json")).expect("read mcp_config.json");
    let mcp_json: Value = serde_json::from_str(&mcp_raw).expect("parse mcp_config.json");
    let command = mcp_json["mcpServers"]["darwin-bridge"]["command"]
        .as_str()
        .expect("mcpServers.darwin-bridge.command must exist");
    assert_eq!(command, "/bin/sh");
    let arg0 = mcp_json["mcpServers"]["darwin-bridge"]["args"][0]
        .as_str()
        .expect("mcpServers.darwin-bridge.args[0] must exist");
    assert_eq!(arg0, "${PLUGIN_ROOT}/scripts/run-mcp.sh");

    let runner = root.join("scripts/run-mcp.sh");
    assert!(runner.exists(), "scripts/run-mcp.sh must exist");
    let mode = fs::metadata(&runner)
        .expect("stat run-mcp.sh")
        .permissions()
        .mode();
    assert_ne!(mode & 0o111, 0, "scripts/run-mcp.sh must be executable");

    for rel in [
        "assets/logo.svg",
        "skills/darwin-bridge/SKILL.md",
        "rules/AGENTS.md",
        "LICENSE",
    ] {
        assert!(root.join(rel).exists(), "missing required file: {rel}");
    }
}

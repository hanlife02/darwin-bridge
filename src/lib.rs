#![forbid(unsafe_code)]

//! Rust Antigravity plugin and MCP server for connecting to remote macOS (`Darwin`)
//! hosts over multiplexed OpenSSH.

pub mod config;
pub mod error;
pub mod install;
pub mod mcp;
pub mod ssh;

pub use error::{BridgeError, Result};

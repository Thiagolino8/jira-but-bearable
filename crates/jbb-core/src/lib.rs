//! Jira for the people doing the work: the REST client, ADF ⇄ Markdown, the local cache and the
//! everyday lists. Shared by the desktop app (`jbb`) and the MCP server (`jbb-mcp`).

pub mod adf;
pub mod board;
pub mod capture;
pub mod config;
pub mod corrections;
pub mod edit;
pub mod github;
pub mod inbox;
pub mod ipc;
pub mod issue_text;
pub mod jira;
pub mod model;
mod process;
pub mod settings;
pub mod state_db;
pub mod store;
pub mod t3;
pub mod themes;
pub mod time;
pub mod views;

/// Fixtures for tests, here and in the crates on top (feature `test-support`).
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

pub use config::Config;
pub use jira::{Client, Error, FieldIds};
pub use model::*;
pub use state_db::StateDb;
pub use store::Store;

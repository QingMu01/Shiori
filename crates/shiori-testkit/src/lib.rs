//! Shared, test-only infrastructure for Shiori integration tests.
//!
//! The crate is intentionally independent of the product crates (`shiori-core`,
//! `shiori-cli`, `shiori-mcp`); it only knows the API client and process
//! boundaries. Domain fixtures remain in each test suite.

pub mod assert;
pub mod bins;
pub mod cli;
pub mod env;
pub mod process;
pub mod tools;
pub mod wait;
pub mod workspace;

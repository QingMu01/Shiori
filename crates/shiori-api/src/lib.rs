//! Shiori Core API contract types and synchronous NDJSON client.
//!
//! The wire contract is defined in `docs/contracts/core-api.md`. This crate
//! contains only protocol types, validation-free DTOs and the client
//! transport; domain policy, storage and database access stay in
//! `shiori-core`.

pub mod client;
pub mod error;
pub mod methods;
pub mod model;
pub mod protocol;

pub use client::{
    ApiClient, Channel, ClientError, TCP_CONNECT_TIMEOUT, read_admin_token_file,
    read_tcp_descriptor, tcp_descriptor_path,
};
pub use error::{ApiError, ErrorCode};
pub use methods::*;
pub use model::*;
pub use protocol::*;

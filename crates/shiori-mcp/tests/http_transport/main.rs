#[path = "../common/mod.rs"]
mod common;
use base64::Engine as _;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::{
    Fixture, McpClient, VisualStub, analyze_visual, clear_mcp_env, configure_visual_provider,
    grid_frame_structure, insert_job_row, issue_session, large_noise_png, sibling_bin,
};
use serde_json::{Value, json};
use shiori_api::{
    ApiClient, AssetGetRequest, AssetsGetParams, CapabilityTier, IssueSessionParams,
    IssueSessionResult, PrincipalKind, PrincipalRef, RevokeSessionParams, SessionListParams,
    SessionQuota, SetTierParams,
};

mod auto_session;
mod autostart;
mod protocol;
mod request_security;
mod resources;
mod server_state;
mod startup;
mod support;
mod tools;

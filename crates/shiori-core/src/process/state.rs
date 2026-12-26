//! Process-wide Core state shared by connection threads.

use std::path::PathBuf;
use std::sync::Arc;

use shiori_api::{
    API_VERSION, AdminServerInfo, AssetClass, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES,
    PROTOCOL_VERSION, PreviewKind, ServerInfo,
};

use crate::library::Library;
use crate::process::quota::QuotaTracker;
use crate::process::shutdown::Shutdown;
use crate::storage::db::Database;

pub struct CoreState {
    pub library: Library,
    pub db: Database,
    pub runtime_dir: PathBuf,
    pub admin_token: String,
    pub started_at: String,
    pub shutdown: Arc<Shutdown>,
    pub quota: QuotaTracker,
    pub data_listen: Option<String>,
    pub admin_listen: Option<String>,
}

impl CoreState {
    pub fn library_id(&self) -> &str {
        self.library.library_id()
    }

    pub fn server_info(&self) -> Result<ServerInfo, shiori_api::ApiError> {
        let (derived_paused, index_generation, event_seq) = {
            let conn = self.db.lock();
            let paused = crate::storage::store::get_setting(&conn, "derived_paused")?
                .map(|value| value == "true")
                .unwrap_or(false);
            let generation = crate::storage::store::get_setting(&conn, "index_generation")?
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);
            let latest_db = crate::storage::db::map_db(
                "event latest seq",
                conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |row| {
                    row.get::<_, i64>(0)
                }),
            )?
            .max(0) as u64;
            let latest_setting = crate::storage::store::get_setting(&conn, "event_latest_seq")?
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);
            (paused, generation, latest_db.max(latest_setting))
        };
        Ok(ServerInfo {
            protocol_version: PROTOCOL_VERSION.to_string(),
            api_version: API_VERSION.to_string(),
            server_version: env!("CARGO_PKG_VERSION").to_string(),
            library_id: self.library.library_id().to_string(),
            library_schema_version: self.library.schema_version(),
            started_at: self.started_at.clone(),
            pid: Some(std::process::id()),
            event_seq: Some(event_seq),
            index_generation,
            derived_paused,
            supported_asset_classes: vec![
                AssetClass::StaticImage,
                AssetClass::FrameSequence,
                AssetClass::Document,
                AssetClass::TimedMedia,
                AssetClass::Model,
                AssetClass::Bundle,
                AssetClass::Opaque,
            ],
            supported_preview_kinds: vec![
                PreviewKind::Frame,
                PreviewKind::ContactSheet,
                PreviewKind::Filmstrip,
                PreviewKind::SlotOverlay,
            ],
            max_request_bytes: MAX_REQUEST_BYTES as u64,
            max_response_bytes: MAX_RESPONSE_BYTES as u64,
        })
    }

    pub fn tenant_id(&self) -> Result<Option<String>, shiori_api::ApiError> {
        let conn = self.db.lock();
        crate::library::tenant::read_tenant_id(&conn)
    }

    pub fn admin_server_info(&self) -> Result<AdminServerInfo, shiori_api::ApiError> {
        Ok(AdminServerInfo {
            server: self.server_info()?,
            runtime_dir: self.runtime_dir.to_string_lossy().into_owned(),
            library_path: self.library.root().to_string_lossy().into_owned(),
            tenant_id: self.tenant_id()?,
            data_listen: self.data_listen.clone(),
            admin_listen: self.admin_listen.clone(),
        })
    }
}

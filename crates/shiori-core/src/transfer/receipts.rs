//! `transfer_receipts`: append-only export / import / finalize receipts.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{ApiError, TransferReceiptView};

// ---------------------------------------------------------------------------
// Receipt storage
// ---------------------------------------------------------------------------
pub(super) struct ReceiptRow {
    pub(super) transfer_id: String,
    direction: String,
    pub(super) peer_library_id: String,
    pub(super) asset_id: String,
    pub(super) source_version_id: Option<String>,
    pub(super) metadata_revision: Option<u64>,
    pub(super) package_digest: Option<String>,
    pub(super) state: String,
    detail_json: String,
    pub(super) created_at: String,
    updated_at: String,
}

impl ReceiptRow {
    pub(super) fn detail_value(&self) -> Value {
        serde_json::from_str(&self.detail_json).unwrap_or_else(|_| json!({}))
    }

    pub(super) fn view(&self) -> TransferReceiptView {
        TransferReceiptView {
            transfer_id: self.transfer_id.clone(),
            direction: self.direction.clone(),
            peer_library_id: self.peer_library_id.clone(),
            asset_id: self.asset_id.clone(),
            source_version_id: self.source_version_id.clone(),
            metadata_revision: self.metadata_revision,
            package_digest: self.package_digest.clone(),
            state: self.state.clone(),
            detail: self.detail_value(),
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
        }
    }
}

const RECEIPT_COLUMNS: &str = "transfer_id, direction, peer_library_id, asset_id, \
source_version_id, metadata_revision, package_digest, state, detail_json, created_at, updated_at";

fn receipt_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReceiptRow> {
    Ok(ReceiptRow {
        transfer_id: row.get(0)?,
        direction: row.get(1)?,
        peer_library_id: row.get(2)?,
        asset_id: row.get(3)?,
        source_version_id: row.get(4)?,
        metadata_revision: row
            .get::<_, Option<i64>>(5)?
            .map(|value| value.max(0) as u64),
        package_digest: row.get(6)?,
        state: row.get(7)?,
        detail_json: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

pub(super) fn load_receipt(
    conn: &Connection,
    transfer_id: &str,
    direction: &str,
) -> Result<Option<ReceiptRow>, ApiError> {
    let sql = format!(
        "SELECT {RECEIPT_COLUMNS} FROM transfer_receipts
         WHERE transfer_id = ?1 AND direction = ?2"
    );
    crate::storage::db::map_db(
        "transfer receipt lookup",
        conn.query_row(&sql, params![transfer_id, direction], receipt_from_row)
            .optional(),
    )
}

pub(super) fn latest_receipt_for_asset(
    conn: &Connection,
    asset_id: &str,
    direction: &str,
) -> Result<Option<ReceiptRow>, ApiError> {
    let sql = format!(
        "SELECT {RECEIPT_COLUMNS} FROM transfer_receipts
         WHERE asset_id = ?1 AND direction = ?2
         ORDER BY updated_at DESC, transfer_id DESC LIMIT 1"
    );
    crate::storage::db::map_db(
        "transfer receipt asset lookup",
        conn.query_row(&sql, params![asset_id, direction], receipt_from_row)
            .optional(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_receipt(
    conn: &Connection,
    transfer_id: &str,
    direction: &str,
    peer_library_id: &str,
    asset_id: &str,
    source_version_id: Option<&str>,
    metadata_revision: Option<u64>,
    package_digest: Option<&str>,
    state: &str,
    detail: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let detail_json = serde_json::to_string(detail)
        .map_err(|error| crate::storage::db::internal_error("transfer detail encode", error))?;
    crate::storage::db::map_db(
        "transfer receipt insert",
        conn.execute(
            "INSERT INTO transfer_receipts(
                transfer_id, direction, peer_library_id, asset_id, source_version_id,
                metadata_revision, package_digest, state, detail_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            params![
                transfer_id,
                direction,
                peer_library_id,
                asset_id,
                source_version_id,
                metadata_revision.map(|value| value as i64),
                package_digest,
                state,
                detail_json,
                now_text,
            ],
        ),
    )
    .map(|_| ())
}

pub(super) fn update_receipt_state(
    conn: &Connection,
    transfer_id: &str,
    direction: &str,
    state: &str,
    detail: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let detail_json = serde_json::to_string(detail)
        .map_err(|error| crate::storage::db::internal_error("transfer detail encode", error))?;
    crate::storage::db::map_db(
        "transfer receipt update",
        conn.execute(
            "UPDATE transfer_receipts
             SET state = ?1, detail_json = ?2, updated_at = ?3
             WHERE transfer_id = ?4 AND direction = ?5",
            params![state, detail_json, now_text, transfer_id, direction],
        ),
    )?;
    Ok(())
}

//! Resolving a version's timed tracks with lazy re-probe outside database locks.

use std::fs;
use std::path::PathBuf;

use shiori_api::{ApiError, AssetClass, ContentParseState, ErrorCode, FileRole, TimedTrackView};

use super::StoredMediaFrame;
use super::geometry::{
    invalid_media_error, no_video_frames_error, no_video_track_error, tool_missing_error,
};
use super::probe::run_probe_frames;
use super::tracks::{
    load_media_frames, load_timed_tracks, replace_media_frames_tx, resolve_video_track,
};
use crate::assets::{self, VersionRow};
use crate::content::tools::{self, MediaTools};
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

// ---------------------------------------------------------------------------
// Resolution with lazy re-probe (outside database locks)
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub struct ResolvedTimedTrack {
    pub track: TimedTrackView,
    pub frames: Vec<StoredMediaFrame>,
    pub tools: MediaTools,
    pub format_id: String,
}

pub(crate) fn timed_temp_dir(state: &CoreState) -> PathBuf {
    state.library.root().join("tmp").join("content")
}

pub fn primary_blob_path(
    state: &CoreState,
    version: &VersionRow,
) -> Result<(PathBuf, String), ApiError> {
    let primary = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let path = crate::storage::blob::blob_path(state.library.root(), &primary.blob_sha256);
    Ok((path, primary.blob_sha256.clone()))
}

/// Ensures the version profile/tracks are derived and returns a video track
/// with its frame table. Probing runs outside database locks; derived results
/// are persisted in a short transaction.
pub fn resolve_timed_track(
    state: &CoreState,
    asset_id: &str,
    version: &VersionRow,
    track_id: Option<&str>,
) -> Result<ResolvedTimedTrack, ApiError> {
    let (asset, version_class) = {
        let conn = state.db.lock();
        let asset = assets::load_asset(&conn, asset_id)?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        let version_class = assets::asset_class_for_version(&conn, version)?;
        (asset, version_class)
    };
    if version_class != AssetClass::TimedMedia {
        return Err(
            ApiError::new(ErrorCode::UnsupportedType, "asset is not timed media")
                .with_detail("reason", "unsupported_asset_class")
                .with_detail("asset_class", assets::asset_class_as_str(version_class)),
        );
    }
    let (stored, _) = crate::content::ensure_profile(state, &asset, version)?;
    let library_root = state.library.root().to_path_buf();
    let tools = tools::probe_media_tools(Some(&library_root));
    match stored.profile.parse_state {
        ContentParseState::ToolMissing | ContentParseState::Unsupported => {
            if !tools.ffprobe_available() {
                return Err(tool_missing_error("ffprobe"));
            }
            return Err(tool_missing_error("ffmpeg"));
        }
        ContentParseState::Failed => {
            return Err(invalid_media_error(
                "media probe failed; timed preview is unavailable",
            ));
        }
        _ => {}
    }
    if !tools.ffmpeg_available() {
        return Err(tool_missing_error("ffmpeg"));
    }
    let tracks = {
        let conn = state.db.lock();
        load_timed_tracks(&conn, &version.version_id)?
    };
    if tracks.is_empty() {
        if !tools.ffprobe_available() {
            return Err(tool_missing_error("ffprobe"));
        }
        return Err(no_video_track_error());
    }
    let track = resolve_video_track(&tracks, track_id)?.clone();
    let mut frames = {
        let conn = state.db.lock();
        load_media_frames(&conn, &version.version_id, &track.track_id)?
    };
    if frames.is_empty() {
        if !tools.ffprobe_available() {
            return Err(tool_missing_error("ffprobe"));
        }
        let (blob_path, _) = primary_blob_path(state, version)?;
        if fs::symlink_metadata(&blob_path).is_err() {
            return Err(ApiError::new(ErrorCode::Internal, "source blob is missing"));
        }
        let temp_dir = timed_temp_dir(state);
        let (probed, _warnings) =
            run_probe_frames(&blob_path, &track, &tools, &temp_dir).map_err(|failure| {
                if let Some(tool) = failure.tool_missing {
                    tool_missing_error(&tool)
                } else {
                    invalid_media_error(failure.message)
                }
            })?;
        if probed.is_empty() {
            return Err(no_video_frames_error());
        }
        let now_text = now_rfc3339();
        {
            let mut conn = state.db.lock();
            let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
            replace_media_frames_tx(
                &tx,
                &version.version_id,
                &track.track_id,
                &probed,
                &now_text,
            )?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
        }
        frames = probed;
    }
    Ok(ResolvedTimedTrack {
        track,
        frames,
        tools,
        format_id: stored.profile.format_id,
    })
}

/// Probes tracks/frames for a timed version without requiring an existing
/// profile row (used by export and save-as preflight outside transactions).
pub fn probe_version_timed_tracks(
    state: &CoreState,
    asset: &assets::AssetRow,
    version: &VersionRow,
    track_id: Option<&str>,
) -> Result<ResolvedTimedTrack, ApiError> {
    resolve_timed_track(state, &asset.asset_id, version, track_id)
}

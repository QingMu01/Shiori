//! Timed media engine: ffprobe/ffmpeg controlled probing and frame extraction,
//! sampling plans, timed previews, audition clips and subtitle extraction
//! (contract §8.53–§8.55).
//!
//! `geometry`, `sampling` and `media_timing` are pure; `probe`, `tracks` and
//! `resolution` talk to the external tools and the database; `preview` and
//! `audition` render derived outputs; `media_index` runs the checkpointed index
//! job (subtitles, storyboard frames, waveforms). This file holds the
//! extractor/processor identities, the shared row types and the re-exports
//! other modules use.

mod audition;
mod geometry;
pub mod media_index;
mod media_timing;
mod preview;
mod probe;
mod resolution;
mod sampling;
mod tracks;

use serde::{Deserialize, Serialize};
use shiori_api::Rational;

use crate::preview::media::DecodedPixels;

pub use self::audition::{
    audio_input_start_ms, extract_audio_wav, extract_embedded_subtitle, map_plan_to_mapped_targets,
    tool_refs_json,
};
pub(crate) use self::audition::{audition, content_timeline};
pub use self::geometry::{
    ensure_timed_decode_budget, extract_source_frame, invalid_media_error,
    logical_display_dimensions, no_video_frames_error, no_video_track_error, normalize_rotation,
    output_canvas_size, rotate_rgba, stream_frames_for_indices, stream_frames_for_mapping,
    update_media_frame_digests,
};
pub use self::media_timing::{
    TimedFrameIndex, media_frame_at_time, media_frame_ranges_sorted, media_frame_time_range,
    sort_media_frames,
};
pub(crate) use self::preview::previews_timed;
pub use self::preview::render_cached_timed_manifest;
pub(crate) use self::resolution::timed_temp_dir;
pub use self::resolution::{
    ResolvedTimedTrack, primary_blob_path, probe_version_timed_tracks, resolve_timed_track,
};
pub use self::sampling::{
    build_timed_sampling_plan, compute_timed_targets, map_targets_to_frames,
    parse_timed_sampling_spec, reduce_rational,
};
pub(crate) use self::tracks::insert_timed_derived_tx;
pub use self::tracks::{
    default_video_track, load_media_frames, load_timed_tracks, parse_timed_media,
    replace_media_frames_tx, resolve_video_track,
};

pub const MAX_TIMED_TARGETS: u32 = 1024;

pub const MAX_MEDIA_FRAMES_PER_TRACK: usize = 200_000;

pub const MAX_TIMED_TASK_DECODED_BYTES: u64 = 512 * 1024 * 1024;

pub const EXTRACTOR_ID: &str = "shiori-ffmpeg-frame";

pub const EXTRACTOR_VERSION: &str = "1";

pub const TIMED_PREVIEW_PROCESSOR_ID: &str = "shiori-timed-preview";

pub const TIMED_PREVIEW_PROCESSOR_VERSION: &str = "1";

pub const TIMED_EXPORT_PROCESSOR_ID: &str = "shiori-export-timed";

pub const TIMED_EXPORT_PROCESSOR_VERSION: &str = "1";

pub const TIMED_SAVE_AS_PROCESSOR_ID: &str = "shiori-save-as-timed";

pub const TIMED_SAVE_AS_PROCESSOR_VERSION: &str = "1";

pub const MAPPING_POLICY: &str = "display_interval_clamp_edges";

pub const AUDITION_PROCESSOR_ID: &str = "shiori-ffmpeg-audition";

pub const AUDITION_PROCESSOR_VERSION: &str = "1";

pub const SUBTITLE_EXTRACTOR_ID: &str = "shiori-ffmpeg-subtitles";

pub const SUBTITLE_EXTRACTOR_VERSION: &str = "1";

pub(super) const SUBTITLE_EXTRACT_TIMEOUT_MS: u64 = 30_000;

pub(super) const MAX_SUBTITLE_BYTES: u64 = 8 * 1024 * 1024;

pub(super) const AUDIO_EXTRACT_TIMEOUT_MS: u64 = 60_000;

pub(super) const PROBE_TIMEOUT_MS: u64 = 20_000;

pub(super) const FRAME_PROBE_TIMEOUT_MS: u64 = 60_000;

pub(super) const FRAME_EXTRACT_TIMEOUT_MS: u64 = 30_000;

pub(super) const MAX_STREAM_PROBE_BYTES: u64 = 8 * 1024 * 1024;

pub(super) const MAX_FRAME_PROBE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMediaFrame {
    pub track_id: String,
    pub frame_key: String,
    pub decode_index: u32,
    pub source_pts_ticks: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ticks: Option<i64>,
    #[serde(default)]
    pub keyframe: bool,
    #[serde(default)]
    pub sample_roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sar: Option<Rational>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub png_cache_key: Option<String>,
}

impl StoredMediaFrame {
    pub fn sample_roles_json(&self) -> String {
        serde_json::to_string(&self.sample_roles).unwrap_or_else(|_| "[]".to_string())
    }

    pub fn from_sample_roles_json(raw: &str) -> Vec<String> {
        serde_json::from_str(raw).unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct TimedMappedTarget {
    pub index: u32,
    pub frame_key: String,
    pub target_time: Rational,
    pub target_time_ms: f64,
    pub source_frame_key: String,
    pub decode_index: u32,
    pub source_pts_ticks: i64,
    pub source_pts_time_base: Rational,
    pub output_width: u32,
    pub output_height: u32,
    pub logical_display_width: u32,
    pub logical_display_height: u32,
    pub rotation: i32,
    pub sar: Option<Rational>,
}

#[derive(Debug, Clone)]
pub struct ExtractedSourceFrame {
    pub frame: StoredMediaFrame,
    pub pixels: DecodedPixels,
    pub pixel_sha256: String,
}

#[derive(Debug, Clone)]
pub struct ExtractedFrameMeta {
    pub pixel_sha256: String,
    pub width: u32,
    pub height: u32,
}

#[cfg(test)]
mod tests {
    use super::probe::parse_tracks;
    use super::*;
    use serde_json::Value;
    use serde_json::json;
    use shiori_api::ErrorCode;
    use shiori_api::ProcessorRef;
    use shiori_api::TimedSamplingPlan;
    use shiori_api::TimedSamplingSpec;
    use shiori_api::TimedTargetTime;
    use shiori_api::TimedTrackKind;
    use shiori_api::TimedTrackView;

    fn sample_track(time_base: Rational, start_pts: i64) -> TimedTrackView {
        TimedTrackView {
            track_id: "v0".to_string(),
            stream_index: 0,
            kind: TimedTrackKind::Video,
            codec: "h264".to_string(),
            codec_tag: None,
            time_base,
            start_pts,
            duration_pts: None,
            duration_ms: None,
            frame_rate: None,
            width: Some(16),
            height: Some(16),
            sar: None,
            rotation: None,
            display_width: Some(16),
            display_height: Some(16),
            language: None,
            metadata: json!({}),
        }
    }

    fn sample_plan(time_base: Rational, target_time: Rational) -> TimedSamplingPlan {
        TimedSamplingPlan {
            version_id: "version-1".to_string(),
            track_id: "v0".to_string(),
            time_base,
            spec: TimedSamplingSpec {
                track_id: Some("v0".to_string()),
                start_ms: 0,
                end_ms: 1000,
                sample_rate_hz: Rational::new(1, 1),
                playback_fps: None,
            },
            start_ms: 0,
            end_ms: 1000,
            target_count: 1,
            targets: vec![TimedTargetTime {
                index: 0,
                frame_key: "s00".to_string(),
                target_time,
                target_time_ms: target_time.as_f64(),
            }],
            mapping_policy: MAPPING_POLICY.to_string(),
            extractor: ProcessorRef {
                id: EXTRACTOR_ID.to_string(),
                version: EXTRACTOR_VERSION.to_string(),
            },
            tools: Vec::new(),
        }
    }

    fn sample_frame(pts: i64) -> StoredMediaFrame {
        StoredMediaFrame {
            track_id: "v0".to_string(),
            frame_key: "f0000".to_string(),
            decode_index: 0,
            source_pts_ticks: pts,
            duration_ticks: None,
            keyframe: true,
            sample_roles: Vec::new(),
            width: Some(16),
            height: Some(16),
            display_width: Some(16),
            display_height: Some(16),
            rotation: Some(0),
            sar: None,
            pixel_sha256: None,
            png_cache_key: None,
        }
    }

    #[test]
    fn normalize_rotation_accepts_only_quarter_turns() {
        assert_eq!(normalize_rotation(0), 0);
        assert_eq!(normalize_rotation(45), 0);
        assert_eq!(normalize_rotation(89), 0);
        assert_eq!(normalize_rotation(90), 90);
        assert_eq!(normalize_rotation(180), 180);
        assert_eq!(normalize_rotation(270), 270);
        assert_eq!(normalize_rotation(315), 0);
        assert_eq!(normalize_rotation(360), 0);
        assert_eq!(normalize_rotation(-90), 270);
        assert_eq!(normalize_rotation(450), 90);
        assert_eq!(output_canvas_size(16, 8, 45), (16, 8));
        assert_eq!(output_canvas_size(16, 8, 90), (8, 16));
    }

    #[test]
    fn parse_tracks_ignores_attached_pic_and_warns_on_non_quarter_rotation() {
        let streams = json!([
            {
                "index": 0,
                "codec_type": "audio",
                "codec_name": "aac",
                "time_base": "1/1000",
                "start_pts": 0
            },
            {
                "index": 1,
                "codec_type": "video",
                "codec_name": "png",
                "time_base": "1/1000",
                "start_pts": 0,
                "width": 16,
                "height": 16,
                "disposition": {"attached_pic": 1}
            }
        ]);
        let mut warnings = Vec::new();
        let tracks = parse_tracks(&streams, &mut warnings);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].track_id, "a0");
        assert_eq!(tracks[0].kind, TimedTrackKind::Audio);
        assert!(warnings.is_empty());

        let streams = json!([{
            "index": 0,
            "codec_type": "video",
            "codec_name": "h264",
            "time_base": "1/1000",
            "start_pts": 0,
            "width": 16,
            "height": 16,
            "side_data_list": [{"rotation": 45}]
        }]);
        let mut warnings = Vec::new();
        let tracks = parse_tracks(&streams, &mut warnings);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].rotation, Some(0));
        let warning = warnings
            .iter()
            .find(|warning| warning.code == "unsupported_rotation")
            .expect("rotation warning");
        assert_eq!(warning.details["raw_rotation"], json!(45));
        assert_eq!(warning.details["rotation"], json!(0));

        let streams = json!([{
            "index": 0,
            "codec_type": "video",
            "codec_name": "h264",
            "time_base": "1/1000",
            "start_pts": 0,
            "width": 16,
            "height": 16,
            "side_data_list": [{"rotation": 90}]
        }]);
        let mut warnings = Vec::new();
        let tracks = parse_tracks(&streams, &mut warnings);
        assert_eq!(tracks[0].rotation, Some(90));
        assert!(warnings.is_empty());
    }

    #[test]
    fn map_targets_to_frames_checks_timestamp_arithmetic() {
        let time_base = Rational::new(1, u64::MAX);
        let plan = sample_plan(time_base, Rational::new(u64::MAX, 1));
        let track = sample_track(time_base, 0);
        let error = map_targets_to_frames(&plan, &track, &[sample_frame(0)])
            .expect_err("target numerator overflow");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("out_of_range")
        );

        let time_base = Rational::new(u64::MAX, 1);
        let plan = sample_plan(time_base, Rational::new(1, 1));
        let track = sample_track(time_base, i64::MIN);
        let error = map_targets_to_frames(&plan, &track, &[sample_frame(i64::MAX)])
            .expect_err("frame timestamp multiplication overflow");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("invalid_timed_media")
        );
    }

    #[test]
    fn audio_input_start_ms_accounts_for_start_pts_and_time_base() {
        let mut track = sample_track(Rational::new(1, 1000), 1000);
        track.kind = TimedTrackKind::Audio;
        assert_eq!(audio_input_start_ms(&track, 0), 1000);
        assert_eq!(audio_input_start_ms(&track, 750), 1750);
        track.start_pts = -500;
        assert_eq!(audio_input_start_ms(&track, 0), -500);
        assert_eq!(audio_input_start_ms(&track, 750), 250);
        track.time_base = Rational::new(1, 90_000);
        track.start_pts = 45_000;
        assert_eq!(audio_input_start_ms(&track, 250), 750);
    }

    #[test]
    fn frame_index_reuses_sorted_ranges_and_binary_search() {
        let mut track = sample_track(Rational::new(1, 1000), 100);
        track.kind = TimedTrackKind::Video;
        track.duration_ms = None;
        let mut frames = vec![sample_frame(400), sample_frame(100), sample_frame(250)];
        frames[0].frame_key = "f0002".to_string();
        frames[0].decode_index = 2;
        frames[0].duration_ticks = Some(120);
        frames[1].frame_key = "f0000".to_string();
        frames[1].decode_index = 0;
        frames[2].frame_key = "f0001".to_string();
        frames[2].decode_index = 1;
        let index = TimedFrameIndex::new(&track, &frames);
        let ordered_keys: Vec<&str> = index
            .ordered()
            .iter()
            .map(|frame| frame.frame_key.as_str())
            .collect();
        assert_eq!(ordered_keys, vec!["f0000", "f0001", "f0002"]);
        assert_eq!(index.ranges(), &[(0, 150), (150, 300), (300, 420)]);
        assert_eq!(index.range_for(&frames[2]), Some((150, 300)));
        assert_eq!(
            index.at_time(0).map(|f| f.frame_key.as_str()),
            Some("f0000")
        );
        assert_eq!(
            index.at_time(149).map(|f| f.frame_key.as_str()),
            Some("f0000")
        );
        assert_eq!(
            index.at_time(150).map(|f| f.frame_key.as_str()),
            Some("f0001")
        );
        assert_eq!(
            index.at_time(300).map(|f| f.frame_key.as_str()),
            Some("f0002")
        );
        assert_eq!(
            index.at_time(9999).map(|f| f.frame_key.as_str()),
            Some("f0002")
        );
        assert_eq!(index.effective_duration_ms(&track), Some(420));
        assert_eq!(
            media_frame_at_time(&track, &frames, 200).map(|f| f.frame_key.as_str()),
            Some("f0001")
        );
        assert_eq!(
            media_frame_time_range(&track, &frames, &frames[0]),
            (300, 420)
        );
    }

    #[test]
    fn decode_budget_is_bounded() {
        let frame_1080p = 1920u64 * 1080 * 4;
        ensure_timed_decode_budget(12, frame_1080p).expect("12 frames 1080p fit budget");
        let error = ensure_timed_decode_budget(1024, frame_1080p).expect_err("budget exceeded");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("timed_decode_budget_exceeded")
        );
        assert_eq!(
            error.details.get("max_bytes").and_then(Value::as_u64),
            Some(MAX_TIMED_TASK_DECODED_BYTES)
        );
    }
}

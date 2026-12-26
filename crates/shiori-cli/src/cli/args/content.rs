//! Sub-commands for `shiori preview` and `shiori content`.

use std::path::PathBuf;

use clap::Subcommand;

#[derive(Subcommand)]
pub(crate) enum PreviewCommands {
    /// Compute a preview manifest and optionally write its PNG to a local file
    Get {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long, value_name = "frame|contact_sheet|filmstrip|slot_overlay")]
        kind: String,
        #[arg(long)]
        sequence: Option<String>,
        #[arg(long)]
        frame_key: Option<String>,
        /// Frame selection when --frame-key is omitted (representative)
        #[arg(long, value_name = "representative")]
        frame_selector: Option<String>,
        #[arg(long, value_name = "checkerboard|light|dark")]
        background: Option<String>,
        #[arg(long)]
        columns: Option<u32>,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Read a preview (draft or committed) and optionally write its PNG locally
    Read {
        #[arg(long)]
        preview_id: String,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Render a numbered filmstrip or contact sheet from a timed-media sampling plan
    Timed {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        track_id: Option<String>,
        #[arg(long)]
        start_ms: u64,
        #[arg(long)]
        end_ms: u64,
        /// Sample rate numerator (Hz)
        #[arg(long)]
        sample_rate_num: u64,
        /// Sample rate denominator (Hz)
        #[arg(long)]
        sample_rate_den: u64,
        /// Optional playback FPS hint numerator (accepted for symmetry with timed sampling specs)
        #[arg(long)]
        playback_fps_num: Option<u64>,
        /// Optional playback FPS hint denominator
        #[arg(long)]
        playback_fps_den: Option<u64>,
        #[arg(
            long,
            default_value = "filmstrip",
            value_name = "filmstrip|contact_sheet"
        )]
        kind: String,
        #[arg(long)]
        columns: Option<u32>,
        #[arg(long, value_name = "checkerboard|light|dark")]
        background: Option<String>,
        /// Request inline preview bytes in JSON output
        #[arg(long)]
        inline: bool,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Render a numbered model preview for a version
    Model {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        /// 3D orthographic view (repeatable or comma-separated)
        #[arg(
            long = "view",
            value_delimiter = ',',
            value_name = "front|right|back|top"
        )]
        views: Vec<String>,
        #[arg(long, value_name = "NAME")]
        skin: Option<String>,
        #[arg(long, value_name = "NAME")]
        animation: Option<String>,
        #[arg(long, value_name = "NAME")]
        expression: Option<String>,
        /// Spine animation sample time in milliseconds
        #[arg(long = "time-ms", alias = "sample-ms")]
        time_ms: Option<u64>,
        #[arg(long, value_name = "checkerboard|light|dark")]
        background: Option<String>,
        #[arg(long)]
        width: Option<u32>,
        #[arg(long)]
        height: Option<u32>,
        #[arg(long)]
        columns: Option<u32>,
        /// Request inline preview bytes in JSON output
        #[arg(long)]
        inline: bool,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub(crate) enum ContentCommands {
    /// List supported content formats, asset classes and external tool availability
    Formats,
    /// Inspect one asset's content format profile, capability and optional units
    Inspect {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        include_units: bool,
        #[arg(long)]
        units_limit: Option<u32>,
        #[arg(long)]
        units_cursor: Option<String>,
    },
    /// List paginated content units with stable locators
    Units {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Read a character range of one content unit
    ReadUnit {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        unit_id: String,
        #[arg(long)]
        offset: Option<u32>,
        #[arg(long)]
        max_chars: Option<u32>,
    },
    /// Render a controlled content preview (document text, table, subtitles, timeline, archive entries or model summary)
    Preview {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        unit_id: Option<String>,
        #[arg(long)]
        page: Option<u32>,
        #[arg(long)]
        time_ms: Option<u64>,
        #[arg(long)]
        max_chars: Option<u32>,
        #[arg(long)]
        limit: Option<u32>,
        /// Preview kind (e.g. model)
        #[arg(long)]
        kind: Option<String>,
        /// Model preview selector as a JSON object, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        selector: Option<String>,
        #[arg(long, value_name = "NAME")]
        skin: Option<String>,
        #[arg(long, value_name = "NAME")]
        animation: Option<String>,
        #[arg(long, value_name = "NAME")]
        expression: Option<String>,
        /// 3D orthographic view (repeatable or comma-separated)
        #[arg(
            long = "view",
            value_delimiter = ',',
            value_name = "front|right|back|top"
        )]
        views: Vec<String>,
        #[arg(long, value_name = "checkerboard|light|dark")]
        background: Option<String>,
        #[arg(long)]
        width: Option<u32>,
        #[arg(long)]
        height: Option<u32>,
        #[arg(long)]
        columns: Option<u32>,
    },
    /// Extract a cached WAV audition clip from a timed-media asset's audio track
    Audition {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        track_id: Option<String>,
        #[arg(long)]
        start_ms: u64,
        #[arg(long)]
        end_ms: Option<u64>,
        #[arg(long)]
        duration_ms: Option<u64>,
        #[arg(long, value_name = "8000..48000")]
        sample_rate_hz: Option<u32>,
        #[arg(long, value_name = "1|2")]
        channels: Option<u8>,
        /// Request inline base64 audio bytes in JSON output
        #[arg(long)]
        inline: bool,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

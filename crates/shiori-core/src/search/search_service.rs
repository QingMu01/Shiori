//! Independent read-only search service (design §16.7, contract §8.68).
//!
//! This module is shared by Core and the `shiori-search` binary. It only
//! handles the derived snapshot format, deterministic lexical scoring and the
//! single-line NDJSON protocol; it never opens `catalog.db`, `library.json`,
//! Blobs or any authoritative table.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

/// Snapshot format version written by Core and required by `shiori-search`.
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 2;

/// Maximum snapshot file size read by the service and Core status reads.
pub const MAX_SNAPSHOT_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum snapshot documents accepted by the service.
pub const MAX_SNAPSHOT_DOCUMENTS: usize = 1_000_000;

/// Protocol size/count limits (contract §8.68).
pub const MAX_SERVICE_REQUEST_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_SERVICE_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_SERVICE_TERMS: usize = 64;
pub const MAX_SERVICE_TERM_CHARS: usize = 256;
pub const MAX_SERVICE_CANDIDATES: usize = 100_000;
pub const MAX_SERVICE_LIMIT: u32 = 200;
pub const MAX_SERVICE_ID_CHARS: usize = 128;
pub const MAX_MATCHED_TERMS: usize = 16;
pub const MAX_CONCURRENT_CONNECTIONS: usize = 32;

/// Server-side per-connection read/write timeout (legacy alias; request
/// handling is bounded by `SERVICE_REQUEST_DEADLINE`).
pub const SERVICE_IO_TIMEOUT: Duration = Duration::from_millis(2000);
/// Overall server deadline for reading, evaluating and preparing one response.
pub const SERVICE_REQUEST_DEADLINE: Duration = Duration::from_millis(2000);
/// Server-side response write timeout.
pub const SERVICE_WRITE_TIMEOUT: Duration = Duration::from_millis(2000);
/// Client connect timeout used by Core.
pub const CLIENT_CONNECT_TIMEOUT: Duration = Duration::from_millis(1000);
/// Client total deadline covering connect, request write and the whole response.
pub const CLIENT_TOTAL_TIMEOUT: Duration = Duration::from_millis(2000);

pub const SERVICE_ERROR_INVALID_REQUEST: &str = "invalid_request";
pub const SERVICE_ERROR_REQUEST_TOO_LARGE: &str = "request_too_large";
pub const SERVICE_ERROR_RESPONSE_TOO_LARGE: &str = "response_too_large";
pub const SERVICE_ERROR_SNAPSHOT_UNAVAILABLE: &str = "snapshot_unavailable";
pub const SERVICE_ERROR_SNAPSHOT_STALE: &str = "snapshot_stale";
pub const SERVICE_ERROR_SERVER_BUSY: &str = "server_busy";
pub const SERVICE_ERROR_TIMEOUT: &str = "timeout";

/// Field bits carried per candidate in `SearchServiceRequest.candidate_ids`.
/// Core derives the mask from the caller's readable fields so hidden metadata,
/// derived suggestions, OCR and OCR-bearing content units never affect scoring.
pub const FIELD_FILENAME: u32 = 1 << 0;
pub const FIELD_TITLE: u32 = 1 << 1;
pub const FIELD_SUMMARY: u32 = 1 << 2;
pub const FIELD_DESCRIPTION: u32 = 1 << 3;
pub const FIELD_TAGS: u32 = 1 << 4;
pub const FIELD_ALIASES: u32 = 1 << 5;
pub const FIELD_SEMANTIC_SUMMARY: u32 = 1 << 6;
pub const FIELD_SEMANTIC_DESCRIPTION: u32 = 1 << 7;
pub const FIELD_SEMANTIC_TAGS: u32 = 1 << 8;
pub const FIELD_SEMANTIC_SCENES: u32 = 1 << 9;
pub const FIELD_OCR: u32 = 1 << 10;
pub const FIELD_CONTENT: u32 = 1 << 11;
pub const FIELD_OCR_CONTENT: u32 = 1 << 12;
pub const ALL_FIELDS_MASK: u32 = (1 << 13) - 1;
pub const MAX_LITERAL_FILENAME_CHARS: usize = 1024;
pub const MAX_SERVICE_QUERY_FACTOR: i64 = 1000;

fn default_fields_mask() -> u32 {
    ALL_FIELDS_MASK
}

/// Derived snapshot written to `<library>/derived/search_service/snapshot.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotFile {
    pub schema_version: u32,
    pub library_id: String,
    pub index_generation: u64,
    pub generated_at: String,
    pub documents: Vec<SnapshotDocument>,
}

/// One active current-version document. Text comes from derived search
/// documents; no permission, session, credential or Blob data is included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotDocument {
    pub asset_id: String,
    pub version_id: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub semantic_summary: String,
    #[serde(default)]
    pub semantic_description: String,
    #[serde(default)]
    pub semantic_tags: Vec<String>,
    #[serde(default)]
    pub semantic_scenes: Vec<String>,
    #[serde(default)]
    pub ocr: Vec<String>,
    #[serde(default)]
    pub content: Vec<String>,
    /// OCR-bearing content units (`kind = "ocr_frame"`), kept separate so
    /// the OCR field gate applies without hiding ordinary resource content.
    #[serde(default)]
    pub ocr_content: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotHeader {
    pub schema_version: u32,
    pub library_id: String,
    pub index_generation: u64,
    pub generated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotLoadErrorKind {
    Missing,
    TooLarge,
    Unreadable,
    InvalidJson,
    UnsupportedSchema,
    InvalidContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotLoadError {
    pub kind: SnapshotLoadErrorKind,
}

impl SnapshotLoadError {
    fn new(kind: SnapshotLoadErrorKind) -> Self {
        Self { kind }
    }

    /// Stable wire reason for the service protocol.
    pub fn code(self) -> &'static str {
        SERVICE_ERROR_SNAPSHOT_UNAVAILABLE
    }

    pub fn message(self) -> &'static str {
        match self.kind {
            SnapshotLoadErrorKind::Missing => "snapshot file is missing",
            SnapshotLoadErrorKind::TooLarge => "snapshot file exceeds the size limit",
            SnapshotLoadErrorKind::Unreadable => "snapshot file is not readable",
            SnapshotLoadErrorKind::InvalidJson => "snapshot file is not valid JSON",
            SnapshotLoadErrorKind::UnsupportedSchema => "snapshot schema is unsupported",
            SnapshotLoadErrorKind::InvalidContent => "snapshot content is invalid",
        }
    }
}

/// Prepared lexical unit sent by Core (`term` normalized like Core lexical
/// text; `factor` mirrors Core's term/phrase/alias weights).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchServiceQueryUnit {
    pub term: String,
    pub factor: i64,
}

/// Request sent by Core for one query's visible candidate range and terms.
/// `terms` are the normalized lexical query units (terms, phrase and
/// controlled-term aliases) Core derived for this query; optional
/// `query_units` carries the same units with Core's factors so service score
/// order matches the in-process evaluator, and `literal_filename` mirrors
/// Core's exact/case-insensitive filename ordering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchServiceRequest {
    pub library_id: String,
    pub index_generation: u64,
    pub terms: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_units: Option<Vec<SearchServiceQueryUnit>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub literal_filename: Option<String>,
    pub candidate_ids: Vec<SearchServiceCandidateRef>,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchServiceCandidateRef {
    pub asset_id: String,
    pub version_id: String,
    #[serde(default = "default_fields_mask")]
    pub fields_mask: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchServiceResultRow {
    pub asset_id: String,
    pub version_id: String,
    pub score: i64,
    pub matched_terms: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchServiceSuccessResponse {
    pub ok: bool,
    pub library_id: String,
    pub index_generation: u64,
    pub results: Vec<SearchServiceResultRow>,
    pub total_matched: u64,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceErrorBody {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchServiceErrorResponse {
    pub ok: bool,
    pub error: ServiceErrorBody,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedServiceResponse {
    Success(SearchServiceSuccessResponse),
    Error(ServiceErrorBody),
}

/// Structural validation failure of a service request or snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceError {
    pub code: &'static str,
    pub message: &'static str,
}

impl ServiceError {
    pub fn new(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }

    pub fn invalid(message: &'static str) -> Self {
        Self::new(SERVICE_ERROR_INVALID_REQUEST, message)
    }

    pub fn stale() -> Self {
        Self::new(
            SERVICE_ERROR_SNAPSHOT_STALE,
            "snapshot does not match request",
        )
    }

    pub fn unavailable() -> Self {
        Self::new(
            SERVICE_ERROR_SNAPSHOT_UNAVAILABLE,
            "snapshot is unavailable",
        )
    }
}

/// Normalizes text the same way Core lexical scoring does.
pub fn normalize_text(input: &str) -> String {
    let mut output = String::new();
    let mut pending_space = false;
    for ch in input.chars() {
        if ch == '_' || ch == '-' || ch.is_whitespace() {
            if !output.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            output.push(' ');
            pending_space = false;
        }
        for lower in ch.to_lowercase() {
            output.push(lower);
        }
    }
    output
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoredDocument {
    pub score: i64,
    pub matched_terms: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct QueryUnit {
    needle: String,
    factor: i64,
}

struct PreparedDocument {
    raw_filename: String,
    filename: String,
    title: String,
    summary: String,
    description: String,
    tags: String,
    aliases: String,
    tags_aliases: String,
    semantic_summary: String,
    semantic_description: String,
    semantic_tags: String,
    semantic_scenes: String,
    ocr: Vec<String>,
    content: Vec<String>,
    ocr_content: Vec<String>,
}

impl PreparedDocument {
    fn from_snapshot(doc: &SnapshotDocument) -> Self {
        let tags_text = doc.tags.join(" ");
        let aliases_text = doc.aliases.join(" ");
        let normalize_list = |items: &[String]| -> Vec<String> {
            items
                .iter()
                .map(|text| normalize_text(text))
                .filter(|text| !text.is_empty())
                .collect()
        };
        Self {
            raw_filename: doc.filename.clone(),
            filename: normalize_text(&doc.filename),
            title: normalize_text(&doc.title),
            summary: normalize_text(&doc.summary),
            description: normalize_text(&doc.description),
            tags: normalize_text(&tags_text),
            aliases: normalize_text(&aliases_text),
            tags_aliases: normalize_text(&format!("{tags_text} {aliases_text}")),
            semantic_summary: normalize_text(&doc.semantic_summary),
            semantic_description: normalize_text(&doc.semantic_description),
            semantic_tags: normalize_text(&doc.semantic_tags.join(" ")),
            semantic_scenes: normalize_text(&doc.semantic_scenes.join(" ")),
            ocr: normalize_list(&doc.ocr),
            content: normalize_list(&doc.content),
            ocr_content: normalize_list(&doc.ocr_content),
        }
    }
}

fn score_prepared_units(
    units: &[QueryUnit],
    doc: &PreparedDocument,
    fields_mask: u32,
) -> Option<ScoredDocument> {
    if units.is_empty() {
        return None;
    }
    let tags_allowed = fields_mask & FIELD_TAGS != 0;
    let aliases_allowed = fields_mask & FIELD_ALIASES != 0;
    let tags_text = match (tags_allowed, aliases_allowed) {
        (true, true) => doc.tags_aliases.as_str(),
        (true, false) => doc.tags.as_str(),
        (false, true) => doc.aliases.as_str(),
        (false, false) => "",
    };
    let fields: [(bool, &str, i64); 9] = [
        (fields_mask & FIELD_TITLE != 0, doc.title.as_str(), 10),
        (tags_allowed || aliases_allowed, tags_text, 8),
        (fields_mask & FIELD_FILENAME != 0, doc.filename.as_str(), 6),
        (fields_mask & FIELD_SUMMARY != 0, doc.summary.as_str(), 4),
        (
            fields_mask & FIELD_SEMANTIC_TAGS != 0,
            doc.semantic_tags.as_str(),
            5,
        ),
        (
            fields_mask & FIELD_DESCRIPTION != 0,
            doc.description.as_str(),
            2,
        ),
        (
            fields_mask & FIELD_SEMANTIC_SUMMARY != 0,
            doc.semantic_summary.as_str(),
            3,
        ),
        (
            fields_mask & FIELD_SEMANTIC_DESCRIPTION != 0,
            doc.semantic_description.as_str(),
            2,
        ),
        (
            fields_mask & FIELD_SEMANTIC_SCENES != 0,
            doc.semantic_scenes.as_str(),
            3,
        ),
    ];
    let ocr_allowed = fields_mask & FIELD_OCR != 0;
    let content_allowed = fields_mask & FIELD_CONTENT != 0;
    let ocr_content_allowed = fields_mask & FIELD_OCR_CONTENT != 0;
    let mut score: i64 = 0;
    let mut matched_terms: Vec<String> = Vec::new();
    for unit in units {
        let needle = unit.needle.as_str();
        if needle.is_empty() {
            continue;
        }
        let factor = unit.factor;
        let mut matched = false;
        for (allowed, text, weight) in fields {
            if !allowed || text.is_empty() {
                continue;
            }
            if let Some(occurrences) = occurrence_count(text, needle) {
                let occurrences = occurrences.min(4) as i64;
                matched = true;
                score += weight * factor + occurrences * weight * 10;
            }
        }
        if ocr_allowed {
            for text in &doc.ocr {
                if let Some(occurrences) = occurrence_count(text, needle) {
                    let occurrences = occurrences.min(4) as i64;
                    matched = true;
                    score += 7 * factor + occurrences * 7 * 10;
                }
            }
        }
        if content_allowed {
            for text in &doc.content {
                if let Some(occurrences) = occurrence_count(text, needle) {
                    let occurrences = occurrences.min(4) as i64;
                    matched = true;
                    score += 3 * factor + occurrences * 3 * 10;
                }
            }
        }
        if ocr_content_allowed {
            for text in &doc.ocr_content {
                if let Some(occurrences) = occurrence_count(text, needle) {
                    let occurrences = occurrences.min(4) as i64;
                    matched = true;
                    score += 3 * factor + occurrences * 3 * 10;
                }
            }
        }
        if matched
            && matched_terms.len() < MAX_MATCHED_TERMS
            && !matched_terms.iter().any(|term| term == needle)
        {
            matched_terms.push(needle.to_string());
        }
    }
    if score <= 0 {
        return None;
    }
    Some(ScoredDocument {
        score,
        matched_terms,
    })
}

/// Deterministic lexical scoring over derived document fields. Field weights
/// mirror Core's in-process lexical evaluator; legacy callers score all fields
/// with factor 100.
pub fn score_document(terms: &[String], doc: &SnapshotDocument) -> Option<ScoredDocument> {
    let units: Vec<QueryUnit> = terms
        .iter()
        .map(|term| QueryUnit {
            needle: normalize_text(term),
            factor: 100,
        })
        .filter(|unit| !unit.needle.is_empty())
        .collect();
    let prepared = PreparedDocument::from_snapshot(doc);
    score_prepared_units(&units, &prepared, ALL_FIELDS_MASK)
}

fn occurrence_count(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || !haystack.contains(needle) {
        return None;
    }
    Some(haystack.matches(needle).count())
}

/// Validates and normalizes request terms.
pub fn normalize_request_terms(terms: &[String]) -> Result<Vec<String>, ServiceError> {
    if terms.len() > MAX_SERVICE_TERMS {
        return Err(ServiceError::invalid("too many terms"));
    }
    let mut normalized = Vec::new();
    let mut seen = HashSet::new();
    for term in terms {
        if term.trim().is_empty() {
            return Err(ServiceError::invalid("term must not be empty"));
        }
        if term.chars().count() > MAX_SERVICE_TERM_CHARS {
            return Err(ServiceError::invalid("term is too long"));
        }
        let needle = normalize_text(term);
        if needle.is_empty() {
            return Err(ServiceError::invalid("term must not be empty"));
        }
        if seen.insert(needle.clone()) {
            normalized.push(needle);
        }
    }
    Ok(normalized)
}

struct PreparedQuery {
    units: Vec<QueryUnit>,
    needles: Vec<String>,
}

fn normalize_query_units(units: &[SearchServiceQueryUnit]) -> Result<Vec<QueryUnit>, ServiceError> {
    if units.len() > MAX_SERVICE_TERMS {
        return Err(ServiceError::invalid("too many query units"));
    }
    if units.is_empty() {
        return Err(ServiceError::invalid("query_units must not be empty"));
    }
    let mut normalized = Vec::with_capacity(units.len());
    let mut seen = HashSet::new();
    for unit in units {
        if unit.term.trim().is_empty() {
            return Err(ServiceError::invalid("query unit term must not be empty"));
        }
        if unit.term.chars().count() > MAX_SERVICE_TERM_CHARS {
            return Err(ServiceError::invalid("query unit term is too long"));
        }
        if unit.factor <= 0 || unit.factor > MAX_SERVICE_QUERY_FACTOR {
            return Err(ServiceError::invalid("query unit factor is out of range"));
        }
        let needle = normalize_text(&unit.term);
        if needle.is_empty() {
            return Err(ServiceError::invalid("query unit term must not be empty"));
        }
        if !seen.insert(needle.clone()) {
            return Err(ServiceError::invalid("duplicate query unit"));
        }
        normalized.push(QueryUnit {
            needle,
            factor: unit.factor,
        });
    }
    Ok(normalized)
}

fn id_valid(value: &str) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= MAX_SERVICE_ID_CHARS
        && !value.chars().any(char::is_control)
}

fn validate_and_prepare_request(
    request: &SearchServiceRequest,
) -> Result<PreparedQuery, ServiceError> {
    if !id_valid(&request.library_id) {
        return Err(ServiceError::invalid("library_id is invalid"));
    }
    if request.candidate_ids.len() > MAX_SERVICE_CANDIDATES {
        return Err(ServiceError::invalid("too many candidate_ids"));
    }
    if request.limit == 0 || request.limit > MAX_SERVICE_LIMIT {
        return Err(ServiceError::invalid("limit is out of range"));
    }
    for candidate in &request.candidate_ids {
        if !id_valid(&candidate.asset_id) || !id_valid(&candidate.version_id) {
            return Err(ServiceError::invalid("candidate id is invalid"));
        }
    }
    if let Some(name) = &request.literal_filename
        && (name.trim().is_empty()
            || name.chars().count() > MAX_LITERAL_FILENAME_CHARS
            || name.chars().any(char::is_control))
    {
        return Err(ServiceError::invalid("literal_filename is invalid"));
    }
    let normalized_terms = normalize_request_terms(&request.terms)?;
    let units = match &request.query_units {
        Some(units) => normalize_query_units(units)?,
        None => normalized_terms
            .iter()
            .map(|needle| QueryUnit {
                needle: needle.clone(),
                factor: 100,
            })
            .collect(),
    };
    let needles = units.iter().map(|unit| unit.needle.clone()).collect();
    Ok(PreparedQuery { units, needles })
}

/// Validates request structure and limits before touching the snapshot.
pub fn validate_request(request: &SearchServiceRequest) -> Result<Vec<String>, ServiceError> {
    validate_and_prepare_request(request).map(|query| query.needles)
}

/// Validates snapshot structure, identity fields and duplicate documents.
pub fn validate_snapshot(snapshot: &SnapshotFile) -> Result<(), SnapshotLoadError> {
    if snapshot.schema_version != SNAPSHOT_SCHEMA_VERSION {
        return Err(SnapshotLoadError::new(
            SnapshotLoadErrorKind::UnsupportedSchema,
        ));
    }
    if !id_valid(&snapshot.library_id) || snapshot.generated_at.trim().is_empty() {
        return Err(SnapshotLoadError::new(
            SnapshotLoadErrorKind::InvalidContent,
        ));
    }
    if snapshot.documents.len() > MAX_SNAPSHOT_DOCUMENTS {
        return Err(SnapshotLoadError::new(SnapshotLoadErrorKind::TooLarge));
    }
    let mut seen = HashSet::with_capacity(snapshot.documents.len());
    for document in &snapshot.documents {
        if !id_valid(&document.asset_id) || !id_valid(&document.version_id) {
            return Err(SnapshotLoadError::new(
                SnapshotLoadErrorKind::InvalidContent,
            ));
        }
        if !seen.insert((document.asset_id.as_str(), document.version_id.as_str())) {
            return Err(SnapshotLoadError::new(
                SnapshotLoadErrorKind::InvalidContent,
            ));
        }
    }
    Ok(())
}

struct PreparedSnapshot {
    library_id: String,
    index_generation: u64,
    documents: HashMap<String, HashMap<String, PreparedDocument>>,
}

impl PreparedSnapshot {
    fn from_snapshot(snapshot: &SnapshotFile) -> Self {
        let mut documents: HashMap<String, HashMap<String, PreparedDocument>> =
            HashMap::with_capacity(snapshot.documents.len());
        for document in &snapshot.documents {
            documents
                .entry(document.asset_id.clone())
                .or_default()
                .insert(
                    document.version_id.clone(),
                    PreparedDocument::from_snapshot(document),
                );
        }
        Self {
            library_id: snapshot.library_id.clone(),
            index_generation: snapshot.index_generation,
            documents,
        }
    }

    fn evaluate(
        &self,
        request: &SearchServiceRequest,
    ) -> Result<SearchServiceSuccessResponse, ServiceError> {
        let query = validate_and_prepare_request(request)?;
        if self.library_id != request.library_id
            || self.index_generation != request.index_generation
        {
            return Err(ServiceError::stale());
        }
        let literal_filename = request.literal_filename.as_deref();
        let mut seen = HashSet::new();
        let mut scored: Vec<(SearchServiceResultRow, (bool, bool))> = Vec::new();
        for candidate in &request.candidate_ids {
            let key = (candidate.asset_id.as_str(), candidate.version_id.as_str());
            if !seen.insert(key) {
                continue;
            }
            let Some(document) = self
                .documents
                .get(&candidate.asset_id)
                .and_then(|versions| versions.get(&candidate.version_id))
            else {
                continue;
            };
            if let Some(result) =
                score_prepared_units(&query.units, document, candidate.fields_mask)
            {
                let spelling = literal_filename
                    .map(|name| {
                        (
                            document.raw_filename == name,
                            document.raw_filename.eq_ignore_ascii_case(name),
                        )
                    })
                    .unwrap_or((false, false));
                scored.push((
                    SearchServiceResultRow {
                        asset_id: candidate.asset_id.clone(),
                        version_id: candidate.version_id.clone(),
                        score: result.score,
                        matched_terms: result.matched_terms,
                    },
                    spelling,
                ));
            }
        }
        scored.sort_by(|(left, left_spelling), (right, right_spelling)| {
            right_spelling
                .cmp(left_spelling)
                .then_with(|| right.score.cmp(&left.score))
                .then_with(|| left.asset_id.cmp(&right.asset_id))
                .then_with(|| left.version_id.cmp(&right.version_id))
        });
        let total_matched = scored.len() as u64;
        let limit = request.limit as usize;
        let truncated = scored.len() > limit;
        let results = scored.into_iter().take(limit).map(|(row, _)| row).collect();
        Ok(SearchServiceSuccessResponse {
            ok: true,
            library_id: self.library_id.clone(),
            index_generation: self.index_generation,
            results,
            total_matched,
            truncated,
        })
    }
}

/// Evaluates one request against a loaded snapshot. Only documents whose exact
/// `(asset_id, version_id)` appears in `candidate_ids` can be returned.
pub fn evaluate_request(
    snapshot: &SnapshotFile,
    request: &SearchServiceRequest,
) -> Result<SearchServiceSuccessResponse, ServiceError> {
    PreparedSnapshot::from_snapshot(snapshot).evaluate(request)
}

/// Reads and validates a snapshot file, returning the bytes as well so Core
/// can report the digest of exactly the content it parsed.
pub fn load_snapshot_with_bytes(path: &Path) -> Result<(SnapshotFile, Vec<u8>), SnapshotLoadError> {
    let metadata = fs::metadata(path).map_err(|error| {
        SnapshotLoadError::new(if error.kind() == io::ErrorKind::NotFound {
            SnapshotLoadErrorKind::Missing
        } else {
            SnapshotLoadErrorKind::Unreadable
        })
    })?;
    if !metadata.is_file() {
        return Err(SnapshotLoadError::new(SnapshotLoadErrorKind::Unreadable));
    }
    if metadata.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotLoadError::new(SnapshotLoadErrorKind::TooLarge));
    }
    let bytes =
        fs::read(path).map_err(|_| SnapshotLoadError::new(SnapshotLoadErrorKind::Unreadable))?;
    if bytes.len() as u64 > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotLoadError::new(SnapshotLoadErrorKind::TooLarge));
    }
    let snapshot: SnapshotFile = serde_json::from_slice(&bytes)
        .map_err(|_| SnapshotLoadError::new(SnapshotLoadErrorKind::InvalidJson))?;
    validate_snapshot(&snapshot)?;
    Ok((snapshot, bytes))
}

pub fn load_snapshot_file(path: &Path) -> Result<SnapshotFile, SnapshotLoadError> {
    load_snapshot_with_bytes(path).map(|(snapshot, _)| snapshot)
}

fn extract_json_uint(head: &str, key: &str) -> Option<u64> {
    let start = head.find(key)? + key.len();
    let rest = head[start..].trim_start();
    let end = rest
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    rest[..end].parse().ok()
}

fn extract_json_string(head: &str, key: &str) -> Option<String> {
    let start = head.find(key)? + key.len();
    let rest = head[start..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut end = None;
    let mut escaped = false;
    for (index, ch) in rest.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => {
                end = Some(index);
                break;
            }
            _ => {}
        }
    }
    let end = end?;
    let quoted = format!("\"{}\"", &rest[..end]);
    serde_json::from_str(&quoted).ok()
}

fn parse_header_prefix(bytes: &[u8]) -> Option<SnapshotHeader> {
    let prefix_len = bytes.len().min(4096);
    let head = String::from_utf8_lossy(&bytes[..prefix_len]);
    if !head.trim_start().starts_with('{') {
        return None;
    }
    let schema_version = extract_json_uint(&head, "\"schema_version\":")? as u32;
    let library_id = extract_json_string(&head, "\"library_id\":")?;
    let index_generation = extract_json_uint(&head, "\"index_generation\":")?;
    let generated_at = extract_json_string(&head, "\"generated_at\":")?;
    Some(SnapshotHeader {
        schema_version,
        library_id,
        index_generation,
        generated_at,
    })
}

/// Reads only the identity/header fields when possible, falling back to a
/// full parse for unusual field ordering or short files.
pub fn read_snapshot_header(path: &Path) -> Result<SnapshotHeader, SnapshotLoadError> {
    let metadata = fs::metadata(path).map_err(|error| {
        SnapshotLoadError::new(if error.kind() == io::ErrorKind::NotFound {
            SnapshotLoadErrorKind::Missing
        } else {
            SnapshotLoadErrorKind::Unreadable
        })
    })?;
    if !metadata.is_file() {
        return Err(SnapshotLoadError::new(SnapshotLoadErrorKind::Unreadable));
    }
    if metadata.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotLoadError::new(SnapshotLoadErrorKind::TooLarge));
    }
    let mut file =
        File::open(path).map_err(|_| SnapshotLoadError::new(SnapshotLoadErrorKind::Unreadable))?;
    let mut prefix = vec![0u8; metadata.len().min(4096) as usize];
    let read = file.read(&mut prefix).unwrap_or(0);
    prefix.truncate(read);
    if let Some(header) = parse_header_prefix(&prefix)
        && header.schema_version == SNAPSHOT_SCHEMA_VERSION
        && !header.library_id.trim().is_empty()
        && !header.generated_at.trim().is_empty()
    {
        return Ok(header);
    }
    let snapshot = load_snapshot_file(path)?;
    Ok(SnapshotHeader {
        schema_version: snapshot.schema_version,
        library_id: snapshot.library_id,
        index_generation: snapshot.index_generation,
        generated_at: snapshot.generated_at,
    })
}

/// Parses one NDJSON response line from the service.
pub fn parse_service_response(line: &[u8]) -> Result<ParsedServiceResponse, &'static str> {
    let value: serde_json::Value =
        serde_json::from_slice(line).map_err(|_| "response is not valid JSON")?;
    let ok = value
        .get("ok")
        .and_then(serde_json::Value::as_bool)
        .ok_or("response is missing ok")?;
    if ok {
        if value.get("error").is_some() {
            return Err("success response must not contain error");
        }
        let response: SearchServiceSuccessResponse =
            serde_json::from_value(value).map_err(|_| "invalid success response")?;
        if !response.ok {
            return Err("invalid ok flag");
        }
        Ok(ParsedServiceResponse::Success(response))
    } else {
        let response: SearchServiceErrorResponse =
            serde_json::from_value(value).map_err(|_| "invalid error response")?;
        if response.ok {
            return Err("invalid ok flag");
        }
        Ok(ParsedServiceResponse::Error(response.error))
    }
}

/// Parses `IP:PORT` where the IP is a literal loopback address.
pub fn parse_loopback_listen(value: &str) -> Result<SocketAddr, &'static str> {
    let address: SocketAddr = value
        .parse()
        .map_err(|_| "listen must be an IP:PORT literal address")?;
    if !address.ip().is_loopback() {
        return Err("listen must be a loopback address");
    }
    Ok(address)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileFingerprint {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    ino: u64,
}

fn fingerprint(path: &Path) -> io::Result<FileFingerprint> {
    let metadata = fs::metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(FileFingerprint {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            ino: metadata.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        Ok(FileFingerprint {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        })
    }
}

/// File fingerprint used by Core to avoid re-hashing an unchanged snapshot.
pub(crate) fn file_fingerprint(path: &Path) -> io::Result<FileFingerprint> {
    fingerprint(path)
}

struct CacheState {
    fingerprint: Option<FileFingerprint>,
    snapshot: Option<Arc<PreparedSnapshot>>,
}

struct SnapshotCache {
    path: PathBuf,
    state: Mutex<CacheState>,
}

fn map_load_error(error: io::Error) -> SnapshotLoadError {
    SnapshotLoadError::new(if error.kind() == io::ErrorKind::NotFound {
        SnapshotLoadErrorKind::Missing
    } else {
        SnapshotLoadErrorKind::Unreadable
    })
}

fn load_prepared_stable(
    path: &Path,
) -> Result<(PreparedSnapshot, FileFingerprint), SnapshotLoadError> {
    for _ in 0..16 {
        let before = file_fingerprint(path).map_err(map_load_error)?;
        let snapshot = match load_snapshot_file(path) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let changed = file_fingerprint(path)
                    .ok()
                    .is_some_and(|after| after != before);
                if changed {
                    continue;
                }
                return Err(error);
            }
        };
        let after = file_fingerprint(path).map_err(map_load_error)?;
        if before == after {
            return Ok((PreparedSnapshot::from_snapshot(&snapshot), after));
        }
    }
    Err(SnapshotLoadError::new(SnapshotLoadErrorKind::Unreadable))
}

impl SnapshotCache {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            state: Mutex::new(CacheState {
                fingerprint: None,
                snapshot: None,
            }),
        }
    }

    fn current(&self) -> Result<Arc<PreparedSnapshot>, SnapshotLoadError> {
        for _ in 0..16 {
            let before = file_fingerprint(&self.path).map_err(map_load_error)?;
            {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let (Some(cached), Some(snapshot)) = (state.fingerprint, &state.snapshot)
                    && cached == before
                {
                    return Ok(Arc::clone(snapshot));
                }
            }
            // Parse and normalize without holding the cache lock so concurrent
            // requests are not serialized behind a snapshot reload.
            let (prepared, after) = load_prepared_stable(&self.path)?;
            let now = file_fingerprint(&self.path).map_err(map_load_error)?;
            if now != after {
                // The file was replaced while preparing; retry so the cached
                // content is never bound to a newer fingerprint.
                continue;
            }
            let snapshot = Arc::new(prepared);
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.fingerprint = Some(after);
            state.snapshot = Some(Arc::clone(&snapshot));
            return Ok(snapshot);
        }
        Err(SnapshotLoadError::new(SnapshotLoadErrorKind::Unreadable))
    }
}

fn error_json(error: &ServiceError) -> String {
    let response = SearchServiceErrorResponse {
        ok: false,
        error: ServiceErrorBody {
            code: error.code.to_string(),
            message: error.message.to_string(),
        },
    };
    serde_json::to_string(&response).unwrap_or_else(|_| {
        "{\"ok\":false,\"error\":{\"code\":\"invalid_request\",\"message\":\"internal error\"}}"
            .to_string()
    })
}

enum ReadLineOutcome {
    Line(Vec<u8>),
    Eof,
    TooLarge,
    Timeout,
    Io,
}

fn read_line_limited(stream: &mut TcpStream, max: usize, deadline: Instant) -> ReadLineOutcome {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return ReadLineOutcome::Timeout;
        }
        if stream.set_read_timeout(Some(remaining)).is_err() {
            return ReadLineOutcome::Io;
        }
        let read = match stream.read(&mut chunk) {
            Ok(0) => {
                if buffer.is_empty() {
                    return ReadLineOutcome::Eof;
                }
                return ReadLineOutcome::Line(buffer);
            }
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut =>
            {
                return ReadLineOutcome::Timeout;
            }
            Err(_) => return ReadLineOutcome::Io,
        };
        let slice = &chunk[..read];
        if let Some(offset) = slice.iter().position(|byte| *byte == b'\n') {
            if buffer.len() + offset > max {
                return ReadLineOutcome::TooLarge;
            }
            buffer.extend_from_slice(&slice[..offset]);
            if buffer.last() == Some(&b'\r') {
                buffer.pop();
            }
            return ReadLineOutcome::Line(buffer);
        }
        if buffer.len() + read > max {
            return ReadLineOutcome::TooLarge;
        }
        buffer.extend_from_slice(slice);
    }
}

fn write_response(stream: &mut TcpStream, body: &str) -> io::Result<()> {
    let mut bytes = body.as_bytes().to_vec();
    bytes.push(b'\n');
    if bytes.len() > MAX_SERVICE_RESPONSE_BYTES {
        let fallback = error_json(&ServiceError::new(
            SERVICE_ERROR_RESPONSE_TOO_LARGE,
            "response exceeds the size limit",
        ));
        let mut fallback_bytes = fallback.into_bytes();
        fallback_bytes.push(b'\n');
        stream.write_all(&fallback_bytes)?;
        return stream.flush();
    }
    stream.write_all(&bytes)?;
    stream.flush()
}

fn send_error(stream: &mut TcpStream, error: &ServiceError, short_timeout: bool) {
    let timeout = if short_timeout {
        Duration::from_millis(250)
    } else {
        SERVICE_WRITE_TIMEOUT
    };
    let _ = stream.set_write_timeout(Some(timeout));
    let _ = write_response(stream, &error_json(error));
}

fn handle_connection(mut stream: TcpStream, cache: &SnapshotCache) {
    let deadline = Instant::now() + SERVICE_REQUEST_DEADLINE;
    let _ = stream.set_nodelay(true);
    let line = match read_line_limited(&mut stream, MAX_SERVICE_REQUEST_BYTES, deadline) {
        ReadLineOutcome::Line(line) => line,
        ReadLineOutcome::Eof => return,
        ReadLineOutcome::TooLarge => {
            send_error(
                &mut stream,
                &ServiceError::new(
                    SERVICE_ERROR_REQUEST_TOO_LARGE,
                    "request line exceeds the size limit",
                ),
                false,
            );
            return;
        }
        ReadLineOutcome::Timeout => {
            send_error(
                &mut stream,
                &ServiceError::new(SERVICE_ERROR_TIMEOUT, "request timed out"),
                true,
            );
            return;
        }
        ReadLineOutcome::Io => return,
    };
    if line.len() > MAX_SERVICE_REQUEST_BYTES {
        send_error(
            &mut stream,
            &ServiceError::new(
                SERVICE_ERROR_REQUEST_TOO_LARGE,
                "request exceeds the size limit",
            ),
            false,
        );
        return;
    }
    let request: SearchServiceRequest = match serde_json::from_slice(&line) {
        Ok(request) => request,
        Err(_) => {
            send_error(
                &mut stream,
                &ServiceError::invalid("request is not valid JSON"),
                false,
            );
            return;
        }
    };
    if let Err(error) = validate_request(&request) {
        let code = error.code;
        let message = error.message;
        send_error(&mut stream, &ServiceError::new(code, message), false);
        return;
    }
    if Instant::now() >= deadline {
        send_error(
            &mut stream,
            &ServiceError::new(SERVICE_ERROR_TIMEOUT, "request timed out"),
            true,
        );
        return;
    }
    let snapshot = cache.current();
    if Instant::now() >= deadline {
        send_error(
            &mut stream,
            &ServiceError::new(SERVICE_ERROR_TIMEOUT, "request timed out"),
            true,
        );
        return;
    }
    let response = match snapshot {
        Ok(snapshot) => match snapshot.evaluate(&request) {
            Ok(response) => serde_json::to_string(&response).ok(),
            Err(error) => Some(error_json(&error)),
        },
        Err(error) => Some(error_json(&ServiceError::new(
            error.code(),
            error.message(),
        ))),
    };
    if let Some(body) = response {
        let _ = stream.set_write_timeout(Some(SERVICE_WRITE_TIMEOUT));
        let _ = write_response(&mut stream, &body);
    } else {
        send_error(
            &mut stream,
            &ServiceError::invalid("response encoding failed"),
            false,
        );
    }
}

/// Writes the ready file atomically with private permissions using the actual
/// bound address (`IP:PORT\n`).
pub fn write_ready_file(path: &Path, bound: SocketAddr) -> io::Result<()> {
    let contents = format!("{bound}\n");
    crate::storage::fsutil::write_atomic_private(path, contents.as_bytes())
}

/// Serves single-line NDJSON requests until `stop` is set. The listener must
/// already be bound to a literal loopback address by the caller.
pub fn serve_listener(
    listener: TcpListener,
    snapshot_path: &Path,
    ready_file: Option<&Path>,
    stop: &AtomicBool,
) -> io::Result<()> {
    let bound = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    if let Some(path) = ready_file {
        write_ready_file(path, bound)?;
    }
    let cache = Arc::new(SnapshotCache::new(snapshot_path.to_path_buf()));
    let active = Arc::new(AtomicUsize::new(0));
    let result = loop {
        if stop.load(Ordering::SeqCst) {
            break Ok(());
        }
        match listener.accept() {
            Ok((stream, _peer)) => {
                let _ = stream.set_nonblocking(false);
                let current = active.fetch_add(1, Ordering::SeqCst);
                if current >= MAX_CONCURRENT_CONNECTIONS {
                    active.fetch_sub(1, Ordering::SeqCst);
                    let mut stream = stream;
                    let _ = stream.set_write_timeout(Some(SERVICE_IO_TIMEOUT));
                    let _ = write_response(
                        &mut stream,
                        &error_json(&ServiceError::new(
                            SERVICE_ERROR_SERVER_BUSY,
                            "too many concurrent connections",
                        )),
                    );
                    continue;
                }
                struct ActiveGuard(Arc<AtomicUsize>);
                impl Drop for ActiveGuard {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let cache = Arc::clone(&cache);
                let guard = ActiveGuard(Arc::clone(&active));
                let _ = thread::Builder::new()
                    .name("shiori-search-conn".to_string())
                    .spawn(move || {
                        let _guard = guard;
                        handle_connection(stream, &cache);
                    });
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => break Err(error),
        }
    };
    if let Some(path) = ready_file {
        let _ = fs::remove_file(path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(asset_id: &str, version_id: &str) -> SnapshotDocument {
        SnapshotDocument {
            asset_id: asset_id.to_string(),
            version_id: version_id.to_string(),
            filename: "sprite.png".to_string(),
            title: "Quartz Emitter".to_string(),
            summary: "cobalt burst".to_string(),
            description: String::new(),
            tags: vec!["fire".to_string()],
            aliases: vec![],
            semantic_summary: String::new(),
            semantic_description: String::new(),
            semantic_tags: vec![],
            semantic_scenes: vec![],
            ocr: vec![],
            content: vec![],
            ocr_content: vec![],
        }
    }

    fn request(
        library_id: &str,
        generation: u64,
        candidates: Vec<(&str, &str)>,
    ) -> SearchServiceRequest {
        SearchServiceRequest {
            library_id: library_id.to_string(),
            index_generation: generation,
            terms: vec!["quartz".to_string()],
            query_units: None,
            literal_filename: None,
            candidate_ids: candidates
                .into_iter()
                .map(|(asset_id, version_id)| SearchServiceCandidateRef {
                    asset_id: asset_id.to_string(),
                    version_id: version_id.to_string(),
                    fields_mask: ALL_FIELDS_MASK,
                })
                .collect(),
            limit: 20,
        }
    }

    #[test]
    fn scoring_is_deterministic_and_case_insensitive() {
        let document = doc("asset-1", "version-1");
        let scored = score_document(&["QUARTZ".to_string()], &document).expect("hit");
        assert!(scored.score > 0);
        assert_eq!(scored.matched_terms, vec!["quartz".to_string()]);
        assert_eq!(
            score_document(&["quartz".to_string()], &document).unwrap(),
            scored
        );
        assert!(score_document(&["missing".to_string()], &document).is_none());
    }

    #[test]
    fn evaluate_restricts_to_exact_candidate_and_version() {
        let snapshot = SnapshotFile {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            library_id: "lib-1".to_string(),
            index_generation: 3,
            generated_at: "2026-12-24T00:00:00Z".to_string(),
            documents: vec![doc("asset-1", "version-1"), doc("asset-2", "version-2")],
        };
        let response = evaluate_request(
            &snapshot,
            &request(
                "lib-1",
                3,
                vec![("asset-1", "version-1"), ("asset-2", "version-2")],
            ),
        )
        .expect("evaluate");
        assert_eq!(response.results.len(), 2);
        assert_eq!(response.results[0].asset_id, "asset-1");
        assert_eq!(response.total_matched, 2);
        let stale_version = evaluate_request(
            &snapshot,
            &request("lib-1", 3, vec![("asset-1", "version-2")]),
        )
        .expect("evaluate");
        assert!(stale_version.results.is_empty());
        let stale_generation = evaluate_request(
            &snapshot,
            &request("lib-1", 4, vec![("asset-1", "version-1")]),
        );
        assert_eq!(
            stale_generation.unwrap_err().code,
            SERVICE_ERROR_SNAPSHOT_STALE
        );
    }

    #[test]
    fn request_validation_rejects_oversized_and_invalid_inputs() {
        let mut req = request("lib-1", 1, vec![]);
        req.limit = 0;
        assert_eq!(
            validate_request(&req).unwrap_err().code,
            SERVICE_ERROR_INVALID_REQUEST
        );
        req.limit = MAX_SERVICE_LIMIT + 1;
        assert_eq!(
            validate_request(&req).unwrap_err().code,
            SERVICE_ERROR_INVALID_REQUEST
        );
        req.limit = 20;
        req.terms = vec!["x".repeat(MAX_SERVICE_TERM_CHARS + 1)];
        assert_eq!(
            validate_request(&req).unwrap_err().code,
            SERVICE_ERROR_INVALID_REQUEST
        );
        req.terms = vec!["".to_string()];
        assert_eq!(
            validate_request(&req).unwrap_err().code,
            SERVICE_ERROR_INVALID_REQUEST
        );
    }

    #[test]
    fn loopback_listen_rejects_non_loopback_and_hostnames() {
        assert!(parse_loopback_listen("127.0.0.1:0").is_ok());
        assert!(parse_loopback_listen("[::1]:0").is_ok());
        assert!(parse_loopback_listen("0.0.0.0:8080").is_err());
        assert!(parse_loopback_listen("192.168.1.10:9").is_err());
        assert!(parse_loopback_listen("localhost:9").is_err());
    }

    #[test]
    fn header_prefix_round_trips_snapshot() {
        let snapshot = SnapshotFile {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            library_id: "lib-1".to_string(),
            index_generation: 7,
            generated_at: "2026-12-24T00:00:00Z".to_string(),
            documents: vec![doc("asset-1", "version-1")],
        };
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        let header = parse_header_prefix(&bytes).expect("header");
        assert_eq!(header.library_id, "lib-1");
        assert_eq!(header.index_generation, 7);
        assert_eq!(header.schema_version, SNAPSHOT_SCHEMA_VERSION);
    }
    #[test]
    fn field_masks_and_query_units_match_in_process_rules() {
        let mut document = doc("asset-1", "version-1");
        document.title = "Hidden Title Term".to_string();
        document.summary = "visible summary".to_string();
        document.ocr = vec!["secret ocr".to_string()];
        document.ocr_content = vec!["secret ocr content".to_string()];
        let mut req = request("lib-1", 1, vec![("asset-1", "version-1")]);
        req.terms = vec!["hidden".to_string()];
        let hidden = evaluate_request(
            &SnapshotFile {
                schema_version: SNAPSHOT_SCHEMA_VERSION,
                library_id: "lib-1".to_string(),
                index_generation: 1,
                generated_at: "2026-12-24T00:00:00Z".to_string(),
                documents: vec![document.clone()],
            },
            &req,
        )
        .unwrap();
        assert_eq!(hidden.results.len(), 1);
        req.candidate_ids[0].fields_mask = ALL_FIELDS_MASK & !FIELD_TITLE;
        let masked = evaluate_request(
            &SnapshotFile {
                schema_version: SNAPSHOT_SCHEMA_VERSION,
                library_id: "lib-1".to_string(),
                index_generation: 1,
                generated_at: "2026-12-24T00:00:00Z".to_string(),
                documents: vec![document.clone()],
            },
            &req,
        )
        .unwrap();
        assert_eq!(masked.total_matched, 0);

        let mut ocr_req = request("lib-1", 1, vec![("asset-1", "version-1")]);
        ocr_req.terms = vec!["secret".to_string()];
        let with_ocr = evaluate_request(
            &SnapshotFile {
                schema_version: SNAPSHOT_SCHEMA_VERSION,
                library_id: "lib-1".to_string(),
                index_generation: 1,
                generated_at: "2026-12-24T00:00:00Z".to_string(),
                documents: vec![document.clone()],
            },
            &ocr_req,
        )
        .unwrap();
        assert_eq!(with_ocr.total_matched, 1);
        ocr_req.candidate_ids[0].fields_mask = ALL_FIELDS_MASK & !(FIELD_OCR | FIELD_OCR_CONTENT);
        let without_ocr = evaluate_request(
            &SnapshotFile {
                schema_version: SNAPSHOT_SCHEMA_VERSION,
                library_id: "lib-1".to_string(),
                index_generation: 1,
                generated_at: "2026-12-24T00:00:00Z".to_string(),
                documents: vec![document],
            },
            &ocr_req,
        )
        .unwrap();
        assert_eq!(without_ocr.total_matched, 0);

        let mut phrase_doc = doc("asset-2", "version-2");
        phrase_doc.title = "shared".to_string();
        phrase_doc.summary = "shared ember".to_string();
        let snapshot = SnapshotFile {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            library_id: "lib-1".to_string(),
            index_generation: 1,
            generated_at: "2026-12-24T00:00:00Z".to_string(),
            documents: vec![phrase_doc],
        };
        let mut phrase_req = request("lib-1", 1, vec![("asset-2", "version-2")]);
        phrase_req.terms = vec!["shared".to_string(), "ember".to_string()];
        phrase_req.query_units = Some(vec![
            SearchServiceQueryUnit {
                term: "shared".to_string(),
                factor: 100,
            },
            SearchServiceQueryUnit {
                term: "ember".to_string(),
                factor: 100,
            },
            SearchServiceQueryUnit {
                term: "shared ember".to_string(),
                factor: 120,
            },
        ]);
        let scored = evaluate_request(&snapshot, &phrase_req).unwrap();
        // title(10)*100 + 1*10*10; summary(4)*(100+100+120) + 3*4*10
        assert_eq!(scored.results[0].score, 1100 + (440 + 440 + 520));
        assert_eq!(
            scored.results[0].matched_terms,
            vec![
                "shared".to_string(),
                "ember".to_string(),
                "shared ember".to_string()
            ]
        );
    }

    #[test]
    fn literal_filename_controls_result_order() {
        let mut first = doc("asset-a", "version-1");
        first.filename = "target.md".to_string();
        first.title = String::new();
        first.summary = String::new();
        first.description = String::new();
        first.tags.clear();
        let mut second = doc("asset-b", "version-2");
        second.filename = "other.md".to_string();
        second.title = "target.md target.md".to_string();
        second.summary = String::new();
        second.description = String::new();
        second.tags.clear();
        let snapshot = SnapshotFile {
            schema_version: SNAPSHOT_SCHEMA_VERSION,
            library_id: "lib-1".to_string(),
            index_generation: 1,
            generated_at: "2026-12-24T00:00:00Z".to_string(),
            documents: vec![first, second],
        };
        let mut req = request(
            "lib-1",
            1,
            vec![("asset-a", "version-1"), ("asset-b", "version-2")],
        );
        req.terms = vec!["target.md".to_string()];
        req.literal_filename = Some("target.md".to_string());
        let response = evaluate_request(&snapshot, &req).unwrap();
        assert_eq!(response.results[0].asset_id, "asset-a");
    }

    #[test]
    fn prepared_cache_reloads_on_fingerprint_change_and_retries_races() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("snapshot.json");
        let write = |value: &str| {
            let snapshot = SnapshotFile {
                schema_version: SNAPSHOT_SCHEMA_VERSION,
                library_id: "lib-1".to_string(),
                index_generation: 1,
                generated_at: "2026-12-24T00:00:00Z".to_string(),
                documents: vec![{
                    let mut d = doc("asset-1", "version-1");
                    d.title = value.to_string();
                    d
                }],
            };
            fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
        };
        write("Quartz First");
        let cache = SnapshotCache::new(path.clone());
        let first = cache.current().unwrap();
        let cached = cache.current().unwrap();
        assert!(
            Arc::ptr_eq(&first, &cached),
            "unchanged file must reuse cache"
        );
        assert_eq!(
            first.documents["asset-1"]["version-1"].title,
            "quartz first"
        );
        write("Quartz Second");
        let second = cache.current().unwrap();
        assert_eq!(
            second.documents["asset-1"]["version-1"].title,
            "quartz second"
        );

        let stop = Arc::new(AtomicBool::new(false));
        let written = Arc::new(AtomicUsize::new(0));
        let writer_path = path.clone();
        let writer_stop = Arc::clone(&stop);
        let writer_written = Arc::clone(&written);
        let writer = thread::spawn(move || {
            let mut index = 0u64;
            while !writer_stop.load(Ordering::SeqCst) {
                let snapshot = SnapshotFile {
                    schema_version: SNAPSHOT_SCHEMA_VERSION,
                    library_id: "lib-1".to_string(),
                    index_generation: 1,
                    generated_at: "2026-12-24T00:00:00Z".to_string(),
                    documents: vec![{
                        let mut d = doc("asset-1", "version-1");
                        d.title = format!("Quartz Gen {index}");
                        d
                    }],
                };
                let tmp_path = writer_path.with_extension(format!("tmp-{index}"));
                fs::write(&tmp_path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
                let _ = fs::rename(&tmp_path, &writer_path);
                writer_written.store((index + 1) as usize, Ordering::SeqCst);
                index += 1;
                thread::sleep(Duration::from_millis(2));
            }
        });
        let wait_deadline = Instant::now() + Duration::from_secs(5);
        while written.load(Ordering::SeqCst) < 3 {
            assert!(
                Instant::now() < wait_deadline,
                "writer did not replace snapshot"
            );
            thread::sleep(Duration::from_millis(2));
        }
        for _ in 0..20 {
            let loaded = cache.current().unwrap();
            assert!(
                loaded.documents["asset-1"]["version-1"]
                    .title
                    .starts_with("quartz gen")
            );
        }
        stop.store(true, Ordering::SeqCst);
        writer.join().unwrap();
        write("Quartz Final");
        let final_snapshot = cache.current().unwrap();
        assert_eq!(
            final_snapshot.documents["asset-1"]["version-1"].title,
            "quartz final"
        );
    }
}

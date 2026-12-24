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
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

/// Snapshot format version written by Core and required by `shiori-search`.
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 1;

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

/// Server-side per-connection read/write timeout.
pub const SERVICE_IO_TIMEOUT: Duration = Duration::from_millis(2000);
/// Client connect timeout used by Core.
pub const CLIENT_CONNECT_TIMEOUT: Duration = Duration::from_millis(1000);
/// Client read/write timeout used by Core.
pub const CLIENT_IO_TIMEOUT: Duration = Duration::from_millis(1500);

pub const SERVICE_ERROR_INVALID_REQUEST: &str = "invalid_request";
pub const SERVICE_ERROR_REQUEST_TOO_LARGE: &str = "request_too_large";
pub const SERVICE_ERROR_RESPONSE_TOO_LARGE: &str = "response_too_large";
pub const SERVICE_ERROR_SNAPSHOT_UNAVAILABLE: &str = "snapshot_unavailable";
pub const SERVICE_ERROR_SNAPSHOT_STALE: &str = "snapshot_stale";
pub const SERVICE_ERROR_SERVER_BUSY: &str = "server_busy";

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

/// Request sent by Core for one query's visible candidate range and terms.
/// `terms` are the normalized lexical query units (terms, phrase and
/// controlled-term aliases) Core derived for this query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchServiceRequest {
    pub library_id: String,
    pub index_generation: u64,
    pub terms: Vec<String>,
    pub candidate_ids: Vec<SearchServiceCandidateRef>,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchServiceCandidateRef {
    pub asset_id: String,
    pub version_id: String,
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

/// Deterministic lexical scoring over derived document fields. Field weights
/// mirror Core's in-process lexical evaluator; each request term contributes
/// with the same base factor so single-term ranking matches in-process order.
pub fn score_document(terms: &[String], doc: &SnapshotDocument) -> Option<ScoredDocument> {
    if terms.is_empty() {
        return None;
    }
    let tags_text = normalize_text(&format!("{} {}", doc.tags.join(" "), doc.aliases.join(" ")));
    let fields: [(&str, i64); 9] = [
        (&doc.title, 10),
        (&tags_text, 8),
        (&doc.filename, 6),
        (&doc.summary, 4),
        (&doc.semantic_tags.join(" "), 5),
        (&doc.description, 2),
        (&doc.semantic_summary, 3),
        (&doc.semantic_description, 2),
        (&doc.semantic_scenes.join(" "), 3),
    ];
    let normalized_fields: Vec<(String, i64)> = fields
        .iter()
        .map(|(text, weight)| (normalize_text(text), *weight))
        .collect();
    let normalized_ocr: Vec<String> = doc.ocr.iter().map(|text| normalize_text(text)).collect();
    let normalized_content: Vec<String> = doc
        .content
        .iter()
        .map(|text| normalize_text(text))
        .collect();
    let mut score: i64 = 0;
    let mut matched_terms: Vec<String> = Vec::new();
    for term in terms {
        let needle = normalize_text(term);
        if needle.is_empty() {
            continue;
        }
        let mut matched = false;
        for (field_text, weight) in &normalized_fields {
            if field_text.is_empty() {
                continue;
            }
            if let Some(occurrences) = occurrence_count(field_text, &needle) {
                let occurrences = occurrences.min(4) as i64;
                matched = true;
                score += weight * 100 + occurrences * weight * 10;
            }
        }
        for text in &normalized_ocr {
            if text.is_empty() {
                continue;
            }
            if let Some(occurrences) = occurrence_count(text, &needle) {
                let occurrences = occurrences.min(4) as i64;
                matched = true;
                score += 7 * 100 + occurrences * 7 * 10;
            }
        }
        for text in &normalized_content {
            if text.is_empty() {
                continue;
            }
            if let Some(occurrences) = occurrence_count(text, &needle) {
                let occurrences = occurrences.min(4) as i64;
                matched = true;
                score += 3 * 100 + occurrences * 3 * 10;
            }
        }
        if matched && matched_terms.len() < MAX_MATCHED_TERMS && !matched_terms.contains(&needle) {
            matched_terms.push(needle);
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

fn id_valid(value: &str) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= MAX_SERVICE_ID_CHARS
        && !value.chars().any(char::is_control)
}

/// Validates request structure and limits before touching the snapshot.
pub fn validate_request(request: &SearchServiceRequest) -> Result<Vec<String>, ServiceError> {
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
    normalize_request_terms(&request.terms)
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

/// Evaluates one request against a loaded snapshot. Only documents whose exact
/// `(asset_id, version_id)` appears in `candidate_ids` can be returned.
pub fn evaluate_request(
    snapshot: &SnapshotFile,
    request: &SearchServiceRequest,
) -> Result<SearchServiceSuccessResponse, ServiceError> {
    let terms = validate_request(request)?;
    if snapshot.library_id != request.library_id
        || snapshot.index_generation != request.index_generation
    {
        return Err(ServiceError::stale());
    }
    let docs: HashMap<(&str, &str), &SnapshotDocument> = snapshot
        .documents
        .iter()
        .map(|doc| ((doc.asset_id.as_str(), doc.version_id.as_str()), doc))
        .collect();
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    for candidate in &request.candidate_ids {
        let key = (candidate.asset_id.as_str(), candidate.version_id.as_str());
        if !seen.insert(key) {
            continue;
        }
        let Some(document) = docs.get(&key) else {
            continue;
        };
        if let Some(scored) = score_document(&terms, document) {
            results.push(SearchServiceResultRow {
                asset_id: candidate.asset_id.clone(),
                version_id: candidate.version_id.clone(),
                score: scored.score,
                matched_terms: scored.matched_terms,
            });
        }
    }
    results.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.asset_id.cmp(&right.asset_id))
            .then_with(|| left.version_id.cmp(&right.version_id))
    });
    let total_matched = results.len() as u64;
    let limit = request.limit as usize;
    let truncated = results.len() > limit;
    results.truncate(limit);
    Ok(SearchServiceSuccessResponse {
        ok: true,
        library_id: snapshot.library_id.clone(),
        index_generation: snapshot.index_generation,
        results,
        total_matched,
        truncated,
    })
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

struct SnapshotCache {
    path: PathBuf,
    fingerprint: Option<FileFingerprint>,
    snapshot: Option<Arc<SnapshotFile>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileFingerprint {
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

impl SnapshotCache {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            fingerprint: None,
            snapshot: None,
        }
    }

    fn current(&mut self) -> Result<Arc<SnapshotFile>, SnapshotLoadError> {
        let before = fingerprint(&self.path).map_err(|error| {
            SnapshotLoadError::new(if error.kind() == io::ErrorKind::NotFound {
                SnapshotLoadErrorKind::Missing
            } else {
                SnapshotLoadErrorKind::Unreadable
            })
        })?;
        if let (Some(cached), Some(snapshot)) = (self.fingerprint, &self.snapshot)
            && cached == before
        {
            return Ok(Arc::clone(snapshot));
        }
        let snapshot = Arc::new(load_snapshot_file(&self.path)?);
        let after = fingerprint(&self.path).unwrap_or(before);
        self.fingerprint = Some(after);
        self.snapshot = Some(Arc::clone(&snapshot));
        Ok(snapshot)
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

fn read_line_limited(stream: &mut TcpStream, max: usize) -> Result<Option<Vec<u8>>, ()> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = match stream.read(&mut chunk) {
            Ok(0) => {
                if buffer.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(buffer));
            }
            Ok(read) => read,
            Err(error)
                if error.kind() == io::ErrorKind::Interrupted
                    || error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut =>
            {
                return Err(());
            }
            Err(_) => return Err(()),
        };
        let slice = &chunk[..read];
        if let Some(offset) = slice.iter().position(|byte| *byte == b'\n') {
            if buffer.len() + offset > max {
                return Err(());
            }
            buffer.extend_from_slice(&slice[..offset]);
            if buffer.last() == Some(&b'\r') {
                buffer.pop();
            }
            return Ok(Some(buffer));
        }
        if buffer.len() + read > max {
            return Err(());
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

fn handle_connection(mut stream: TcpStream, cache: Arc<Mutex<SnapshotCache>>) {
    let _ = stream.set_read_timeout(Some(SERVICE_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SERVICE_IO_TIMEOUT));
    let _ = stream.set_nodelay(true);
    let line = match read_line_limited(&mut stream, MAX_SERVICE_REQUEST_BYTES) {
        Ok(Some(line)) => line,
        Ok(None) => return,
        Err(()) => {
            let _ = write_response(
                &mut stream,
                &error_json(&ServiceError::new(
                    SERVICE_ERROR_REQUEST_TOO_LARGE,
                    "request line is missing or exceeds the size limit",
                )),
            );
            return;
        }
    };
    if line.len() > MAX_SERVICE_REQUEST_BYTES {
        let _ = write_response(
            &mut stream,
            &error_json(&ServiceError::new(
                SERVICE_ERROR_REQUEST_TOO_LARGE,
                "request exceeds the size limit",
            )),
        );
        return;
    }
    let request: SearchServiceRequest = match serde_json::from_slice(&line) {
        Ok(request) => request,
        Err(_) => {
            let _ = write_response(
                &mut stream,
                &error_json(&ServiceError::invalid("request is not valid JSON")),
            );
            return;
        }
    };
    if let Err(error) = validate_request(&request) {
        let _ = write_response(&mut stream, &error_json(&error));
        return;
    }
    let snapshot = {
        let mut guard = match cache.lock() {
            Ok(guard) => guard,
            Err(_) => {
                let _ = write_response(&mut stream, &error_json(&ServiceError::unavailable()));
                return;
            }
        };
        guard.current()
    };
    let response = match snapshot {
        Ok(snapshot) => match evaluate_request(&snapshot, &request) {
            Ok(response) => serde_json::to_string(&response).ok(),
            Err(error) => Some(error_json(&error)),
        },
        Err(error) => Some(error_json(&ServiceError::new(
            error.code(),
            error.message(),
        ))),
    };
    if let Some(body) = response {
        let _ = write_response(&mut stream, &body);
    } else {
        let _ = write_response(
            &mut stream,
            &error_json(&ServiceError::invalid("response encoding failed")),
        );
    }
}

/// Writes the ready file atomically with private permissions using the actual
/// bound address (`IP:PORT\n`).
pub fn write_ready_file(path: &Path, bound: SocketAddr) -> io::Result<()> {
    let contents = format!("{bound}\n");
    crate::fsutil::write_atomic_private(path, contents.as_bytes())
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
    let cache = Arc::new(Mutex::new(SnapshotCache::new(snapshot_path.to_path_buf())));
    let active = Arc::new(AtomicUsize::new(0));
    let result = loop {
        if stop.load(Ordering::SeqCst) {
            break Ok(());
        }
        match listener.accept() {
            Ok((stream, _peer)) => {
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
                        handle_connection(stream, cache);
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
            candidate_ids: candidates
                .into_iter()
                .map(|(asset_id, version_id)| SearchServiceCandidateRef {
                    asset_id: asset_id.to_string(),
                    version_id: version_id.to_string(),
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
        assert_eq!(header.schema_version, 1);
    }
}

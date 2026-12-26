//! Independent read access rules applied to loaded snapshots.

use std::collections::BTreeSet;

use rusqlite::Connection;
use shiori_api::{ApiError, ErrorCode, ProcessingState, SearchFilters};

use super::documents::{apply_ocr_to_doc, apply_semantic_to_doc, build_lexical_doc};
use super::snapshot::Snapshot;
use crate::access::AccessScope;

// ---------------------------------------------------------------------------
// Independent read access applied to loaded snapshots
// ---------------------------------------------------------------------------
pub(super) fn field_out_of_scope(field: &str) -> ApiError {
    ApiError::new(ErrorCode::OutOfScope, "field is not readable")
        .with_detail("field", field)
        .with_detail("reason", "field_out_of_scope")
}

/// Loads a snapshot from authority rows and filters it by the caller's read
/// scope. Hidden assets are removed before any route runs; hidden metadata,
/// derived suggestions and OCR are removed from documents and cards.
pub(crate) fn apply_access_to_snapshot(
    conn: &Connection,
    snapshot: &mut Snapshot,
    scope: &AccessScope,
) -> Result<(), ApiError> {
    snapshot.access_generation = crate::storage::store::access_generation(conn)?;
    if scope.is_unrestricted() {
        for candidate in &mut snapshot.candidates {
            candidate.readable_fields = None;
        }
        return Ok(());
    }
    let aliases = snapshot.aliases.clone();
    let mut kept = Vec::with_capacity(snapshot.candidates.len());
    let mut lexical_indexed = 0u64;
    let mut semantic_indexed = 0u64;
    let mut semantic_partial = 0u64;
    let mut derived_features_indexed = 0u64;
    let mut text_vector_indexed = 0u64;
    let mut visual_vector_indexed = 0u64;
    for mut candidate in snapshot.candidates.drain(..) {
        let asset_id = candidate.asset_id.clone();
        let placement = candidate.placement_path.clone();
        if !scope.can_read_asset(&asset_id, &placement) {
            continue;
        }
        let mut readable = BTreeSet::new();
        for name in crate::access::ACCESS_FIELD_NAMES {
            if scope.can_read_field(&asset_id, &placement, name) {
                readable.insert((*name).to_string());
            }
        }
        scope.filter_metadata_fields(conn, &asset_id, &placement, &mut candidate.metadata)?;
        let original_ocr = std::mem::take(&mut candidate.doc.ocr);
        let original_content = std::mem::take(&mut candidate.doc.content);
        let filename = candidate.doc.filename.clone();
        let mut doc = build_lexical_doc(filename, &candidate.metadata, &aliases);
        // Document/bundle content text is part of the readable resource, not
        // an optional metadata field; OCR frame units follow the `ocr` field
        // gate while subtitles and transcripts stay with the resource.
        doc.content = original_content;
        if !readable.contains("ocr") {
            doc.content.retain(|unit| unit.kind != "ocr_frame");
        }
        if readable.contains("machine_suggestions") {
            doc = apply_semantic_to_doc(doc, candidate.semantic.as_ref());
        } else {
            candidate.semantic = None;
        }
        if readable.contains("ocr") {
            doc = apply_ocr_to_doc(doc, &original_ocr);
        }
        candidate.doc = doc;
        let text_dependencies = [
            "title",
            "summary",
            "description",
            "category",
            "series",
            "applicable_scenes",
            "avoid_scenes",
            "notes",
            "tags",
            "ocr",
            "machine_suggestions",
        ];
        if text_dependencies
            .iter()
            .any(|field| !readable.contains(*field))
        {
            candidate.text_vector = None;
        }
        if candidate.search_index_state == ProcessingState::Ready {
            lexical_indexed += 1;
        }
        if candidate.semantic.is_some() {
            semantic_indexed += 1;
            if candidate
                .semantic
                .as_ref()
                .is_some_and(|evidence| !evidence.coverage_complete)
            {
                semantic_partial += 1;
            }
        }
        if candidate.derived.is_some() {
            derived_features_indexed += 1;
        }
        if candidate.text_vector.is_some() {
            text_vector_indexed += 1;
        }
        if !candidate.visual_vectors.is_empty() {
            visual_vector_indexed += 1;
        }
        candidate.readable_fields = Some(readable);
        kept.push(candidate);
    }
    snapshot.total_active = kept.len() as u64;
    snapshot.lexical_indexed = lexical_indexed;
    snapshot.semantic_indexed = semantic_indexed;
    snapshot.semantic_partial = semantic_partial;
    snapshot.derived_features_indexed = derived_features_indexed;
    snapshot.text_vector_indexed = text_vector_indexed;
    snapshot.visual_vector_indexed = visual_vector_indexed;
    snapshot.candidates = kept;
    Ok(())
}

/// Validates explicit field-scoped filters against the principal's read
/// scope before any retrieval route or provider call runs.
pub(crate) fn validate_search_filters_for_access(
    conn: &Connection,
    scope: &AccessScope,
    filters: &SearchFilters,
) -> Result<(), ApiError> {
    if scope.is_unrestricted() {
        return Ok(());
    }
    let require_field = |field: &str| -> Result<(), ApiError> {
        if scope.field_potentially_readable(field) {
            Ok(())
        } else {
            Err(field_out_of_scope(field))
        }
    };
    if let Some(fields) = &filters.missing_fields {
        for field in fields {
            require_field(field)?;
        }
    }
    if filters.tags.is_some() {
        require_field("tags")?;
    }
    if filters.series.is_some() {
        require_field("series")?;
    }
    if filters.category.is_some() {
        require_field("category")?;
    }
    if let Some(ids) = &filters.collection_ids {
        if !scope.field_potentially_readable("collections") {
            return Err(field_out_of_scope("collections"));
        }
        for collection_id in ids {
            if !scope.can_read_collection(collection_id) {
                return Err(
                    ApiError::new(ErrorCode::OutOfScope, "collection is not readable")
                        .with_detail("field", "collection_ids")
                        .with_detail("reason", "collection_out_of_scope")
                        .with_detail("collection_id", collection_id.clone()),
                );
            }
        }
    }
    if filters.rights_status.is_some() {
        require_field("valid_until")?;
    }
    if filters.rights_review_status.is_some() {
        require_field("review_status")?;
    }
    if filters.rights_license_scope.is_some() {
        require_field("license_scope")?;
    }
    if filters.rights_responsible_party.is_some() {
        require_field("responsible_party")?;
    }
    if let Some(fields) = &filters.rights_missing_fields {
        for field in fields {
            require_field(field)?;
        }
    }
    let _ = conn;
    Ok(())
}

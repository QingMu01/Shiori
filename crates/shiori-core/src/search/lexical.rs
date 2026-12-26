//! Lexical matching, OCR hits and content locators.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use shiori_api::{HitReason, HitReasonKind, TimedHitBasis, TimedMatch, TimedTrackKind};

use super::snapshot::{AliasGroup, Candidate, ocr_entry_key};
use crate::search::search_service::MAX_MATCHED_TERMS;

// ---------------------------------------------------------------------------
// Lexical matching
// ---------------------------------------------------------------------------
pub(super) fn normalize_text(input: &str) -> String {
    crate::search::search_service::normalize_text(input)
}

pub(super) fn is_query_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            ',' | '，'
                | '.'
                | '。'
                | ';'
                | '；'
                | ':'
                | '：'
                | '/'
                | '\\'
                | '|'
                | '('
                | ')'
                | '（'
                | '）'
                | '['
                | ']'
                | '【'
                | '】'
                | '"'
                | '“'
                | '”'
                | '\''
                | '‘'
                | '’'
                | '!'
                | '！'
                | '?'
                | '？'
                | '<'
                | '>'
        )
}

pub(super) fn parse_query_terms(query: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    for ch in query.chars() {
        if is_query_delimiter(ch) {
            if !current.trim().is_empty() {
                terms.push(current.trim().to_string());
            }
            current.clear();
        } else {
            current.push(ch);
        }
    }
    if !current.trim().is_empty() {
        terms.push(current.trim().to_string());
    }
    let mut seen = HashSet::new();
    terms.retain(|term| seen.insert(term.to_lowercase()));
    terms
}

pub(super) struct QueryUnit {
    pub(super) needle: String,
    pub(super) factor: i64,
}

pub(super) fn build_query_units(
    query: Option<&str>,
    terms: &[String],
    groups: &[AliasGroup],
) -> Vec<QueryUnit> {
    let mut units: Vec<QueryUnit> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |needle: &str, factor: i64| {
        let normalized = normalize_text(needle);
        if normalized.is_empty() {
            return;
        }
        if seen.insert(normalized.clone()) {
            units.push(QueryUnit {
                needle: normalized,
                factor,
            });
        }
    };
    for term in terms {
        let normalized = normalize_text(term);
        if normalized.is_empty() {
            continue;
        }
        add(&normalized, 100);
        for group in groups {
            if group.matches_normalized(&normalized) {
                for form in group.all_forms() {
                    add(form, 90);
                }
            }
        }
    }
    if let Some(raw) = query {
        let phrase = normalize_text(raw);
        if !phrase.is_empty() && terms.len() > 1 {
            add(&phrase, 120);
        }
        if !phrase.is_empty() {
            for group in groups {
                if group.matches_normalized(&phrase) {
                    for form in group.all_forms() {
                        add(form, 80);
                    }
                }
            }
        }
    }
    units
}

#[derive(Default)]
pub(super) struct OcrHit {
    pub(super) score: i64,
    pub(super) reasons: Vec<HitReason>,
}

#[derive(Default)]
pub(super) struct LexicalHit {
    pub(super) score: i64,
    pub(super) shared_score: i64,
    pub(super) shared_reasons: Vec<HitReason>,
    pub(super) ocr_reasons: Vec<HitReason>,
    pub(super) ocr_by_frame: HashMap<String, OcrHit>,
    pub(super) best_ocr_frame: Option<String>,
    pub(super) content_locations: Vec<shiori_api::ContentLocation>,
    pub(super) timed_matches: Vec<TimedMatch>,
}

pub(super) fn evaluate_lexical(
    candidate: &Candidate,
    query_phrase: &str,
    terms: &[String],
    groups: &[AliasGroup],
) -> LexicalHit {
    let units = build_query_units(Some(query_phrase), terms, groups);
    if units.is_empty() {
        return LexicalHit::default();
    }
    let doc = &candidate.doc;
    let tags_text = normalize_text(&format!("{} {}", doc.tags.join(" "), doc.aliases.join(" ")));
    let fields: [(&str, String, i64, HitReasonKind); 9] = [
        (
            "title",
            normalize_text(&doc.title),
            10,
            HitReasonKind::Lexical,
        ),
        ("tags", tags_text, 8, HitReasonKind::Lexical),
        (
            "filename",
            normalize_text(&doc.filename),
            6,
            HitReasonKind::Lexical,
        ),
        (
            "summary",
            normalize_text(&doc.summary),
            4,
            HitReasonKind::Lexical,
        ),
        (
            "semantic_tags",
            normalize_text(&doc.semantic_tags.join(" ")),
            5,
            HitReasonKind::Semantic,
        ),
        (
            "description",
            normalize_text(&doc.description),
            2,
            HitReasonKind::Lexical,
        ),
        (
            "semantic_summary",
            normalize_text(&doc.semantic_summary),
            3,
            HitReasonKind::Semantic,
        ),
        (
            "semantic_description",
            normalize_text(&doc.semantic_description),
            2,
            HitReasonKind::Semantic,
        ),
        (
            "semantic_scenes",
            normalize_text(&doc.semantic_scenes.join(" ")),
            3,
            HitReasonKind::Semantic,
        ),
    ];
    let mut matched: Vec<Option<Vec<String>>> = vec![None; fields.len()];
    let mut ocr_matched: Vec<Vec<String>> = vec![Vec::new(); doc.ocr.len()];
    let mut ocr_scores: Vec<i64> = vec![0; doc.ocr.len()];
    let mut content_matched: Vec<Vec<String>> = vec![Vec::new(); doc.content.len()];
    let mut content_scores: Vec<i64> = vec![0; doc.content.len()];
    let mut score: i64 = 0;
    for unit in &units {
        for (index, (_, field_text, weight, _)) in fields.iter().enumerate() {
            if field_text.contains(&unit.needle) {
                let occurrences = field_text.matches(&unit.needle).count() as i64;
                score += weight * unit.factor;
                score += occurrences.min(4) * weight * 10;
                if occurrences > 0 {
                    let entry = matched[index].get_or_insert_with(Vec::new);
                    if !entry.contains(&unit.needle) && entry.len() < 3 {
                        entry.push(unit.needle.clone());
                    }
                }
            }
        }
        for (ocr_index, entry) in doc.ocr.iter().enumerate() {
            let field_text = normalize_text(&entry.text);
            if field_text.is_empty() {
                continue;
            }
            if field_text.contains(&unit.needle) {
                let occurrences = field_text.matches(&unit.needle).count() as i64;
                let entry_score = 7 * unit.factor + occurrences.min(4) * 7 * 10;
                score += entry_score;
                ocr_scores[ocr_index] += entry_score;
                let entry = &mut ocr_matched[ocr_index];
                if !entry.contains(&unit.needle) && entry.len() < 3 {
                    entry.push(unit.needle.clone());
                }
            }
        }
        for (content_index, entry) in doc.content.iter().enumerate() {
            let field_text = normalize_text(&entry.text);
            if field_text.is_empty() {
                continue;
            }
            if field_text.contains(&unit.needle) {
                let occurrences = field_text.matches(&unit.needle).count() as i64;
                let entry_score = 3 * unit.factor + occurrences.min(4) * 3 * 10;
                score += entry_score;
                content_scores[content_index] += entry_score;
                let needles = &mut content_matched[content_index];
                if !needles.contains(&unit.needle) && needles.len() < 3 {
                    needles.push(unit.needle.clone());
                }
            }
        }
    }
    if score <= 0 {
        return LexicalHit::default();
    }
    let mut reasons = Vec::new();
    for (index, (field_name, _, _, kind)) in fields.iter().enumerate() {
        if let Some(needles) = &matched[index]
            && !needles.is_empty()
        {
            reasons.push(HitReason {
                kind: *kind,
                field: (*field_name).to_string(),
                detail: format!("{} matches {}", field_name, needles.join(", ")),
            });
        }
    }
    let mut hit = LexicalHit {
        score,
        shared_score: score - ocr_scores.iter().sum::<i64>(),
        shared_reasons: reasons,
        ..Default::default()
    };
    let mut ocr_order: Vec<usize> = (0..doc.ocr.len())
        .filter(|index| !ocr_matched[*index].is_empty())
        .collect();
    ocr_order.sort_by(|left, right| {
        ocr_scores[*right]
            .cmp(&ocr_scores[*left])
            .then_with(|| doc.ocr[*left].frame_key.cmp(&doc.ocr[*right].frame_key))
            .then_with(|| doc.ocr[*left].region.y.cmp(&doc.ocr[*right].region.y))
            .then_with(|| doc.ocr[*left].region.x.cmp(&doc.ocr[*right].region.x))
            .then_with(|| {
                doc.ocr[*left]
                    .region
                    .width
                    .cmp(&doc.ocr[*right].region.width)
            })
            .then_with(|| {
                doc.ocr[*left]
                    .region
                    .height
                    .cmp(&doc.ocr[*right].region.height)
            })
    });
    for ocr_index in ocr_order {
        let needles = &ocr_matched[ocr_index];
        let entry = &doc.ocr[ocr_index];
        let region = entry.region;
        let frame = hit.ocr_by_frame.entry(ocr_entry_key(entry)).or_default();
        frame.score += ocr_scores[ocr_index];
        if frame.reasons.len() >= 32 {
            continue;
        }
        let reason = HitReason {
            kind: HitReasonKind::Lexical,
            field: format!(
                "ocr:{}@{},{},{},{}",
                entry.frame_key, region.x, region.y, region.width, region.height
            ),
            detail: format!(
                "ocr frame {} region ({},{},{},{}) matches {}",
                entry.frame_key,
                region.x,
                region.y,
                region.width,
                region.height,
                needles.join(", ")
            ),
        };
        if hit.ocr_reasons.len() < 32 {
            hit.ocr_reasons.push(reason.clone());
        }
        frame.reasons.push(reason);
    }
    let mut content_order: Vec<usize> = (0..doc.content.len())
        .filter(|index| !content_matched[*index].is_empty())
        .collect();
    content_order.sort_by(|left, right| {
        content_scores[*right]
            .cmp(&content_scores[*left])
            .then_with(|| {
                doc.content[*left]
                    .order_index
                    .cmp(&doc.content[*right].order_index)
            })
            .then_with(|| doc.content[*left].unit_id.cmp(&doc.content[*right].unit_id))
    });
    for content_index in content_order.into_iter().take(32) {
        let entry = &doc.content[content_index];
        let needles = &content_matched[content_index];
        let snippet = content_snippet(
            &entry.text,
            needles.first().map(String::as_str).unwrap_or(""),
        );
        let timed_track_id = entry.track_id.clone().or_else(|| {
            entry
                .locator
                .get("track_id")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        let timed_start = entry
            .start_ms
            .or_else(|| entry.locator.get("start_ms").and_then(Value::as_u64));
        let timed_end = entry
            .end_ms
            .or_else(|| entry.locator.get("end_ms").and_then(Value::as_u64));
        hit.content_locations.push(shiori_api::ContentLocation {
            unit_id: entry.unit_id.clone(),
            kind: entry.kind.clone(),
            locator: entry.locator.clone(),
            snippet,
            text_sha256: entry.text_sha256.clone(),
            file_role: entry.file_role,
            ordinal: entry.ordinal,
            relative_path: entry.relative_path.clone(),
            track_id: timed_track_id.clone(),
            start_ms: timed_start,
            end_ms: timed_end,
        });
        if let (Some(track_id), Some(start_ms), Some(end_ms)) =
            (timed_track_id, timed_start, timed_end)
        {
            let basis = match entry.kind.as_str() {
                "subtitle_cue" => Some((TimedHitBasis::Subtitle, TimedTrackKind::Subtitle)),
                "transcript_segment" => Some((TimedHitBasis::Transcript, TimedTrackKind::Audio)),
                "ocr_frame" => Some((TimedHitBasis::Ocr, TimedTrackKind::Video)),
                _ => None,
            };
            if let Some((hit_basis, track_kind)) = basis {
                let frame_key = entry
                    .locator
                    .get("frame_key")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if !hit
                    .timed_matches
                    .iter()
                    .any(|existing| existing.unit_id.as_deref() == Some(entry.unit_id.as_str()))
                {
                    hit.timed_matches.push(TimedMatch {
                        track_id,
                        track_kind,
                        start_ms,
                        end_ms,
                        hit_basis,
                        frame_key,
                        source_pts_ticks: None,
                        time_base: None,
                        unit_id: Some(entry.unit_id.clone()),
                        similarity: None,
                    });
                }
            }
        }
        if hit.shared_reasons.len() < 32 {
            hit.shared_reasons.push(HitReason {
                kind: HitReasonKind::Content,
                field: format!("content:{}", entry.kind),
                detail: format!(
                    "content {} at {} matches {}",
                    entry.kind,
                    locator_summary(&entry.locator),
                    needles.join(", ")
                ),
            });
        }
    }
    hit.best_ocr_frame = hit
        .ocr_by_frame
        .iter()
        .max_by(|(key_a, a), (key_b, b)| a.score.cmp(&b.score).then_with(|| key_b.cmp(key_a)))
        .map(|(key, _)| key.clone());
    hit
}

pub(super) fn locally_matched_terms(candidate: &Candidate, units: &[QueryUnit]) -> Vec<String> {
    let doc = &candidate.doc;
    let tags_text = normalize_text(&format!("{} {}", doc.tags.join(" "), doc.aliases.join(" ")));
    let field_texts = [
        normalize_text(&doc.title),
        tags_text,
        normalize_text(&doc.filename),
        normalize_text(&doc.summary),
        normalize_text(&doc.semantic_tags.join(" ")),
        normalize_text(&doc.description),
        normalize_text(&doc.semantic_summary),
        normalize_text(&doc.semantic_description),
        normalize_text(&doc.semantic_scenes.join(" ")),
    ];
    let ocr_texts: Vec<String> = doc
        .ocr
        .iter()
        .map(|entry| normalize_text(&entry.text))
        .filter(|text| !text.is_empty())
        .collect();
    let content_texts: Vec<String> = doc
        .content
        .iter()
        .map(|entry| normalize_text(&entry.text))
        .filter(|text| !text.is_empty())
        .collect();
    let mut matched_terms = Vec::new();
    for unit in units {
        let needle = &unit.needle;
        let matched = field_texts
            .iter()
            .any(|text| !text.is_empty() && text.contains(needle))
            || ocr_texts.iter().any(|text| text.contains(needle))
            || content_texts.iter().any(|text| text.contains(needle));
        if matched
            && matched_terms.len() < MAX_MATCHED_TERMS
            && !matched_terms.iter().any(|term| term == needle)
        {
            matched_terms.push(needle.clone());
        }
    }
    matched_terms
}

fn locator_summary(locator: &Value) -> String {
    let Some(object) = locator.as_object() else {
        return "{}".to_string();
    };
    let mut parts = Vec::new();
    for key in [
        "kind",
        "page",
        "paragraph",
        "sheet",
        "row",
        "column",
        "cell",
        "index",
        "start_ms",
        "end_ms",
        "track_id",
        "frame_key",
        "path",
        "tag",
        "entry_index",
        "line",
        "line_start",
        "line_end",
        "level",
    ] {
        if let Some(value) = object.get(key) {
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let text: String = text.chars().take(48).collect();
            parts.push(format!("{key}={text}"));
        }
    }
    if parts.is_empty() {
        "{}".to_string()
    } else {
        format!("({})", parts.join(", "))
    }
}

/// Finds `needle` case-insensitively and returns the starting Unicode scalar
/// index in the original text. Lowercasing can expand or shrink UTF-8 byte
/// lengths (for example `İ` and `K`), so offsets from the folded text cannot
/// be used to slice the original.
fn find_case_insensitive_char_index(text: &str, needle: &str) -> Option<usize> {
    let needle_lower = needle.to_lowercase();
    if needle_lower.is_empty() {
        return None;
    }
    let mut folded = String::with_capacity(text.len());
    for ch in text.chars() {
        for lower in ch.to_lowercase() {
            folded.push(lower);
        }
    }
    let byte_index = folded.find(&needle_lower)?;
    let mut folded_bytes = 0usize;
    for (orig_index, ch) in text.chars().enumerate() {
        if folded_bytes >= byte_index {
            return Some(orig_index);
        }
        for lower in ch.to_lowercase() {
            let next = folded_bytes + lower.len_utf8();
            if byte_index < next {
                return Some(orig_index);
            }
            folded_bytes = next;
        }
    }
    None
}

pub(super) fn content_snippet(text: &str, needle: &str) -> String {
    let max_chars = 240usize;
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return text.to_string();
    }
    let start_char = match find_case_insensitive_char_index(text, needle) {
        Some(char_index) => char_index.saturating_sub(60),
        None => 0,
    };
    let snippet: String = text.chars().skip(start_char).take(max_chars).collect();
    if start_char > 0 {
        format!("…{snippet}")
    } else if total_chars > max_chars {
        format!("{snippet}…")
    } else {
        snippet
    }
}

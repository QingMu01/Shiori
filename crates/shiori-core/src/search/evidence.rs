//! Hit reasons: intent evidence, derived-feature reasons and understanding notes.

use shiori_api::{AssetClass, HitReason, HitReasonKind};

use super::cards::push_unique;
use super::frames::{candidate_frame_key_set, derived_stage_frame, semantic_stage_frame};
use super::lexical::normalize_text;
use super::scoring::hit_reason;
use super::snapshot::{Candidate, LexicalDoc, Snapshot};
use super::understand::Understanding;

fn intent_synonyms(value: &str) -> &'static [&'static str] {
    match value {
        "burst" => &["爆发", "burst", "explosion"],
        "effect" => &["特效", "effect", "effects", "vfx", "fx"],
        "impact" => &["受击", "hit", "impact"],
        "feedback" => &["反馈", "feedback"],
        "underfoot" => &[
            "角色脚下",
            "脚下",
            "underfoot",
            "character feet",
            "feet",
            "ground",
        ],
        "energy" => &["能量", "energy"],
        "spark" => &["火花", "spark"],
        "smoke" => &["烟雾", "smoke"],
        "magic" => &["魔法", "magic"],
        "cartoon" => &["卡通", "cartoon"],
        "pixel" => &["像素", "pixel"],
        _ => &[],
    }
}

fn text_contains_intent(normalized_text: &str, value: &str, term: &str) -> bool {
    for needle in intent_synonyms(value) {
        let normalized = normalize_text(needle);
        if !normalized.is_empty() && normalized_text.contains(&normalized) {
            return true;
        }
    }
    let normalized_term = normalize_text(term);
    !normalized_term.is_empty() && normalized_text.contains(&normalized_term)
}

fn color_intent_matches(intent: &str, colors: &[String]) -> Option<String> {
    for color in colors {
        let color_lower = color.to_lowercase();
        let matched = match intent {
            "gray-white" => matches!(color_lower.as_str(), "gray" | "white" | "gray-white"),
            "gray" => matches!(color_lower.as_str(), "gray" | "white" | "gray-white"),
            "white" => matches!(color_lower.as_str(), "white" | "gray-white"),
            _ => color_lower == intent,
        };
        if matched {
            return Some(color.clone());
        }
    }
    None
}

fn authoritative_text(doc: &LexicalDoc) -> String {
    normalize_text(&format!(
        "{} {} {} {} {}",
        doc.title,
        doc.tags.join(" "),
        doc.filename,
        doc.summary,
        doc.description
    ))
}

fn semantic_text(doc: &LexicalDoc) -> String {
    normalize_text(&format!(
        "{} {} {} {}",
        doc.semantic_summary,
        doc.semantic_description,
        doc.semantic_tags.join(" "),
        doc.semantic_scenes.join(" ")
    ))
}

fn ocr_text(doc: &LexicalDoc, frame_key: Option<&str>) -> String {
    normalize_text(
        &doc.ocr
            .iter()
            .filter(|entry| frame_key.is_none_or(|key| entry.frame_key == key))
            .map(|entry| entry.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn combined_text(doc: &LexicalDoc, frame_key: Option<&str>) -> String {
    format!(
        "{} {} {}",
        authoritative_text(doc),
        semantic_text(doc),
        ocr_text(doc, frame_key)
    )
}

pub(super) fn derived_feature_reason(candidate: &Candidate) -> Option<HitReason> {
    let derived = candidate.derived.as_ref()?;
    let bbox = derived
        .subject_bbox
        .map(|rect| format!("({},{},{},{})", rect.x, rect.y, rect.width, rect.height))
        .unwrap_or_else(|| "-".to_string());
    Some(hit_reason(
        HitReasonKind::Derived,
        "derived.features",
        format!(
            "transparency_ratio={:.4} brightness={:.4} contour_ratio={:.4} motion_direction={} representative_frame={} subject_bbox={}",
            derived.transparency_ratio,
            derived.brightness,
            derived.contour_ratio,
            if derived.motion_direction.is_empty() {
                "none"
            } else {
                derived.motion_direction.as_str()
            },
            derived.representative_frame.as_deref().unwrap_or("-"),
            bbox
        ),
    ))
}

pub(super) fn intent_evidence(
    candidate: &Candidate,
    understanding: &Understanding,
    colors: &[String],
    bbox: Option<shiori_api::Rect>,
    frame_height: Option<u32>,
    frame_key: Option<&str>,
) -> (f64, Vec<HitReason>) {
    let mut score = 0.0f64;
    let mut reasons = Vec::new();
    let auth_text = authoritative_text(&candidate.doc);
    let sem_text = semantic_text(&candidate.doc);
    let all_text = combined_text(&candidate.doc, frame_key);
    let motion = candidate
        .derived
        .as_ref()
        .map(|derived| derived.motion_direction.as_str())
        .unwrap_or("");
    for intent in &understanding.soft_intents {
        match intent.kind.as_str() {
            "color" => {
                if let Some(matched) = color_intent_matches(&intent.value, colors) {
                    score += 0.15;
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "derived.dominant_colors",
                        format!(
                            "dominant colors include {matched} for color intent {}",
                            intent.value
                        ),
                    ));
                }
            }
            "direction" => {
                if motion == intent.value {
                    score += 0.15;
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "derived.motion_direction",
                        format!("derived motion direction {} matches intent", intent.value),
                    ));
                } else if text_contains_intent(&all_text, &intent.value, &intent.term) {
                    score += 0.05;
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!("direction intent {} matched text evidence", intent.value),
                    ));
                }
            }
            "scenario" => {
                if intent.value == "underfoot"
                    && let (Some(bbox), Some(height)) = (bbox, frame_height)
                    && height > 0
                {
                    let center_y = bbox.y as f64 + bbox.height as f64 / 2.0;
                    if center_y > height as f64 * 0.6 {
                        score += 0.10;
                        reasons.push(hit_reason(
                            HitReasonKind::Derived,
                            "derived.subject_bbox",
                            format!(
                                "subject bbox center y {:.1} is in the lower region of frame height {}",
                                center_y, height
                            ),
                        ));
                    }
                }
                if !sem_text.is_empty()
                    && text_contains_intent(&sem_text, &intent.value, &intent.term)
                {
                    score += 0.08;
                    reasons.push(hit_reason(
                        HitReasonKind::Semantic,
                        "semantic_summary",
                        format!("semantic evidence matches scenario {}", intent.value),
                    ));
                } else if text_contains_intent(&auth_text, &intent.value, &intent.term) {
                    score += 0.06;
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!("authoritative text matches scenario {}", intent.value),
                    ));
                }
            }
            "effect" | "usage" | "style" => {
                if !sem_text.is_empty()
                    && text_contains_intent(&sem_text, &intent.value, &intent.term)
                {
                    score += 0.08;
                    reasons.push(hit_reason(
                        HitReasonKind::Semantic,
                        "semantic_summary",
                        format!(
                            "semantic evidence matches {} intent {}",
                            intent.kind, intent.value
                        ),
                    ));
                } else if text_contains_intent(&auth_text, &intent.value, &intent.term) {
                    score += 0.06;
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!(
                            "authoritative text matches {} intent {}",
                            intent.kind, intent.value
                        ),
                    ));
                }
            }
            "stage" => {
                // Stage intents are scored on frame selection; asset-level
                // cards still record that the stage was understood.
                reasons.push(hit_reason(
                    HitReasonKind::Frame,
                    "stage_intent",
                    format!("query requests {} frame", intent.value),
                ));
            }
            _ => {}
        }
    }
    (score, reasons)
}

/// Candidate generation for intents that do not produce lexical tokens (for
/// example a single CJK color word): match soft intents against current
/// derived features and semantic/authoritative text. Only used when the query
/// is intent-only or consists solely of single CJK terms so normal multi-term
/// queries keep their lexical/vector candidate set unchanged.
pub(super) fn soft_intent_route_reasons(
    candidate: &Candidate,
    understanding: &Understanding,
    sequence: Option<&str>,
) -> Vec<HitReason> {
    let mut reasons = Vec::new();
    let mut colors: Vec<String> = candidate
        .derived
        .as_ref()
        .map(|derived| derived.dominant_colors.clone())
        .unwrap_or_default();
    if let Some(derived) = &candidate.derived {
        let allowed = candidate_frame_key_set(candidate, sequence);
        for frame in &derived.frames {
            if !allowed.contains(&frame.frame_key) {
                continue;
            }
            for color in &frame.dominant_colors {
                if !colors.contains(color) {
                    colors.push(color.clone());
                }
            }
        }
    }
    let motion = candidate
        .derived
        .as_ref()
        .map(|derived| derived.motion_direction.as_str())
        .unwrap_or("");
    let auth_text = authoritative_text(&candidate.doc);
    let sem_text = semantic_text(&candidate.doc);
    let all_text = combined_text(&candidate.doc, None);
    for intent in &understanding.soft_intents {
        match intent.kind.as_str() {
            "color" => {
                if let Some(matched) = color_intent_matches(&intent.value, &colors) {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "derived.dominant_colors",
                        format!(
                            "dominant colors include {matched} for color intent {}",
                            intent.value
                        ),
                    ));
                } else if !all_text.is_empty()
                    && text_contains_intent(&all_text, &intent.value, &intent.term)
                {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!("text matches color intent {}", intent.value),
                    ));
                }
            }
            "direction" => {
                if motion == intent.value {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "derived.motion_direction",
                        format!("derived motion direction {} matches intent", intent.value),
                    ));
                } else if !all_text.is_empty()
                    && text_contains_intent(&all_text, &intent.value, &intent.term)
                {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!("direction intent {} matched text evidence", intent.value),
                    ));
                }
            }
            "scenario" | "effect" | "usage" | "style" => {
                if !sem_text.is_empty()
                    && text_contains_intent(&sem_text, &intent.value, &intent.term)
                {
                    reasons.push(hit_reason(
                        HitReasonKind::Semantic,
                        "semantic_summary",
                        format!(
                            "semantic evidence matches {} intent {}",
                            intent.kind, intent.value
                        ),
                    ));
                } else if !auth_text.is_empty()
                    && text_contains_intent(&auth_text, &intent.value, &intent.term)
                {
                    reasons.push(hit_reason(
                        HitReasonKind::Derived,
                        "soft_intent",
                        format!(
                            "authoritative text matches {} intent {}",
                            intent.kind, intent.value
                        ),
                    ));
                }
            }
            "stage" => {
                let has_stage = candidate.asset_class == AssetClass::FrameSequence
                    && (derived_stage_frame(candidate, &intent.value).is_some()
                        || semantic_stage_frame(candidate, &intent.value, sequence).is_some());
                if has_stage {
                    reasons.push(hit_reason(
                        HitReasonKind::Frame,
                        "stage_intent",
                        format!("query requests {} frame", intent.value),
                    ));
                }
            }
            _ => {}
        }
    }
    reasons
}

pub(super) fn clamp_evidence(score: f64) -> f64 {
    score.clamp(0.0, 1.0)
}

pub(super) fn space_note_suffix(space_id: Option<&str>, head_generation: Option<u32>) -> String {
    match (space_id, head_generation) {
        (Some(space_id), Some(generation)) => {
            format!(" (space {space_id}, generation {generation})")
        }
        (Some(space_id), None) => format!(" (space {space_id})"),
        (None, Some(generation)) => format!(" (generation {generation})"),
        (None, None) => String::new(),
    }
}

pub(super) fn build_understanding_notes(
    snapshot: &Snapshot,
    understanding: &Understanding,
) -> Vec<String> {
    let mut notes = Vec::new();
    let text_state = snapshot.providers.text_state;
    let visual_state = snapshot.providers.visual_state;
    let text_suffix = space_note_suffix(
        snapshot.providers.text_space_id.as_deref(),
        snapshot.providers.text_head_generation,
    );
    let visual_suffix = space_note_suffix(
        snapshot.providers.visual_space_id.as_deref(),
        snapshot.providers.visual_head_generation,
    );
    let text_has_head = snapshot.providers.text_head_generation.is_some();
    let visual_has_head = snapshot.providers.visual_head_generation.is_some();
    let text_explicit = snapshot.providers.text_explicit;
    let visual_explicit = snapshot.providers.visual_explicit;
    let modality_note = |label: &str,
                         state: &str,
                         suffix: &str,
                         has_head: bool,
                         explicit: bool|
     -> Option<String> {
        match state {
            "identity_mismatch" => Some(format!("{label} unavailable: provider_changed{suffix}")),
            "disabled" => Some(format!("{label} unavailable: provider_disabled{suffix}")),
            "missing" if has_head || explicit => {
                Some(format!("{label} unavailable: provider_missing{suffix}"))
            }
            _ => None,
        }
    };
    if let Some(note) = modality_note(
        "text vector query embedding",
        text_state,
        &text_suffix,
        text_has_head,
        text_explicit,
    ) {
        push_unique(&mut notes, &note);
    }
    if let Some(note) = modality_note(
        "visual vector query embedding",
        visual_state,
        &visual_suffix,
        visual_has_head,
        visual_explicit,
    ) {
        push_unique(&mut notes, &note);
    }
    if snapshot.providers.text.is_none() && snapshot.providers.visual.is_none() {
        let any_disabled = text_state == "disabled" || visual_state == "disabled";
        let no_heads = !text_has_head && !visual_has_head && !text_explicit && !visual_explicit;
        if any_disabled && no_heads {
            push_unique(
                &mut notes,
                &format!(
                    "vector provider is disabled; vector recall is unavailable{visual_suffix}"
                ),
            );
        } else if text_state == "missing" && visual_state == "missing" && no_heads {
            push_unique(&mut notes, "semantic vectors are not configured");
        }
    }
    if snapshot.total_active == 0 {
        push_unique(&mut notes, "no active assets in scope");
    } else if snapshot.lexical_indexed < snapshot.total_active {
        if snapshot.derived_paused {
            push_unique(
                &mut notes,
                "derived processing is paused; lexical index may lag the authoritative catalog",
            );
        } else {
            push_unique(
                &mut notes,
                "lexical index is behind the authoritative catalog; authoritative fallback used",
            );
        }
    }
    if snapshot.semantic_partial > 0 {
        push_unique(
            &mut notes,
            &format!(
                "semantic analysis coverage is partial for {} active asset(s)",
                snapshot.semantic_partial
            ),
        );
    }
    if snapshot.semantic_indexed > 0 && snapshot.semantic_indexed < snapshot.total_active {
        push_unique(
            &mut notes,
            &format!(
                "semantic analysis index is partial ({}/{} active assets)",
                snapshot.semantic_indexed, snapshot.total_active
            ),
        );
    }
    if snapshot.derived_features_indexed > 0
        && snapshot.derived_features_indexed < snapshot.total_active
    {
        push_unique(
            &mut notes,
            &format!(
                "derived feature stats are partial ({}/{} active assets)",
                snapshot.derived_features_indexed, snapshot.total_active
            ),
        );
    }
    if snapshot.text_vector_indexed > 0 && snapshot.text_vector_indexed < snapshot.total_active {
        push_unique(
            &mut notes,
            &format!(
                "text vector index is partial ({}/{} active assets)",
                snapshot.text_vector_indexed, snapshot.total_active
            ),
        );
    }
    if snapshot.visual_vector_indexed > 0 && snapshot.visual_vector_indexed < snapshot.total_active
    {
        push_unique(
            &mut notes,
            &format!(
                "visual vector index is partial ({}/{} active assets)",
                snapshot.visual_vector_indexed, snapshot.total_active
            ),
        );
    }
    if snapshot.providers.text.is_some()
        && snapshot.text_vector_indexed == 0
        && !understanding.terms.is_empty()
    {
        push_unique(
            &mut notes,
            &format!("no valid text vectors for the current provider and inputs{text_suffix}"),
        );
    }
    if snapshot.providers.visual.is_some()
        && snapshot.visual_vector_indexed == 0
        && !understanding.terms.is_empty()
    {
        push_unique(
            &mut notes,
            &format!("no valid visual vectors for the current provider and inputs{visual_suffix}"),
        );
    }
    notes
}

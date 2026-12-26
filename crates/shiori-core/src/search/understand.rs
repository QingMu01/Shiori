//! Query understanding: terms, aliases, soft intents and merged filters.

use shiori_api::{AliasMatch, SearchFilters, SoftIntent};

use super::lexical::{normalize_text, parse_query_terms};
use super::query_parser::{QueryParser, is_ascii_word_char, phrase_chars};
use super::snapshot::AliasGroup;

// ---------------------------------------------------------------------------
// Deterministic query understanding
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Default)]
pub(super) struct Understanding {
    pub(super) terms: Vec<String>,
    pub(super) explicit_filters: SearchFilters,
    pub(super) parsed_constraints: SearchFilters,
    pub(super) effective_filters: SearchFilters,
    pub(super) soft_intents: Vec<SoftIntent>,
    pub(super) alias_matches: Vec<AliasMatch>,
    pub(super) frame_stage: Option<String>,
    pub(super) frame_direction: Option<String>,
    pub(super) semantic_query: Option<String>,
}

fn push_term(terms: &mut Vec<String>, term: &str) {
    let trimmed = term.trim();
    if trimmed.is_empty() {
        return;
    }
    let key = normalize_text(trimmed);
    if key.is_empty() || terms.iter().any(|existing| normalize_text(existing) == key) {
        return;
    }
    terms.push(trimmed.to_string());
}

fn chinese_stopwords() -> &'static [&'static str] {
    &[
        "适合",
        "用于",
        "用来",
        "需要",
        "想要",
        "寻找",
        "找到",
        "素材",
        "图片",
        "一个",
        "一种",
        "一张",
        "一些",
        "可以",
        "用于做",
        "做",
        "的",
        "了",
        "和",
        "与",
        "或",
        "在",
        "为",
        "是",
        "有",
    ]
}

fn english_stopwords() -> &'static [&'static str] {
    &[
        "a", "an", "the", "for", "of", "to", "with", "and", "or", "suitable", "fit", "fitting",
        "good", "that", "is", "are", "in", "on", "use", "used", "asset", "assets", "image",
        "images", "picture", "pictures", "sprite", "sprites",
    ]
}

fn is_stopword(term: &str) -> bool {
    let lower = term.trim().to_lowercase();
    chinese_stopwords().contains(&lower.as_str()) || english_stopwords().contains(&lower.as_str())
}

pub(super) fn has_cjk(text: &str) -> bool {
    text.chars()
        .any(|ch| matches!(ch, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{2ffff}'))
}

fn extract_terms(residual: &str, groups: &[AliasGroup]) -> (Vec<String>, Vec<AliasMatch>) {
    let mut terms = Vec::new();
    let mut alias_matches = Vec::new();
    let mut forms: Vec<(String, Vec<char>)> = Vec::new();
    for group in groups {
        for form in group.all_forms() {
            let trimmed = form.trim();
            if trimmed.is_empty() {
                continue;
            }
            if forms.iter().any(|(canonical, chars)| {
                canonical == &group.canonical && *chars == phrase_chars(trimmed)
            }) {
                continue;
            }
            forms.push((group.canonical.clone(), phrase_chars(trimmed)));
        }
    }
    forms.sort_by(|left, right| {
        right
            .1
            .len()
            .cmp(&left.1.len())
            .then_with(|| left.0.cmp(&right.0))
            .then_with(|| left.1.cmp(&right.1))
    });
    let tokens = parse_query_terms(residual);
    for token in tokens {
        if is_stopword(&token) {
            continue;
        }
        if has_cjk(&token) {
            let chars: Vec<char> = token.chars().flat_map(|ch| ch.to_lowercase()).collect();
            let mut i = 0;
            let mut unknown = String::new();
            let mut unknown_left_clean = true;
            let mut unknown_left_stopword = false;
            let flush = |unknown: &mut String,
                         left_clean: bool,
                         left_stopword: bool,
                         right_clean: bool,
                         terms: &mut Vec<String>| {
                let value = unknown.trim().to_string();
                unknown.clear();
                if value.is_empty() || is_stopword(&value) {
                    return;
                }
                // A single CJK character is kept when it is a standalone token
                // or a new fragment cut by a stopword (e.g. "拖尾与风" keeps
                // "风", "红色的光" keeps "光", "红与灰" keeps "红" and "灰");
                // leftover single characters adjacent to an alias match remain
                // noise (e.g. "色" after matching "灰白").
                if has_cjk(&value)
                    && value.chars().count() < 2
                    && !left_stopword
                    && !(left_clean && right_clean)
                {
                    return;
                }
                push_term(terms, &value);
            };
            while i < chars.len() {
                let mut matched: Option<(usize, String, String)> = None;
                for (canonical, form) in &forms {
                    if i + form.len() > chars.len() {
                        continue;
                    }
                    if chars[i..i + form.len()] == form[..] {
                        matched = Some((form.len(), canonical.clone(), form.iter().collect()));
                        break;
                    }
                }
                if let Some((len, canonical, form_text)) = matched {
                    flush(
                        &mut unknown,
                        unknown_left_clean,
                        unknown_left_stopword,
                        false,
                        &mut terms,
                    );
                    push_term(&mut terms, &canonical);
                    if !alias_matches.iter().any(|existing: &AliasMatch| {
                        existing.canonical == canonical && existing.matched == form_text
                    }) {
                        alias_matches.push(AliasMatch {
                            canonical,
                            matched: form_text,
                        });
                    }
                    i += len;
                    unknown_left_clean = false;
                    unknown_left_stopword = false;
                    continue;
                }
                let mut stop_len = 0;
                for stop in chinese_stopwords() {
                    let stop_chars: Vec<char> = stop.chars().collect();
                    if i + stop_chars.len() <= chars.len()
                        && chars[i..i + stop_chars.len()] == stop_chars[..]
                    {
                        stop_len = stop_chars.len();
                        break;
                    }
                }
                if stop_len > 0 {
                    flush(
                        &mut unknown,
                        unknown_left_clean,
                        unknown_left_stopword,
                        true,
                        &mut terms,
                    );
                    i += stop_len;
                    unknown_left_clean = true;
                    unknown_left_stopword = true;
                    continue;
                }
                unknown.push(chars[i]);
                i += 1;
            }
            flush(
                &mut unknown,
                unknown_left_clean,
                unknown_left_stopword,
                true,
                &mut terms,
            );
        } else {
            let cleaned = token.trim().to_lowercase();
            if !cleaned.is_empty() && !is_stopword(&cleaned) {
                push_term(&mut terms, &cleaned);
            }
        }
    }
    (terms, alias_matches)
}

fn scan_alias_terms(residual: &str, groups: &[AliasGroup]) -> Vec<AliasMatch> {
    let chars: Vec<char> = residual.chars().flat_map(|ch| ch.to_lowercase()).collect();
    let mut candidates: Vec<(usize, usize, String, String)> = Vec::new();
    for group in groups {
        for form in group.all_forms() {
            let form = form.trim();
            if form.is_empty() {
                continue;
            }
            let form_chars = phrase_chars(form);
            if form_chars.is_empty() {
                continue;
            }
            let ascii_only = form_chars.iter().all(|ch| ch.is_ascii());
            let mut i = 0;
            while i + form_chars.len() <= chars.len() {
                if chars[i..i + form_chars.len()] == form_chars[..] {
                    let boundary_ok = if ascii_only {
                        let before_ok = i == 0 || !is_ascii_word_char(chars[i - 1]);
                        let after_idx = i + form_chars.len();
                        let after_ok =
                            after_idx >= chars.len() || !is_ascii_word_char(chars[after_idx]);
                        before_ok && after_ok
                    } else {
                        true
                    };
                    if boundary_ok {
                        candidates.push((
                            i,
                            i + form_chars.len(),
                            group.canonical.clone(),
                            form.to_string(),
                        ));
                    }
                }
                i += 1;
            }
        }
    }
    candidates.sort_by(|left, right| {
        (right.1 - right.0)
            .cmp(&(left.1 - left.0))
            .then_with(|| left.0.cmp(&right.0))
            .then_with(|| left.2.cmp(&right.2))
            .then_with(|| left.3.cmp(&right.3))
    });
    let mut occupied = vec![false; chars.len()];
    let mut selected = Vec::new();
    for (start, end, canonical, matched) in candidates {
        if occupied[start..end].iter().any(|flag| *flag) {
            continue;
        }
        for slot in &mut occupied[start..end] {
            *slot = true;
        }
        selected.push(AliasMatch { canonical, matched });
    }
    selected
}

fn extract_soft_intents(residual: &str) -> (Vec<SoftIntent>, Option<String>, Option<String>) {
    let chars: Vec<char> = residual.chars().flat_map(|ch| ch.to_lowercase()).collect();
    let tables: &[(&str, &[(&str, &str)])] = &[
        (
            "color",
            &[
                ("灰白", "gray-white"),
                ("gray-white", "gray-white"),
                ("grey-white", "gray-white"),
                ("gray white", "gray-white"),
                ("grey white", "gray-white"),
                ("gray", "gray"),
                ("grey", "gray"),
                ("white", "white"),
                ("灰", "gray"),
                ("白", "white"),
                ("red", "red"),
                ("红", "red"),
                ("blue", "blue"),
                ("蓝", "blue"),
                ("green", "green"),
                ("绿", "green"),
                ("orange", "orange"),
                ("橙", "orange"),
                ("yellow", "yellow"),
                ("黄", "yellow"),
                ("purple", "purple"),
                ("紫", "purple"),
                ("black", "black"),
                ("黑", "black"),
                ("gold", "gold"),
                ("金", "gold"),
                ("pink", "pink"),
                ("粉", "pink"),
            ],
        ),
        (
            "direction",
            &[
                ("向上", "up"),
                ("上升", "up"),
                ("upward", "up"),
                ("rising", "up"),
                ("up", "up"),
                ("向下", "down"),
                ("下降", "down"),
                ("downward", "down"),
                ("falling", "down"),
                ("down", "down"),
                ("向左", "left"),
                ("leftward", "left"),
                ("left", "left"),
                ("向右", "right"),
                ("rightward", "right"),
                ("right", "right"),
            ],
        ),
        (
            "effect",
            &[
                ("爆发", "burst"),
                ("burst", "burst"),
                ("explosion", "burst"),
                ("特效", "effect"),
                ("effects", "effect"),
                ("effect", "effect"),
                ("vfx", "effect"),
                ("fx", "effect"),
                ("受击", "impact"),
                ("impact", "impact"),
                ("hit", "impact"),
                ("反馈", "feedback"),
                ("feedback", "feedback"),
                ("能量", "energy"),
                ("energy", "energy"),
                ("火花", "spark"),
                ("spark", "spark"),
                ("烟雾", "smoke"),
                ("smoke", "smoke"),
                ("魔法", "magic"),
                ("magic", "magic"),
                ("卡通", "cartoon"),
                ("cartoon", "cartoon"),
                ("像素", "pixel"),
                ("pixel", "pixel"),
            ],
        ),
        (
            "scenario",
            &[
                ("角色脚下", "underfoot"),
                ("脚下", "underfoot"),
                ("at character feet", "underfoot"),
                ("character feet", "underfoot"),
                ("underfoot", "underfoot"),
                ("feet", "underfoot"),
            ],
        ),
        (
            "stage",
            &[
                ("起始", "start"),
                ("开始", "start"),
                ("首帧", "start"),
                ("initial", "start"),
                ("begin", "start"),
                ("start", "start"),
                ("峰值", "peak"),
                ("最高", "peak"),
                ("peak", "peak"),
                ("max", "peak"),
                ("消散", "fade"),
                ("消失", "fade"),
                ("末帧", "fade"),
                ("dissipate", "fade"),
                ("disappear", "fade"),
                ("fade", "fade"),
            ],
        ),
    ];
    let mut intents: Vec<SoftIntent> = Vec::new();
    let mut frame_stage: Option<String> = None;
    let mut frame_direction: Option<String> = None;
    for (kind, entries) in tables {
        let mut entries = entries.to_vec();
        entries.sort_by(|left, right| {
            right
                .0
                .chars()
                .count()
                .cmp(&left.0.chars().count())
                .then_with(|| left.0.cmp(right.0))
        });
        let mut candidates: Vec<(usize, usize, String)> = Vec::new();
        for (form, value) in &entries {
            let form_chars = phrase_chars(form);
            if form_chars.is_empty() {
                continue;
            }
            let ascii_only = form_chars.iter().all(|ch| ch.is_ascii());
            let mut i = 0;
            while i + form_chars.len() <= chars.len() {
                if chars[i..i + form_chars.len()] == form_chars[..] {
                    let boundary_ok = if ascii_only {
                        let before_ok = i == 0 || !is_ascii_word_char(chars[i - 1]);
                        let after_idx = i + form_chars.len();
                        let after_ok =
                            after_idx >= chars.len() || !is_ascii_word_char(chars[after_idx]);
                        before_ok && after_ok
                    } else {
                        true
                    };
                    if boundary_ok {
                        candidates.push((i, i + form_chars.len(), (*value).to_string()));
                    }
                }
                i += 1;
            }
        }
        candidates.sort_by(|left, right| {
            (right.1 - right.0)
                .cmp(&(left.1 - left.0))
                .then_with(|| left.0.cmp(&right.0))
                .then_with(|| left.2.cmp(&right.2))
        });
        let mut occupied = vec![false; chars.len()];
        for (start, end, value) in candidates {
            if occupied[start..end].iter().any(|flag| *flag) {
                continue;
            }
            for slot in &mut occupied[start..end] {
                *slot = true;
            }
            let term: String = chars[start..end].iter().collect();
            if intents
                .iter()
                .any(|existing| existing.kind == *kind && existing.value == value)
            {
                continue;
            }
            intents.push(SoftIntent {
                kind: (*kind).to_string(),
                value: value.clone(),
                term,
            });
            if *kind == "direction" && frame_direction.is_none() {
                frame_direction = Some(value.clone());
            }
            if *kind == "stage" && frame_stage.is_none() {
                frame_stage = Some(value);
            }
        }
    }
    (intents, frame_stage, frame_direction)
}

fn merge_filters(explicit: SearchFilters, parsed: SearchFilters) -> SearchFilters {
    SearchFilters {
        asset_class: explicit.asset_class.or(parsed.asset_class),
        mime: explicit.mime.or(parsed.mime),
        format_id: explicit.format_id.or(parsed.format_id),
        format_subtype: explicit.format_subtype.or(parsed.format_subtype),
        model_family: explicit.model_family.or(parsed.model_family),
        model_action: explicit.model_action.or(parsed.model_action),
        model_skin: explicit.model_skin.or(parsed.model_skin),
        model_expression: explicit.model_expression.or(parsed.model_expression),
        model_material: explicit.model_material.or(parsed.model_material),
        model_motion_group: explicit.model_motion_group.or(parsed.model_motion_group),
        width: explicit.width.or(parsed.width),
        height: explicit.height.or(parsed.height),
        cell_size: explicit.cell_size.or(parsed.cell_size),
        transparent: explicit.transparent.or(parsed.transparent),
        has_alpha_channel: explicit.has_alpha_channel.or(parsed.has_alpha_channel),
        frame_structure_mode: explicit
            .frame_structure_mode
            .or(parsed.frame_structure_mode),
        slot_count: explicit.slot_count.or(parsed.slot_count),
        playback_frame_count: explicit
            .playback_frame_count
            .or(parsed.playback_frame_count),
        fps: explicit.fps.or(parsed.fps),
        loop_play: explicit.loop_play.or(parsed.loop_play),
        missing_fields: explicit.missing_fields.or(parsed.missing_fields),
        tags: explicit.tags.or(parsed.tags),
        collection_ids: explicit.collection_ids.or(parsed.collection_ids),
        series: explicit.series.or(parsed.series),
        category: explicit.category.or(parsed.category),
        rights_status: explicit.rights_status.or(parsed.rights_status),
        rights_review_status: explicit
            .rights_review_status
            .or(parsed.rights_review_status),
        rights_license_scope: explicit
            .rights_license_scope
            .or(parsed.rights_license_scope),
        rights_responsible_party: explicit
            .rights_responsible_party
            .or(parsed.rights_responsible_party),
        rights_missing_fields: explicit
            .rights_missing_fields
            .or(parsed.rights_missing_fields),
    }
}

pub(super) fn understand_query(
    query: Option<&str>,
    explicit: &SearchFilters,
    groups: &[AliasGroup],
) -> Understanding {
    let Some(raw) = query.filter(|value| !value.trim().is_empty()) else {
        return Understanding {
            explicit_filters: explicit.clone(),
            effective_filters: explicit.clone(),
            ..Default::default()
        };
    };
    let mut parser = QueryParser::new(raw);
    let parsed_constraints = {
        // Tag fragments are opaque values; mask them before any constraint,
        // term or soft-intent parser can interpret their text.
        parser.parse_tags();
        parser.parse_dimensions();
        parser.parse_width_height_keywords();
        parser.parse_number_keyword(
            &[
                "frames per second",
                "frame per second",
                "帧每秒",
                "帧/秒",
                "fps",
                "帧率",
            ],
            false,
            |parser, value, _, _| {
                if value > 0.0 {
                    if parser.constraints.fps.is_none() {
                        parser.constraints.fps = Some(value);
                    }
                    true
                } else {
                    false
                }
            },
        );
        parser.parse_number_keyword(
            &[
                "playback frame count",
                "frame count",
                "frames count",
                "帧数",
            ],
            true,
            |parser, value, _, _| {
                if let Some(count) = QueryParser::integral(value) {
                    if parser.constraints.playback_frame_count.is_none() {
                        parser.constraints.playback_frame_count = Some(count);
                    }
                    true
                } else {
                    false
                }
            },
        );
        parser.parse_number_keyword(&["frames", "frame", "帧"], false, |parser, value, _, _| {
            if let Some(count) = QueryParser::integral(value) {
                if parser.constraints.playback_frame_count.is_none() {
                    parser.constraints.playback_frame_count = Some(count);
                }
                true
            } else {
                false
            }
        });
        parser.parse_number_keyword(
            &[
                "slot count",
                "个格子",
                "个槽位",
                "slots",
                "slot",
                "槽位",
                "槽",
                "格子",
                "格",
            ],
            true,
            |parser, value, _, _| {
                if let Some(count) = QueryParser::integral(value) {
                    if parser.constraints.slot_count.is_none() {
                        parser.constraints.slot_count = Some(count);
                    }
                    true
                } else {
                    false
                }
            },
        );
        parser.parse_phrases_with_flag(
            &[
                ("non-looping", false),
                ("non looping", false),
                ("not loop", false),
                ("no loop", false),
                ("loop=false", false),
                ("loop:false", false),
                ("play once", false),
                ("single play", false),
                ("once", false),
                ("不循环", false),
                ("非循环", false),
                ("不重复", false),
                ("单次播放", false),
                ("播放一次", false),
                ("一次播放", false),
                ("单次", false),
                ("一次", false),
                ("循环播放", true),
                ("可循环", true),
                ("反复播放", true),
                ("loop=true", true),
                ("loop:true", true),
                ("looping", true),
                ("loop", true),
                ("循环", true),
            ],
            |parser, flag| {
                if parser.constraints.loop_play.is_none() {
                    parser.constraints.loop_play = Some(flag);
                }
            },
        );
        parser.parse_phrases_with_flag(
            &[
                ("not transparent", false),
                ("no transparency", false),
                ("不透明", false),
                ("无透明", false),
                ("非透明", false),
                ("opaque", false),
                ("透明", true),
                ("transparent", true),
                ("transparency", true),
            ],
            |parser, flag| {
                if parser.constraints.transparent.is_none() {
                    parser.constraints.transparent = Some(flag);
                }
            },
        );
        parser.parse_mode_and_class();
        parser.constraints.clone()
    };
    let residual = parser.residual();
    let (mut terms, mut alias_matches) = extract_terms(&residual, groups);
    let (soft_intents, frame_stage, frame_direction) = extract_soft_intents(&residual);
    for alias in scan_alias_terms(&residual, groups) {
        if !alias_matches.iter().any(|existing| {
            existing.canonical == alias.canonical && existing.matched == alias.matched
        }) {
            alias_matches.push(alias.clone());
        }
        push_term(&mut terms, &alias.canonical);
    }
    alias_matches.sort_by(|left, right| {
        left.canonical
            .cmp(&right.canonical)
            .then_with(|| left.matched.cmp(&right.matched))
    });
    let effective_filters = merge_filters(explicit.clone(), parsed_constraints.clone());
    let semantic_query = if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    };
    Understanding {
        terms,
        explicit_filters: explicit.clone(),
        parsed_constraints,
        effective_filters,
        soft_intents,
        alias_matches,
        frame_stage,
        frame_direction,
        semantic_query,
    }
}

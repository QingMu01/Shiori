//! Category search filters, explicit category facets and access scoping.

mod phase7_support;

use std::collections::BTreeMap;

use serde_json::{Value, json};
use shiori_api::*;

use phase7_support::*;

const DEFAULT_FACET_FIELDS: [&str; 12] = [
    "asset_class",
    "mime",
    "frame_structure_mode",
    "transparent",
    "has_alpha_channel",
    "slot_count",
    "playback_frame_count",
    "fps",
    "loop",
    "tags",
    "series",
    "collection",
];

fn metadata(title: &str, category: Option<&str>, tags: &[&str]) -> MetadataFields {
    MetadataFields {
        title: Some(title.to_string()),
        category: category.map(str::to_string),
        series: Some("系列S".to_string()),
        tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
        ..MetadataFields::default()
    }
}

struct CategoryCase {
    path: &'static str,
    category: Option<&'static str>,
    title: &'static str,
    tags: &'static [&'static str],
    seed: u8,
}

fn import_category_assets(ws: &mut Workspace) -> BTreeMap<&'static str, String> {
    let cases = [
        CategoryCase {
            path: "category/alpha.png",
            category: Some("  特效  "),
            title: "alpha",
            tags: &["分类测试"],
            seed: 11,
        },
        CategoryCase {
            path: "category/beta.png",
            category: Some("特效"),
            title: "beta",
            tags: &["分类测试"],
            seed: 12,
        },
        CategoryCase {
            path: "category/gamma.png",
            category: Some("背景"),
            title: "gamma",
            tags: &["分类测试"],
            seed: 13,
        },
        CategoryCase {
            path: "category/missing.png",
            category: None,
            title: "missing",
            tags: &["分类测试"],
            seed: 14,
        },
        CategoryCase {
            path: "category/empty.png",
            category: Some(""),
            title: "empty",
            tags: &["分类测试"],
            seed: 15,
        },
        CategoryCase {
            path: "category/blank.png",
            category: Some("   "),
            title: "blank",
            tags: &["分类测试"],
            seed: 16,
        },
    ];
    let mut items = Vec::with_capacity(cases.len());
    for case in &cases {
        ws.write(case.path, &seeded_png(16, 16, case.seed));
        items.push(item_with(
            case.path,
            None,
            Some(metadata(case.title, case.category, case.tags)),
            Some(single_structure()),
            None,
        ));
    }
    let imported = ws.import_items(items);
    assert_eq!(imported.len(), cases.len());
    cases
        .iter()
        .zip(imported)
        .map(|(case, (asset_id, _))| (case.path, asset_id))
        .collect()
}

fn search_ids(client: &mut ApiClient, filters: SearchFilters) -> Vec<String> {
    let result = client
        .assets_search(&SearchParams {
            filters,
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("assets.search");
    let mut ids: Vec<String> = result
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    ids.sort();
    ids
}

fn sorted_ids(assets: &BTreeMap<&'static str, String>, keys: &[&str]) -> Vec<String> {
    let mut ids: Vec<String> = keys
        .iter()
        .map(|key| assets.get(key).expect("asset key").clone())
        .collect();
    ids.sort();
    ids
}

fn facet_value_map(field: &FacetField) -> BTreeMap<String, (u64, Vec<String>)> {
    field
        .values
        .iter()
        .map(|value| (value.value.clone(), (value.count, value.aliases.clone())))
        .collect()
}

#[test]
fn category_filter_trims_matches_exact_and_validates() {
    let mut ws = Workspace::start();
    let assets = import_category_assets(&mut ws);
    let (_session, _token, mut data) = ws.issue_session(
        PrincipalKind::Ai,
        "category-filter-ro",
        CapabilityTier::ReadOnly,
        "test",
    );

    let matches = search_ids(
        &mut data,
        SearchFilters {
            category: Some("特效".to_string()),
            ..SearchFilters::default()
        },
    );
    assert_eq!(
        matches,
        sorted_ids(&assets, &["category/alpha.png", "category/beta.png"])
    );
    // The filter trims both the expected value and the stored category.
    let padded = data
        .assets_search(&SearchParams {
            filters: SearchFilters {
                category: Some("  特效 ".to_string()),
                ..SearchFilters::default()
            },
            ..SearchParams::default()
        })
        .expect("padded category search");
    let mut padded_ids: Vec<String> = padded
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    padded_ids.sort();
    assert_eq!(padded_ids, matches);
    for card in &padded.items {
        assert!(card.reasons.iter().any(|reason| {
            reason.kind == HitReasonKind::Filter
                && reason.field == "category"
                && reason.detail == "category is 特效"
        }));
    }

    assert_eq!(
        search_ids(
            &mut data,
            SearchFilters {
                category: Some("背景".to_string()),
                ..SearchFilters::default()
            },
        ),
        sorted_ids(&assets, &["category/gamma.png"])
    );
    // Blank filter strings never match, even against missing/blank categories.
    for filter in ["", "   ", "不存在"] {
        assert!(
            search_ids(
                &mut data,
                SearchFilters {
                    category: Some(filter.to_string()),
                    ..SearchFilters::default()
                },
            )
            .is_empty(),
            "filter {filter:?} must not match"
        );
    }

    // Missing (absent, empty and whitespace-only) categories stay distinct
    // from blank filters: only missing_fields lists them.
    assert_eq!(
        search_ids(
            &mut data,
            SearchFilters {
                missing_fields: Some(vec!["category".to_string()]),
                ..SearchFilters::default()
            },
        ),
        sorted_ids(
            &assets,
            &[
                "category/missing.png",
                "category/empty.png",
                "category/blank.png"
            ]
        )
    );

    // Combined with another structured filter.
    assert_eq!(
        search_ids(
            &mut data,
            SearchFilters {
                asset_class: Some(AssetClass::StaticImage),
                category: Some("特效".to_string()),
                ..SearchFilters::default()
            },
        ),
        matches
    );

    // Raw JSON goes through parse_filters and accepts category.
    let raw = data
        .call_value(
            "assets.search",
            json!({ "filters": { "category": " 特效 " } }),
            None,
        )
        .expect("raw category filter");
    let parsed: SearchResult = serde_json::from_value(raw).expect("search result");
    let mut raw_ids: Vec<String> = parsed
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    raw_ids.sort();
    assert_eq!(raw_ids, matches);

    let invalid_type = expect_api_error(data.call_value(
        "assets.search",
        json!({ "filters": { "category": 7 } }),
        None,
    ));
    assert_eq!(invalid_type.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid_type.details["field"], json!("category"));
    assert_eq!(invalid_type.details["reason"], json!("invalid_type"));

    let unknown_field = expect_api_error(data.call_value(
        "assets.search",
        json!({ "filters": { "category_name": "特效" } }),
        None,
    ));
    assert_eq!(unknown_field.code, ErrorCode::InvalidRequest);
    assert_eq!(unknown_field.details["field"], json!("category_name"));
    assert_eq!(unknown_field.details["reason"], json!("unknown_field"));

    ws.stop();
}

#[test]
fn category_facets_default_explicit_completeness_and_filters() {
    let mut ws = Workspace::start();
    let assets = import_category_assets(&mut ws);
    let (_session, _token, mut data) = ws.issue_session(
        PrincipalKind::Ai,
        "category-facets-ro",
        CapabilityTier::ReadOnly,
        "test",
    );

    // Default facets stay at the 12 fixed fields and never include category.
    let default_facets = data
        .facets_list(&FacetsListParams::default())
        .expect("default facets");
    let names: Vec<&str> = default_facets
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect();
    assert_eq!(names, DEFAULT_FACET_FIELDS);
    assert!(!names.contains(&"category"));

    // Explicit category facet counts trimmed non-empty values and unknown for
    // missing, empty and whitespace-only categories.
    let category_facets = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["category".to_string()]),
        })
        .expect("category facet");
    assert_eq!(category_facets.fields.len(), 1);
    let category = &category_facets.fields[0];
    assert_eq!(category.name, "category");
    assert_eq!(category.value_type, FacetValueType::Enum);
    let values = facet_value_map(category);
    assert_eq!(
        values,
        BTreeMap::from([
            ("特效".to_string(), (2, Vec::new())),
            ("背景".to_string(), (1, Vec::new())),
        ])
    );
    assert_eq!(category.unknown_count, 3);
    assert_eq!(category.values[0].value, "特效");

    // Explicit combination keeps the requested field order.
    let combined = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "tags".to_string(),
                "series".to_string(),
                "category".to_string(),
            ]),
        })
        .expect("combined facets");
    let combined_names: Vec<&str> = combined
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect();
    assert_eq!(combined_names, vec!["tags", "series", "category"]);
    assert_eq!(facet_value_map(&combined.fields[0])["分类测试"].0, 6);
    assert_eq!(facet_value_map(&combined.fields[1])["系列S"].0, 6);
    assert_eq!(facet_value_map(&combined.fields[2])["特效"].0, 2);
    assert_eq!(combined.fields[2].unknown_count, 3);

    // Filters are applied before counting; unknown only counts matched assets.
    let filtered = data
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                category: Some("特效".to_string()),
                ..SearchFilters::default()
            }),
            fields: Some(vec!["category".to_string()]),
        })
        .expect("filtered category facet");
    let filtered_field = &filtered.fields[0];
    assert_eq!(
        facet_value_map(filtered_field),
        BTreeMap::from([("特效".to_string(), (2, Vec::new()))])
    );
    assert_eq!(filtered_field.unknown_count, 0);

    let empty_filtered = data
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                category: Some("不存在".to_string()),
                ..SearchFilters::default()
            }),
            fields: Some(vec!["category".to_string()]),
        })
        .expect("empty filtered category facet");
    assert!(empty_filtered.fields[0].values.is_empty());
    assert_eq!(empty_filtered.fields[0].unknown_count, 0);

    // Completeness still reports missing categories (absent, empty and blank).
    let completeness = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["completeness".to_string()]),
        })
        .expect("completeness facet");
    let completeness_values: BTreeMap<&str, u64> = completeness.fields[0]
        .values
        .iter()
        .map(|value| (value.value.as_str(), value.count))
        .collect();
    assert_eq!(completeness_values.get("category").copied(), Some(3));
    // Filtered completeness omits category because the two matched assets have one.
    let filtered_completeness = data
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                category: Some("特效".to_string()),
                ..SearchFilters::default()
            }),
            fields: Some(vec!["completeness".to_string()]),
        })
        .expect("filtered completeness");
    assert!(
        filtered_completeness.fields[0]
            .values
            .iter()
            .all(|value| value.value != "category")
    );

    // Unknown facet fields remain rejected.
    let error = expect_api_error(data.call_value(
        "facets.list",
        json!({ "fields": ["category_name"] }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "unknown facet field");
    assert_eq!(error.details["field"], json!("category_name"));
    assert_eq!(error.details["reason"], json!("unknown_field"));

    assert_eq!(assets.len(), 6);
    ws.stop();
}

fn allow_assets_with_field_names(
    ws: &mut Workspace,
    principal_id: &str,
    asset_ids: &[String],
    fields: &[&str],
) {
    ws.admin
        .admin_access_rule_set(
            &access_rule_params(
                PrincipalKind::Ai,
                principal_id,
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(asset_ids),
                AccessFieldScope::Names,
                Some(fields),
                AccessCollectionScope::All,
                None,
            ),
            None,
        )
        .expect("allow rule with fields");
}

fn allow_assets_all_fields(ws: &mut Workspace, principal_id: &str, asset_ids: &[String]) {
    ws.admin
        .admin_access_rule_set(
            &access_rule_params(
                PrincipalKind::Ai,
                principal_id,
                AccessEffect::Allow,
                AccessResourceScope::AssetIds,
                Some(asset_ids),
                AccessFieldScope::All,
                None,
                AccessCollectionScope::All,
                None,
            ),
            None,
        )
        .expect("allow rule all fields");
}

fn assert_field_out_of_scope(error: &ApiError, field: &str) {
    assert_eq!(error.code, ErrorCode::OutOfScope);
    assert_eq!(error.details["field"], json!(field));
    assert_eq!(error.details["reason"], json!("field_out_of_scope"));
}

#[test]
fn category_facets_and_filters_respect_access_rules() {
    let mut ws = Workspace::start();
    let mut imported = Vec::new();
    let cases = [
        ("access/visible.png", "可见分类", "甲", "Visible A", 31u8),
        ("access/hidden.png", "隐藏分类", "乙", "Hidden B", 32u8),
        ("access/other.png", "第三分类", "丙", "Visible C", 33u8),
    ];
    for (path, category, tag, title, seed) in cases {
        ws.write(path, &seeded_png(16, 16, seed));
        let (asset_id, _) = ws.import_one(item_with(
            path,
            None,
            Some(metadata(title, Some(category), &[tag])),
            Some(single_structure()),
            None,
        ));
        imported.push((path, asset_id));
    }
    let asset_a = imported[0].1.clone();
    let asset_b = imported[1].1.clone();
    let asset_c = imported[2].1.clone();
    // All three assets exist before restrictions are applied.
    let mut admin_ids = search_ids(&mut ws.admin, SearchFilters::default());
    admin_ids.sort();
    let mut expected_admin_ids = vec![asset_a.clone(), asset_b.clone(), asset_c.clone()];
    expected_admin_ids.sort();
    assert_eq!(admin_ids, expected_admin_ids);

    // Principal A: assets A and B visible, but every field except category
    // (title/summary/tags/series) is readable.
    allow_assets_with_field_names(
        &mut ws,
        "no-category",
        &[asset_a.clone(), asset_b.clone()],
        &["title", "summary", "tags", "series"],
    );
    let (_sid, _token, mut no_category) = ws.issue_session(
        PrincipalKind::Ai,
        "no-category",
        CapabilityTier::ReadOnly,
        "test",
    );

    let explicit_hidden = expect_api_error(no_category.facets_list(&FacetsListParams {
        filters: None,
        fields: Some(vec!["category".to_string()]),
    }));
    assert_field_out_of_scope(&explicit_hidden, "category");

    let filter_hidden = expect_api_error(no_category.assets_search(&SearchParams {
        filters: SearchFilters {
            category: Some("可见分类".to_string()),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_field_out_of_scope(&filter_hidden, "category");

    let missing_hidden = expect_api_error(no_category.assets_search(&SearchParams {
        filters: SearchFilters {
            missing_fields: Some(vec!["category".to_string()]),
            ..SearchFilters::default()
        },
        ..SearchParams::default()
    }));
    assert_field_out_of_scope(&missing_hidden, "category");

    // Default facets succeed, never include category, and only count visible
    // assets (hidden asset C is absent).
    let default_facets = no_category
        .facets_list(&FacetsListParams::default())
        .expect("default facets with hidden category");
    let default_names: Vec<&str> = default_facets
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect();
    assert_eq!(default_names, DEFAULT_FACET_FIELDS);
    let tags_field = default_facets
        .fields
        .iter()
        .find(|field| field.name == "tags")
        .expect("tags facet");
    let tags = facet_value_map(tags_field);
    assert_eq!(tags["甲"].0, 1);
    assert_eq!(tags["乙"].0, 1);
    assert!(!tags.contains_key("丙"));
    // The explicit filter cannot be smuggled through facets either.
    let filtered_hidden = expect_api_error(no_category.facets_list(&FacetsListParams {
        filters: Some(SearchFilters {
            category: Some("可见分类".to_string()),
            ..SearchFilters::default()
        }),
        fields: Some(vec!["tags".to_string()]),
    }));
    assert_field_out_of_scope(&filtered_hidden, "category");

    // Principal B: only asset A visible, all fields readable. Hidden assets
    // never contribute to facet counts.
    allow_assets_all_fields(&mut ws, "asset-scoped", std::slice::from_ref(&asset_a));
    let (_sid, _token, mut asset_scoped) = ws.issue_session(
        PrincipalKind::Ai,
        "asset-scoped",
        CapabilityTier::ReadOnly,
        "test",
    );
    let scoped_facets = asset_scoped
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "category".to_string(),
                "tags".to_string(),
                "completeness".to_string(),
            ]),
        })
        .expect("scoped facets");
    let category_field = scoped_facets
        .fields
        .iter()
        .find(|field| field.name == "category")
        .expect("category facet");
    assert_eq!(
        facet_value_map(category_field),
        BTreeMap::from([("可见分类".to_string(), (1, Vec::new()))])
    );
    assert_eq!(category_field.unknown_count, 0);
    let scoped_tags = scoped_facets
        .fields
        .iter()
        .find(|field| field.name == "tags")
        .expect("tags facet");
    let scoped_tags = facet_value_map(scoped_tags);
    assert_eq!(scoped_tags.len(), 1);
    assert_eq!(scoped_tags["甲"].0, 1);
    let scoped_completeness = scoped_facets
        .fields
        .iter()
        .find(|field| field.name == "completeness")
        .expect("completeness facet");
    assert!(
        scoped_completeness
            .values
            .iter()
            .all(|value| value.value != "category")
    );

    assert_eq!(
        search_ids(
            &mut asset_scoped,
            SearchFilters {
                category: Some("可见分类".to_string()),
                ..SearchFilters::default()
            },
        ),
        vec![asset_a.clone()]
    );
    assert!(
        search_ids(
            &mut asset_scoped,
            SearchFilters {
                category: Some("隐藏分类".to_string()),
                ..SearchFilters::default()
            },
        )
        .is_empty()
    );
    assert!(
        search_ids(
            &mut asset_scoped,
            SearchFilters {
                category: Some("第三分类".to_string()),
                ..SearchFilters::default()
            },
        )
        .is_empty()
    );
    let visible_json = serde_json::to_string(
        &asset_scoped
            .facets_list(&FacetsListParams::default())
            .expect("scoped default facets"),
    )
    .expect("serialize facets");
    assert!(!visible_json.contains("隐藏分类"));
    assert!(!visible_json.contains("第三分类"));

    ws.stop();
}

fn solid_rgba(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..width * height {
        rgba.extend_from_slice(&color);
    }
    rgba
}

#[test]
fn find_similar_applies_category_filter() {
    let mut ws = Workspace::start();
    let red = encode_png(32, 32, &solid_rgba(32, 32, [255, 0, 0, 255]));
    let near_red = encode_png(32, 32, &solid_rgba(32, 32, [250, 5, 5, 255]));
    let blue = encode_png(32, 32, &solid_rgba(32, 32, [0, 0, 255, 255]));
    ws.write("similar/ref.png", &red);
    ws.write("similar/target.png", &near_red);
    ws.write("similar/other.png", &blue);
    let reference = ws
        .import_one(item_with(
            "similar/ref.png",
            None,
            Some(metadata("ref", Some("参考"), &["参考"])),
            Some(single_structure()),
            None,
        ))
        .0;
    let target = ws
        .import_one(item_with(
            "similar/target.png",
            None,
            Some(metadata("target", Some("  目标  "), &["目标"])),
            Some(single_structure()),
            None,
        ))
        .0;
    let other = ws
        .import_one(item_with(
            "similar/other.png",
            None,
            Some(metadata("other", Some("其他"), &["其他"])),
            Some(single_structure()),
            None,
        ))
        .0;

    let stub = ProviderStub::start();
    configure_provider(
        &mut ws.admin,
        "category-visual",
        &stub.endpoint,
        "visual-model",
        "1",
        vec![TaskKind::VisualEmbedding],
        1,
        AnalysisProviderDeployment::External,
    );
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10_000),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("analysis settings");
    set_policy(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        "category-visual",
        true,
    );
    let job_id = submit_batch(
        &mut ws.admin,
        TaskKind::VisualEmbedding,
        vec![reference.clone(), target.clone(), other.clone()],
    );
    let job = wait_job(&mut ws.admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");

    let reference_info = FindSimilarReference {
        asset_id: Some(reference.clone()),
        version_id: None,
        sequence_name: None,
        frame_key: None,
        time_ms: None,
        track_id: None,
        candidate_set_id: None,
        index: None,
    };
    let unfiltered = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference_info.clone(),
            granularity: None,
            limit: Some(10),
            filters: None,
            preview: None,
            exclude_same_asset: Some(true),
            include_identical_sources: None,
            cursor: None,
        })
        .expect("unfiltered find similar");
    let unfiltered_ids: Vec<String> = unfiltered
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert!(unfiltered_ids.contains(&target));
    assert!(unfiltered_ids.contains(&other));

    let filtered = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference_info.clone(),
            granularity: None,
            limit: Some(10),
            filters: Some(SearchFilters {
                category: Some("目标".to_string()),
                ..SearchFilters::default()
            }),
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("category-filtered find similar");
    let filtered_ids: Vec<String> = filtered
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    assert_eq!(filtered_ids, vec![target.clone()]);
    assert!(filtered.items[0].reasons.iter().any(|reason| {
        reason.kind == HitReasonKind::Filter
            && reason.field == "category"
            && reason.detail == "category is 目标"
    }));

    let other_filtered = ws
        .admin
        .assets_find_similar(&FindSimilarParams {
            reference: reference_info,
            granularity: None,
            limit: Some(10),
            filters: Some(SearchFilters {
                category: Some("其他".to_string()),
                ..SearchFilters::default()
            }),
            preview: None,
            exclude_same_asset: None,
            include_identical_sources: None,
            cursor: None,
        })
        .expect("other category find similar");
    assert_eq!(
        other_filtered
            .items
            .iter()
            .map(|card| card.asset_id.clone())
            .collect::<Vec<_>>(),
        vec![other]
    );

    ws.stop();
}

#[test]
fn category_filter_preserves_effective_filters_in_interpretation() {
    let mut ws = Workspace::start();
    let assets = import_category_assets(&mut ws);
    let (_session, _token, mut data) = ws.issue_session(
        PrincipalKind::Ai,
        "category-interpretation-ro",
        CapabilityTier::ReadOnly,
        "test",
    );
    let result = data
        .assets_search(&SearchParams {
            filters: SearchFilters {
                category: Some("背景".to_string()),
                ..SearchFilters::default()
            },
            ..SearchParams::default()
        })
        .expect("search");
    assert_eq!(
        result.interpretation.explicit_filters.category.as_deref(),
        Some("背景")
    );
    assert_eq!(
        result.interpretation.effective_filters.category.as_deref(),
        Some("背景")
    );
    let json = serde_json::to_value(&result).expect("encode");
    assert_eq!(
        json["interpretation"]["effective_filters"]["category"],
        Value::String("背景".to_string())
    );
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].asset_id, assets["category/gamma.png"]);
    ws.stop();
}

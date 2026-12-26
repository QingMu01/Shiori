use super::support::*;
use super::*;

#[test]
fn lexical_matching_aliases_chinese_fallback_and_reason_fields() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let session = issue_session(&mut admin, "lex-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let all_ids = {
        let mut ids: Vec<String> = assets
            .values()
            .map(|asset| asset.asset_id.clone())
            .collect();
        ids.sort();
        ids
    };

    for query in [
        "向上",
        "爆发",
        "灰白",
        "gray",
        "grey",
        "upward burst",
        "upward_burst",
        "向上 burst",
    ] {
        let result = search(
            &mut data,
            Some(query),
            SearchFilters::default(),
            Some(50),
            None,
            None,
        )
        .unwrap_or_else(|error| panic!("query {query} failed: {error}"));
        let mut ids = search_ids(&result);
        ids.sort();
        assert_eq!(ids, all_ids, "query {query} should match all four samples");
    }

    // Chinese short-term fallback reasons point at real fields.
    let short = search(
        &mut data,
        Some("向上"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("向上");
    let card = &short.items[0];
    assert!(card.reasons.iter().any(|r| r.field == "title"));
    assert!(
        card.reasons
            .iter()
            .all(|r| r.kind == shiori_api::HitReasonKind::Lexical)
    );

    // Alias query reason reflects tags/aliases.
    let alias = search(
        &mut data,
        Some("gray"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("gray");
    assert!(
        alias
            .items
            .iter()
            .all(|card| card.reasons.iter().any(|r| r.field == "tags"))
    );

    // Filename hit.
    let filename = search(
        &mut data,
        Some("upward_burst"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("filename");
    assert!(
        filename
            .items
            .iter()
            .all(|card| card.reasons.iter().any(|r| r.field == "filename"))
    );

    // Summary and description hits.
    let energy = search(
        &mut data,
        Some("能量"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("能量");
    let mut energy_ids: Vec<String> = energy
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    energy_ids.sort();
    let mut expected_energy = vec![
        assets[&SampleCode::A].asset_id.clone(),
        assets[&SampleCode::B].asset_id.clone(),
        assets[&SampleCode::C].asset_id.clone(),
    ];
    expected_energy.sort();
    assert_eq!(energy_ids, expected_energy);
    assert!(
        energy
            .items
            .iter()
            .all(|card| card.reasons.iter().any(|r| r.field == "summary"))
    );

    let series = search(
        &mut data,
        Some("系列"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("系列");
    let mut series_ids: Vec<String> = series
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    series_ids.sort();
    assert_eq!(series_ids, expected_energy);
    assert!(
        series
            .items
            .iter()
            .all(|card| card.reasons.iter().any(|r| r.field == "description"))
    );

    // No result yields actionable suggestions.
    let empty = search(
        &mut data,
        Some("不存在的关键词zzz"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("empty");
    assert!(empty.items.is_empty());
    assert!(!empty.suggestions.is_empty());

    // Equal scores for identical A/B/C docs tie-break by asset_id ascending.
    let tied = search(
        &mut data,
        Some("向上爆发"),
        SearchFilters {
            asset_class: Some(AssetClass::FrameSequence),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("tied");
    let mut expected_abc = vec![
        assets[&SampleCode::A].asset_id.clone(),
        assets[&SampleCode::B].asset_id.clone(),
        assets[&SampleCode::C].asset_id.clone(),
    ];
    expected_abc.sort();
    assert_eq!(search_ids(&tied), expected_abc);

    proc.stop();
}

#[test]
fn chinese_stopword_splits_keep_single_char_terms_and_retrieve() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);

    let a = assets[&SampleCode::A].clone();
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        title: Some("拖尾".to_string()),
                        summary: Some("拖尾与风".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update A metadata");
    wait_until(Duration::from_secs(10), || {
        let db = open_db(&workspace.library);
        if count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        ) != 0
        {
            return false;
        }
        db.query_row(
            "SELECT title, summary FROM search_documents WHERE asset_id = ?1",
            rusqlite::params![a.asset_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map(|(title, summary)| title == "拖尾" && summary == "拖尾与风")
        .unwrap_or(false)
    });

    let session = issue_session(&mut admin, "stopword-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let split = search(
        &mut data,
        Some("拖尾与风"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("拖尾与风");
    assert_eq!(split.interpretation.terms, vec!["拖尾", "风"]);
    assert!(
        search_ids(&split).contains(&a.asset_id),
        "拖尾与风 should retrieve the asset whose summary contains 风: {:?}",
        split.items
    );
    let card = split
        .items
        .iter()
        .find(|card| card.asset_id == a.asset_id)
        .expect("A card");
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.field == "summary" && reason.detail.contains('风')),
        "expected a summary hit for 风: {:?}",
        card.reasons
    );

    let red_light = search(
        &mut data,
        Some("红色的光"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("红色的光");
    assert_eq!(red_light.interpretation.terms, vec!["红色", "光"]);

    let wind = search(
        &mut data,
        Some("风"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("风");
    assert_eq!(wind.interpretation.terms, vec!["风"]);
    assert!(search_ids(&wind).contains(&a.asset_id));

    let grayish = search(
        &mut data,
        Some("灰白色"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("灰白色");
    assert_eq!(grayish.interpretation.terms, vec!["灰白"]);

    let alternating = search(
        &mut data,
        Some("红与灰"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("红与灰");
    assert_eq!(alternating.interpretation.terms, vec!["红", "灰"]);

    let separated = search(
        &mut data,
        Some("灰白与色"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("灰白与色");
    assert_eq!(separated.interpretation.terms, vec!["灰白", "色"]);

    proc.stop();
}

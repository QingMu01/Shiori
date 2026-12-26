use super::support::*;
use super::*;

#[test]
fn search_service_parity_aliases_phrases_filenames_and_field_acl() {
    let mut ws = Workspace::start();
    for name in [
        "docs/phrase_one.md",
        "docs/phrase_two.md",
        "docs/alias.md",
        "docs/literal.md",
        "docs/body.md",
        "docs/field.md",
    ] {
        ws.write(name, b"# Doc\n\nplain body.\n");
    }
    let mut import_doc = |source: &str,
                          title: &str,
                          summary: &str,
                          description: &str,
                          tags: Vec<String>|
     -> String {
        let item = ImportManifestItem {
            source: source.to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some(title.to_string()),
                summary: Some(summary.to_string()),
                description: Some(description.to_string()),
                tags,
                ..MetadataFields::default()
            }),
            placement: None,
            frame_structure: None,
        };
        ws.import_items(vec![item]).remove(0).0
    };
    let phrase_one = import_doc("docs/phrase_one.md", "Shared", "other", "other", vec![]);
    let phrase_two = import_doc(
        "docs/phrase_two.md",
        "Other",
        "shared ember",
        "other",
        vec![],
    );
    let alias = import_doc(
        "docs/alias.md",
        "Neutral",
        "neutral summary",
        "neutral description",
        vec!["向上爆发".to_string()],
    );
    let literal_exact = import_doc("docs/literal.md", "Markdown", "plain", "plain", vec![]);
    let literal_body = import_doc(
        "docs/body.md",
        "literal.md literal.md literal.md",
        "literal.md",
        "plain",
        vec![],
    );
    let field_asset = import_doc(
        "docs/field.md",
        "SecretTitleToken",
        "visiblefield",
        "field description",
        vec!["group-field".to_string()],
    );
    ws.wait_index_settled();

    let baseline_phrase = search_full(&mut ws.admin, "shared ember");
    assert_eq!(
        search_ids(&baseline_phrase),
        vec![phrase_two.clone(), phrase_one.clone()]
    );
    let baseline_alias = search_full(&mut ws.admin, "upward burst");
    assert!(search_ids(&baseline_alias).contains(&alias));
    let baseline_filename = search_full(&mut ws.admin, "literal.md");
    assert_eq!(baseline_filename.items[0].asset_id, literal_exact);
    assert!(search_ids(&baseline_filename).contains(&literal_body));

    let (_sid, mut field_session) = ws.issue_session("field-acl-agent", CapabilityTier::ReadOnly);
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "field-acl-agent".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("allow all fields");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "field-acl-agent".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["title".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny title");
    ws.wait_index_settled();
    let baseline_hidden = search_full(&mut field_session, "SecretTitleToken");
    assert!(search_ids(&baseline_hidden).is_empty());
    let baseline_visible = search_full(&mut field_session, "visiblefield");
    assert_eq!(search_ids(&baseline_visible), vec![field_asset.clone()]);

    ws.admin.admin_search_service_sync(None).expect("sync");
    let ready = ws._tmp.path().join("search-parity.ready");
    let (mut service, endpoint) = SearchProc::start(&ws.snapshot_path(), &ready);
    ws.set_service(true, Some(&endpoint));

    let phrase = search_full(&mut ws.admin, "shared ember");
    assert_eq!(search_ids(&phrase), search_ids(&baseline_phrase));
    assert_service_used(&phrase);
    let alias_result = search_full(&mut ws.admin, "upward burst");
    assert_eq!(search_ids(&alias_result), search_ids(&baseline_alias));
    assert_service_used(&alias_result);
    let filename = search_full(&mut ws.admin, "literal.md");
    assert_eq!(search_ids(&filename), search_ids(&baseline_filename));
    assert_eq!(filename.items[0].asset_id, literal_exact);
    assert_service_used(&filename);

    // Hidden title must not participate in service scoring either: the
    // service returns no match and stays on the used path.
    let hidden = search_full(&mut field_session, "SecretTitleToken");
    assert!(search_ids(&hidden).is_empty());
    assert_service_used(&hidden);
    let visible = search_full(&mut field_session, "visiblefield");
    assert_eq!(search_ids(&visible), vec![field_asset.clone()]);
    assert_service_used(&visible);
    let admin_hidden = search_full(&mut ws.admin, "SecretTitleToken");
    assert_eq!(search_ids(&admin_hidden), vec![field_asset]);
    assert_service_used(&admin_hidden);

    service.stop();
    assert!(!ready.exists(), "ready file must be cleaned on shutdown");
}

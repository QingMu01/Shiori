use super::support::*;
use super::*;

#[test]
fn search_permissions_revoked_session_and_admin_access() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let session = issue_session(&mut admin, "perm-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let result = search(
        &mut data,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("ro search");
    assert!(!result.items.is_empty());
    let facets = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: None,
        })
        .expect("ro facets");
    assert_eq!(facets.fields.len(), 12);

    // Admin channel can run read-only search/facets without audit side effects.
    let audit_before = {
        let db = open_db(&workspace.library);
        count(&db, "SELECT COUNT(*) FROM audit_events")
    };
    let admin_search = search(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(2),
        None,
        None,
    )
    .expect("admin search");
    assert_eq!(admin_search.items.len(), 2);
    let _ = admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["asset_class".to_string()]),
        })
        .expect("admin facets");
    {
        let db = open_db(&workspace.library);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM audit_events"),
            audit_before,
            "read-only queries must not append audit rows"
        );
    }

    // Trashed assets disappear immediately from search/facets.
    let d = assets[&SampleCode::D].clone();
    admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: d.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash D");
    let after_trash = search(
        &mut data,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("search after trash");
    assert!(
        after_trash
            .items
            .iter()
            .all(|card| card.asset_id != d.asset_id)
    );
    let facets_after = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["asset_class".to_string()]),
        })
        .expect("facets after trash");
    let static_count = facets_after.fields[0]
        .values
        .iter()
        .find(|value| value.value == "static_image")
        .map(|value| value.count)
        .unwrap_or(0);
    assert_eq!(static_count, 0);

    // Revoked session fails immediately.
    admin
        .admin_session_revoke(
            &shiori_api::RevokeSessionParams {
                session_id: session.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    let revoked = expect_api_error(search(
        &mut data,
        Some("向上爆发"),
        SearchFilters::default(),
        None,
        None,
        None,
    ));
    assert_eq!(revoked.code, ErrorCode::Unauthenticated);
    assert_eq!(
        revoked.details.get("reason").and_then(Value::as_str),
        Some("session_revoked")
    );
    let revoked_facets = expect_api_error(data.facets_list(&FacetsListParams::default()));
    assert_eq!(revoked_facets.code, ErrorCode::Unauthenticated);

    proc.stop();
}

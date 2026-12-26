use super::support::*;
use super::*;

#[test]
fn move_assets_dry_run_conflicts_partial_batch_and_idempotency() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "mcp-mover",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();
    let missing_asset = "018f4c2a-0000-7000-8000-000000000099";

    // dry_run move reports would_move with the target placement.
    let dry_response = client.tools_call(
        "move_assets",
        json!({
            "dry_run": true,
            "items": [{
                "asset_id": fixture.a.asset_id,
                "expected_version": fixture.a.version_id,
                "expected_placement": { "path": "/" },
                "placement": { "path": "/heroes/a" }
            }]
        }),
    );
    let dry_result = tool_ok(&dry_response);
    let structured = &dry_result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["status"], json!("succeeded"));
    assert_eq!(structured["success_count"], json!(1));
    assert_eq!(structured["failure_count"], json!(0));
    let item = &structured["items"][0];
    assert_eq!(item["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(item["ok"], json!(true));
    assert_eq!(item["applied"], json!(false));
    assert_eq!(item["changed"], json!(true));
    assert_eq!(item["status"], json!("would_move"));
    assert_eq!(item["placement"]["path"], json!("/heroes/a"));
    let dry_text = dry_result["content"][0]["text"].as_str().unwrap();
    assert!(dry_text.starts_with("dry_run=true status=succeeded success=1 failure=0"));
    assert!(dry_text.contains(&format!(
        "[0] {} would_move placement=/heroes/a",
        fixture.a.asset_id
    )));
    assert_eq!(
        get_asset(&mut fixture.admin, &fixture.a.asset_id)
            .placement
            .path,
        "/"
    );

    // Formal move updates placement; replaying the same key returns the result.
    let formal_request = json!({
        "idempotency_key": "move-1",
        "items": [{
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id,
            "expected_placement": { "path": "/" },
            "placement": { "path": "/heroes/a" }
        }]
    });
    let formal_response = client.tools_call("move_assets", formal_request.clone());
    let formal_result = tool_ok(&formal_response);
    let structured = &formal_result["structuredContent"];
    assert_eq!(structured["status"], json!("succeeded"));
    let item = &structured["items"][0];
    assert_eq!(item["status"], json!("moved"));
    assert_eq!(item["applied"], json!(true));
    assert_eq!(item["changed"], json!(true));
    assert_eq!(item["placement"]["path"], json!("/heroes/a"));
    let formal_text = formal_result["content"][0]["text"].as_str().unwrap();
    assert!(formal_text.contains(&format!(
        "[0] {} moved placement=/heroes/a",
        fixture.a.asset_id
    )));
    assert_eq!(
        get_asset(&mut fixture.admin, &fixture.a.asset_id)
            .placement
            .path,
        "/heroes/a"
    );
    let replay_response = client.tools_call("move_assets", formal_request);
    let replay_result = tool_ok(&replay_response);
    assert_eq!(
        replay_result["structuredContent"],
        formal_result["structuredContent"]
    );

    // Occupied non-root path conflicts and reports the current owner.
    let conflict_response = client.tools_call(
        "move_assets",
        json!({
            "items": [{
                "asset_id": fixture.b.asset_id,
                "placement": { "path": "/heroes/a" }
            }]
        }),
    );
    let conflict_result = tool_ok(&conflict_response);
    let structured = &conflict_result["structuredContent"];
    assert_eq!(structured["status"], json!("failed"));
    assert_eq!(structured["success_count"], json!(0));
    assert_eq!(structured["failure_count"], json!(1));
    let error = &structured["items"][0]["error"];
    assert_eq!(error["code"], json!("conflict"));
    assert_eq!(error["details"]["reason"], json!("placement_conflict"));
    assert_eq!(
        error["details"]["current_asset_id"],
        json!(fixture.a.asset_id)
    );
    let conflict_text = conflict_result["content"][0]["text"].as_str().unwrap();
    assert!(conflict_text.contains(&format!(
        "[0] {} failed error: conflict: placement_conflict current_asset_id={}",
        fixture.b.asset_id, fixture.a.asset_id
    )));

    // expected_placement mismatch reports the current path.
    let changed_response = client.tools_call(
        "move_assets",
        json!({
            "items": [{
                "asset_id": fixture.a.asset_id,
                "expected_placement": { "path": "/" },
                "placement": { "path": "/heroes/a2" }
            }]
        }),
    );
    let changed_result = tool_ok(&changed_response);
    let error = &changed_result["structuredContent"]["items"][0]["error"];
    assert_eq!(error["code"], json!("conflict"));
    assert_eq!(error["details"]["reason"], json!("placement_changed"));
    assert_eq!(
        error["details"]["current"]["placement"]["path"],
        json!("/heroes/a")
    );
    let changed_text = changed_result["content"][0]["text"].as_str().unwrap();
    assert!(changed_text.contains(&format!(
        "[0] {} failed error: conflict: placement_changed current_placement=/heroes/a",
        fixture.a.asset_id
    )));

    // stale_version carries the current version id.
    let stale_response = client.tools_call(
        "move_assets",
        json!({
            "items": [{
                "asset_id": fixture.b.asset_id,
                "expected_version": fixture.a.version_id,
                "placement": { "path": "/stale/b" }
            }]
        }),
    );
    let stale_result = tool_ok(&stale_response);
    let error = &stale_result["structuredContent"]["items"][0]["error"];
    assert_eq!(error["code"], json!("stale_version"));
    assert_eq!(
        error["details"]["current"]["current_version_id"],
        json!(fixture.b.version_id)
    );
    let stale_text = stale_result["content"][0]["text"].as_str().unwrap();
    assert!(stale_text.contains(&format!(
        "[0] {} failed error: stale_version: asset version changed current_version={}",
        fixture.b.asset_id, fixture.b.version_id
    )));

    // Partial batch: one success, one placement conflict, one not_found.
    let batch_request = json!({
        "idempotency_key": "move-batch-1",
        "items": [
            { "asset_id": fixture.c.asset_id, "placement": { "path": "/batch/c" } },
            { "asset_id": fixture.b.asset_id, "placement": { "path": "/heroes/a" } },
            { "asset_id": missing_asset, "placement": { "path": "/batch/missing" } }
        ]
    });
    let batch_response = client.tools_call("move_assets", batch_request.clone());
    let batch_result = tool_ok(&batch_response);
    let structured = &batch_result["structuredContent"];
    assert_eq!(structured["status"], json!("partial"));
    assert_eq!(structured["success_count"], json!(1));
    assert_eq!(structured["failure_count"], json!(2));
    assert_eq!(structured["items"][0]["status"], json!("moved"));
    assert_eq!(
        structured["items"][1]["error"]["details"]["reason"],
        json!("placement_conflict")
    );
    assert_eq!(structured["items"][2]["error"]["code"], json!("not_found"));
    assert_eq!(
        structured["items"][2]["error"]["message"],
        json!("resource not found")
    );
    let batch_text = batch_result["content"][0]["text"].as_str().unwrap();
    assert!(batch_text.starts_with("dry_run=false status=partial success=1 failure=2"));
    assert!(batch_text.contains(&format!(
        "[0] {} moved placement=/batch/c",
        fixture.c.asset_id
    )));
    assert!(batch_text.contains(&format!(
        "[1] {} failed error: conflict: placement_conflict current_asset_id={}",
        fixture.b.asset_id, fixture.a.asset_id
    )));
    assert!(batch_text.contains(&format!(
        "[2] {missing_asset} failed error: not_found: resource not found"
    )));
    let batch_replay_response = client.tools_call("move_assets", batch_request);
    let batch_replay_result = tool_ok(&batch_replay_response);
    assert_eq!(
        batch_replay_result["structuredContent"],
        batch_result["structuredContent"]
    );

    drop(client);
    fixture.stop();
}

#[test]
fn delete_assets_and_restore_assets_lifecycle_and_conflicts() {
    let mut fixture = Fixture::setup();
    let session = issue_session(
        &mut fixture.admin,
        "mcp-lifecycle",
        CapabilityTier::FullContentWrite,
    );
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    // dry_run trash shows the planned purge_after.
    let dry_response = client.tools_call(
        "delete_assets",
        json!({
            "dry_run": true,
            "items": [{
                "asset_id": fixture.a.asset_id,
                "expected_version": fixture.a.version_id
            }]
        }),
    );
    let dry_result = tool_ok(&dry_response);
    let structured = &dry_result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["status"], json!("succeeded"));
    assert_eq!(structured["success_count"], json!(1));
    assert_eq!(structured["failure_count"], json!(0));
    let item = &structured["items"][0];
    assert_eq!(item["ok"], json!(true));
    assert_eq!(item["applied"], json!(false));
    assert_eq!(item["changed"], json!(true));
    assert_eq!(item["status"], json!("would_trash"));
    assert_eq!(item["lifecycle"]["status"], json!("active"));
    let planned_purge_after = item["purge_after"]
        .as_str()
        .expect("purge after")
        .to_string();
    let dry_text = dry_result["content"][0]["text"].as_str().unwrap();
    assert!(dry_text.starts_with("dry_run=true status=succeeded success=1 failure=0"));
    assert!(dry_text.contains(&format!(
        "[0] {} would_trash purge_after={planned_purge_after}",
        fixture.a.asset_id
    )));

    // Formal trash records lifecycle and purge_after, and removes from search.
    let trash_request = json!({
        "idempotency_key": "trash-1",
        "items": [{
            "asset_id": fixture.a.asset_id,
            "expected_version": fixture.a.version_id
        }]
    });
    let trash_response = client.tools_call("delete_assets", trash_request.clone());
    let trash_result = tool_ok(&trash_response);
    let structured = &trash_result["structuredContent"];
    let item = &structured["items"][0];
    assert_eq!(item["applied"], json!(true));
    assert_eq!(item["changed"], json!(true));
    assert_eq!(item["status"], json!("trashed"));
    assert_eq!(item["lifecycle"]["status"], json!("trashed"));
    let purge_after = item["purge_after"]
        .as_str()
        .expect("purge after")
        .to_string();
    assert!(item["lifecycle"]["trashed_at"].as_str().is_some());
    assert_eq!(item["lifecycle"]["purge_after"], json!(purge_after));
    let trash_text = trash_result["content"][0]["text"].as_str().unwrap();
    assert!(trash_text.contains(&format!(
        "[0] {} trashed purge_after={purge_after}",
        fixture.a.asset_id
    )));
    let search_response = client.tools_call("search_assets", json!({ "query": "向上爆发" }));
    let search_result = tool_ok(&search_response);
    let items = search_result["structuredContent"]["items"]
        .as_array()
        .expect("search items");
    assert!(
        items
            .iter()
            .all(|card| card["asset_id"] != json!(fixture.a.asset_id)),
        "trashed asset must not be searchable: {items:?}"
    );
    let get_response = client.tools_call(
        "get_assets",
        json!({ "items": [{ "asset_id": fixture.a.asset_id }] }),
    );
    let get_result = tool_ok(&get_response);
    assert_eq!(
        get_result["structuredContent"]["items"][0]["asset"]["lifecycle"]["status"],
        json!("trashed")
    );
    let replay_response = client.tools_call("delete_assets", trash_request);
    let replay_result = tool_ok(&replay_response);
    assert_eq!(
        replay_result["structuredContent"],
        trash_result["structuredContent"]
    );

    // Trashing an already-trashed asset is unchanged and has no purge_after.
    let unchanged_response = client.tools_call(
        "delete_assets",
        json!({
            "idempotency_key": "trash-2",
            "items": [{ "asset_id": fixture.a.asset_id }]
        }),
    );
    let unchanged_result = tool_ok(&unchanged_response);
    let item = &unchanged_result["structuredContent"]["items"][0];
    assert_eq!(item["status"], json!("unchanged"));
    assert_eq!(item["applied"], json!(false));
    assert_eq!(item["changed"], json!(false));
    let unchanged_text = unchanged_result["content"][0]["text"].as_str().unwrap();
    assert!(unchanged_text.contains(&format!("[0] {} unchanged", fixture.a.asset_id)));
    assert!(!unchanged_text.contains("purge_after"));

    // Restore dry_run and formal restore bring the asset back.
    let restore_dry_response = client.tools_call(
        "restore_assets",
        json!({ "dry_run": true, "items": [{ "asset_id": fixture.a.asset_id }] }),
    );
    let restore_dry_result = tool_ok(&restore_dry_response);
    let structured = &restore_dry_result["structuredContent"];
    assert_eq!(structured["dry_run"], json!(true));
    assert_eq!(structured["items"][0]["status"], json!("would_restore"));
    assert_eq!(structured["items"][0]["applied"], json!(false));
    assert_eq!(structured["items"][0]["changed"], json!(true));
    let restore_dry_text = restore_dry_result["content"][0]["text"].as_str().unwrap();
    assert!(restore_dry_text.contains(&format!(
        "[0] {} would_restore placement=/",
        fixture.a.asset_id
    )));

    let restore_response = client.tools_call(
        "restore_assets",
        json!({
            "idempotency_key": "restore-1",
            "items": [{ "asset_id": fixture.a.asset_id }]
        }),
    );
    let restore_result = tool_ok(&restore_response);
    let structured = &restore_result["structuredContent"];
    let item = &structured["items"][0];
    assert_eq!(item["status"], json!("restored"));
    assert_eq!(item["applied"], json!(true));
    assert_eq!(item["changed"], json!(true));
    assert_eq!(item["lifecycle"]["status"], json!("active"));
    assert_eq!(item["placement"]["path"], json!("/"));
    let restore_text = restore_result["content"][0]["text"].as_str().unwrap();
    assert!(restore_text.starts_with("dry_run=false status=succeeded success=1 failure=0"));
    assert!(restore_text.contains(&format!("[0] {} restored placement=/", fixture.a.asset_id)));
    assert_eq!(
        get_asset(&mut fixture.admin, &fixture.a.asset_id)
            .placement
            .path,
        "/"
    );
    wait_index_ready(&mut fixture.admin, 4);
    let search_response = client.tools_call("search_assets", json!({ "query": "向上爆发" }));
    let search_result = tool_ok(&search_response);
    assert!(
        search_result["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|card| card["asset_id"] == json!(fixture.a.asset_id)),
        "restored asset must be searchable again"
    );
    let restore_again_response = client.tools_call(
        "restore_assets",
        json!({ "items": [{ "asset_id": fixture.a.asset_id }] }),
    );
    let restore_again_result = tool_ok(&restore_again_response);
    let item = &restore_again_result["structuredContent"]["items"][0];
    assert_eq!(item["status"], json!("unchanged"));
    assert_eq!(item["applied"], json!(false));
    assert!(item["placement"].is_object());
    let restore_again_text = restore_again_result["content"][0]["text"].as_str().unwrap();
    assert!(
        restore_again_text.contains(&format!("[0] {} unchanged placement=/", fixture.a.asset_id))
    );

    // Restore placement conflict and placement override.
    tool_ok(&client.tools_call(
        "move_assets",
        json!({
            "items": [{
                "asset_id": fixture.b.asset_id,
                "placement": { "path": "/spot/b" }
            }]
        }),
    ));
    tool_ok(&client.tools_call(
        "delete_assets",
        json!({ "items": [{ "asset_id": fixture.b.asset_id }] }),
    ));
    tool_ok(&client.tools_call(
        "move_assets",
        json!({
            "items": [{
                "asset_id": fixture.c.asset_id,
                "placement": { "path": "/spot/b" }
            }]
        }),
    ));
    let restore_conflict_response = client.tools_call(
        "restore_assets",
        json!({ "items": [{ "asset_id": fixture.b.asset_id }] }),
    );
    let restore_conflict_result = tool_ok(&restore_conflict_response);
    let structured = &restore_conflict_result["structuredContent"];
    assert_eq!(structured["status"], json!("failed"));
    let error = &structured["items"][0]["error"];
    assert_eq!(error["code"], json!("conflict"));
    assert_eq!(error["details"]["reason"], json!("placement_conflict"));
    assert_eq!(
        error["details"]["current_asset_id"],
        json!(fixture.c.asset_id)
    );
    let conflict_text = restore_conflict_result["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(conflict_text.contains(&format!(
        "[0] {} failed error: conflict: placement_conflict",
        fixture.b.asset_id
    )));
    let override_response = client.tools_call(
        "restore_assets",
        json!({
            "items": [{
                "asset_id": fixture.b.asset_id,
                "placement": { "path": "/spot/b2" }
            }]
        }),
    );
    let override_result = tool_ok(&override_response);
    let item = &override_result["structuredContent"]["items"][0];
    assert_eq!(item["status"], json!("restored"));
    assert_eq!(item["placement"]["path"], json!("/spot/b2"));
    let override_text = override_result["content"][0]["text"].as_str().unwrap();
    assert!(override_text.contains(&format!(
        "[0] {} restored placement=/spot/b2",
        fixture.b.asset_id
    )));
    assert_eq!(
        get_asset(&mut fixture.admin, &fixture.b.asset_id)
            .placement
            .path,
        "/spot/b2"
    );

    // Purged assets report not_found with reason asset_purged.
    fixture
        .admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: fixture.d.asset_id.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("admin purge");
    let purged_response = client.tools_call(
        "restore_assets",
        json!({ "items": [{ "asset_id": fixture.d.asset_id }] }),
    );
    let purged_result = tool_ok(&purged_response);
    let item = &purged_result["structuredContent"]["items"][0];
    assert_eq!(item["ok"], json!(false));
    assert_eq!(item["error"]["code"], json!("not_found"));
    assert_eq!(item["error"]["details"]["reason"], json!("asset_purged"));
    let purged_text = purged_result["content"][0]["text"].as_str().unwrap();
    assert!(purged_text.contains(&format!(
        "[0] {} failed error: not_found: asset_purged",
        fixture.d.asset_id
    )));

    drop(client);
    fixture.stop();
}

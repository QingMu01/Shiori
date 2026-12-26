use super::*;

pub(crate) fn grid_spec(fps: f64) -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns: 2,
            rows: 1,
            origin: [0, 0],
            cell: [8, 8],
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: None,
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: vec!["f00".to_string(), "f01".to_string()],
            fps: Some(fps),
            frame_durations_ms: None,
            loop_play: true,
            pivot: None,
        }]),
    }
}

pub(crate) fn metadata_item(source: &str, title: &str, tags: Vec<&str>) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some(title.to_string()),
            summary: Some(format!("{title} summary")),
            tags: tags.into_iter().map(str::to_string).collect(),
            ..MetadataFields::default()
        }),
        placement: None,
        frame_structure: None,
    }
}

pub(crate) fn frame_item(source: &str, title: &str, fps: f64) -> ImportManifestItem {
    let mut item = metadata_item(source, title, vec![]);
    item.frame_structure = Some(grid_spec(fps));
    item
}

pub(crate) fn issue_data(
    ws: &mut Workspace,
    kind: PrincipalKind,
    principal_id: &str,
    tier: CapabilityTier,
    adapter: &str,
) -> (String, String, ApiClient) {
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind,
                id: principal_id.to_string(),
                display_name: None,
            },
            adapter: adapter.to_string(),
            client_name: None,
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session");
    let client = ApiClient::connect_data(&ws.runtime, issued.token.clone()).expect("data client");
    (issued.session.session_id, issued.token, client)
}

pub(crate) fn read_events(client: &mut ApiClient, after_seq: u64) -> (Vec<Event>, u64, u64) {
    let mut all = Vec::new();
    let mut cursor = after_seq;
    loop {
        let page = client
            .events_read(&EventsReadParams {
                after_seq: Some(cursor),
                limit: Some(500),
            })
            .expect("events.read");
        let latest = page.latest_seq;
        let last = page.next_seq;
        let has_more = page.has_more;
        all.extend(page.events);
        cursor = last;
        if !has_more {
            return (all, cursor, latest);
        }
    }
}

pub(crate) fn latest_event_seq(client: &mut ApiClient) -> u64 {
    client
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(1),
        })
        .expect("events.read bounds")
        .latest_seq
}

pub(crate) fn relation_asset_ids(value: &Value) -> BTreeSet<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    item.get("asset_id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn marker_lines(path: &Path) -> usize {
    fs::read_to_string(path)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

pub(crate) fn reset_marker(path: &Path) {
    fs::write(path, b"").expect("reset watch marker");
}

pub(crate) fn wait_for_marker(path: &Path, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if marker_lines(path) >= expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "watch did not reach waiting state (marker lines: {})",
            marker_lines(path)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(crate) fn merge_metadata_params(
    asset_id: &str,
    base: u64,
    expected: u64,
    patch: Value,
    choices: Option<Value>,
    dry_run: bool,
) -> MetadataMergeParams {
    MetadataMergeParams {
        asset_id: asset_id.to_string(),
        base_revision: base,
        expected_revision: expected,
        patch: serde_json::from_value(patch).expect("patch"),
        choices: choices.map(|value| serde_json::from_value(value).expect("choices")),
        approval_id: None,
        dry_run: dry_run.then_some(true),
    }
}

pub(crate) fn merge_frame_params(
    asset_id: &str,
    base_version: &str,
    expected_version: &str,
    structure: FrameStructureSpec,
    choices: Option<Vec<FrameStructureMergeChoice>>,
    dry_run: bool,
) -> FrameStructureMergeParams {
    FrameStructureMergeParams {
        asset_id: asset_id.to_string(),
        base_version_id: base_version.to_string(),
        expected_version_id: expected_version.to_string(),
        frame_structure: structure,
        choices,
        dry_run: dry_run.then_some(true),
    }
}

pub(crate) fn detail_str<'a>(error: &'a ApiError, key: &str) -> Option<&'a str> {
    error.details.get(key).and_then(Value::as_str)
}

// ---------------------------------------------------------------------------
// Schema v23, migration and backup validation
// ---------------------------------------------------------------------------

pub(crate) fn reader_call(
    client: &mut ApiClient,
    method: &str,
    params: Value,
) -> Result<Value, ClientError> {
    client.call_value(method, params, None)
}

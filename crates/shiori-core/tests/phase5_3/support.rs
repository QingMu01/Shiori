use super::*;

pub(crate) use super::phase5_3_support::*;

pub(crate) fn decode_png_dimensions(bytes: &[u8]) -> (u32, u32) {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let reader = decoder.read_info().expect("png info");
    (reader.info().width, reader.info().height)
}

pub(crate) fn assert_png(bytes: &[u8]) -> (u32, u32) {
    let dims = decode_png_dimensions(bytes);
    assert!(dims.0 > 0 && dims.1 > 0, "non-empty png");
    dims
}

pub(crate) fn content_units_for(
    admin: &mut ApiClient,
    asset_id: &str,
    kind: Option<&str>,
) -> Vec<ContentUnitView> {
    admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.to_string(),
            version_id: None,
            kind: kind.map(str::to_string),
            limit: Some(200),
            cursor: None,
        })
        .expect("content units")
        .items
}

pub(crate) fn search_model(
    admin: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
) -> SearchResult {
    admin
        .assets_search(&SearchParams {
            query: query.map(str::to_string),
            filters,
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search")
}

pub(crate) fn plan_single(ws: &mut Workspace, item: ImportManifestItem) -> ImportPlanResult {
    ws.plan(vec![item])
}

pub(crate) fn plan_error(plan: &ImportPlanResult, index: usize) -> (ErrorCode, Value) {
    let item = &plan.items[index];
    assert!(!item.ok, "expected failed item, got {item:?}");
    let error = item.error.as_ref().expect("error");
    let details: Value = serde_json::to_value(&error.details).expect("details");
    (error.code, details)
}

use super::support::*;
use super::*;

#[test]
fn search_previews_inline_pause_resume_and_static_rules() {
    let workspace = make_workspace();
    let (mut proc, mut admin) = start_core(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let session = issue_session(&mut admin, "preview-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");
    let filters = target_filters();

    // Contact sheet without inline still records a readable preview index.
    let no_inline = search(
        &mut data,
        Some("向上爆发"),
        filters.clone(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: Some(PreviewBackground::Dark),
            inline: Some(false),
            columns: Some(2),
            max_size: None,
        }),
    )
    .expect("preview no inline");
    assert_eq!(no_inline.items.len(), 1);
    let card = &no_inline.items[0];
    assert!(card.inline_preview.is_none());
    assert!(!no_inline.truncated);
    let preview_ref = card.preview_ref.clone().expect("preview_ref");
    assert_eq!(preview_ref.kind, PreviewKind::ContactSheet);
    assert_eq!(preview_ref.background, PreviewBackground::Dark);
    assert!(preview_ref.preview_id.starts_with("pv_"));
    let read = admin
        .previews_read(&shiori_api::PreviewReadParams {
            preview_id: preview_ref.preview_id.clone(),
            max_size: None,
        })
        .expect("read preview from search ref");
    assert_eq!(read.preview.preview_id, preview_ref.preview_id);
    assert_eq!(read.preview.frames.len(), 7);
    assert_eq!(read.preview.frames[0].frame_key, "f00");
    assert_eq!(read.preview.frames[4].frame_key, "f04");
    assert_eq!(read.preview.frames[4].label, 5);

    // Inline contact sheet returns PNG with numbered mapping, identical to previews.read.
    let inline_result = search(
        &mut data,
        Some("向上爆发"),
        filters.clone(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: Some(PreviewBackground::Checkerboard),
            inline: Some(true),
            columns: Some(3),
            max_size: None,
        }),
    )
    .expect("inline contact sheet");
    let card = &inline_result.items[0];
    let inline = card.inline_preview.clone().expect("inline preview");
    assert_eq!(inline.preview.kind, PreviewKind::ContactSheet);
    assert_eq!(inline.preview.background, PreviewBackground::Checkerboard);
    assert_eq!(inline.preview.frames.len(), 7);
    for (index, frame) in inline.preview.frames.iter().enumerate() {
        assert_eq!(frame.label, index as u32 + 1);
        assert_eq!(frame.frame_key, format!("f{index:02}"));
    }
    let bytes = decode_b64(&inline.data_base64);
    assert_eq!(
        &bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
    );
    assert_eq!(bytes.len() as u64, inline.byte_length);
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&bytes),
        inline.image_sha256
    );
    assert_eq!(card.processing.previews, shiori_api::ProcessingState::Ready);
    let read_inline = admin
        .previews_read(&shiori_api::PreviewReadParams {
            preview_id: inline.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read inline preview");
    assert_eq!(decode_b64(&read_inline.data_base64), bytes);
    assert_eq!(read_inline.preview, inline.preview);
    assert_eq!(
        read_inline.preview.preview_id,
        card.preview_ref.as_ref().unwrap().preview_id
    );

    // Filmstrip A: 7 frames, labels 1..7 and sequential timing.
    let film = search(
        &mut data,
        Some("向上爆发"),
        filters.clone(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::Filmstrip,
            background: None,
            inline: Some(true),
            columns: None,
            max_size: None,
        }),
    )
    .expect("filmstrip inline");
    let film_card = &film.items[0];
    let film_inline = film_card.inline_preview.clone().expect("film inline");
    assert_eq!(film_inline.preview.kind, PreviewKind::Filmstrip);
    assert_eq!(film_inline.preview.frames.len(), 7);
    assert_eq!(film_inline.preview.frames[0].time_ms, Some(0.0));
    assert_eq!(film_inline.preview.frames[6].frame_key, "f06");
    assert!((film_inline.preview.frames[6].time_ms.unwrap() - 500.0).abs() < 1e-6);

    // Static D: filmstrip has no preview, contact_sheet uses the single frame.
    let static_filter = SearchFilters {
        asset_class: Some(AssetClass::StaticImage),
        ..SearchFilters::default()
    };
    let static_film = search(
        &mut data,
        None,
        static_filter.clone(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::Filmstrip,
            background: None,
            inline: Some(true),
            columns: None,
            max_size: None,
        }),
    )
    .expect("static filmstrip");
    assert_eq!(static_film.items.len(), 1);
    assert!(static_film.items[0].preview_ref.is_none());
    assert!(static_film.items[0].inline_preview.is_none());
    assert!(static_film.truncated);
    assert!(
        static_film
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_unavailable")
    );

    let static_sheet = search(
        &mut data,
        None,
        static_filter,
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: None,
            inline: Some(true),
            columns: None,
            max_size: None,
        }),
    )
    .expect("static contact sheet");
    let static_inline = static_sheet.items[0]
        .inline_preview
        .clone()
        .expect("static inline");
    assert_eq!(static_inline.preview.frames.len(), 1);
    assert_eq!(static_inline.preview.frames[0].frame_key, "f00");

    // B filmstrip includes trailing empty frame; C loop differs.
    let b_film = admin
        .previews_get(&shiori_api::PreviewsGetParams {
            asset_id: assets[&SampleCode::B].asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("B filmstrip");
    assert_eq!(b_film.frames.len(), 8);
    assert!(b_film.frames[7].empty);
    assert_eq!(b_film.frames[7].frame_key, "f07");

    // Pause derived processing: preview_ref remains deterministic, inline omitted.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let paused = search(
        &mut data,
        Some("向上爆发"),
        filters.clone(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: Some(PreviewBackground::Checkerboard),
            inline: Some(true),
            columns: Some(3),
            max_size: None,
        }),
    )
    .expect("paused search");
    let paused_card = &paused.items[0];
    assert!(paused_card.inline_preview.is_none());
    assert_eq!(
        paused_card.preview_ref.as_ref().unwrap().preview_id,
        inline.preview.preview_id
    );
    assert!(paused.truncated);
    assert!(
        paused
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_not_ready")
    );
    assert!(paused_card.processing.derived_paused);
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&workspace.library);
        count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        ) == 0
    });
    let resumed = search(
        &mut data,
        Some("向上爆发"),
        filters,
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: Some(PreviewBackground::Checkerboard),
            inline: Some(true),
            columns: Some(3),
            max_size: None,
        }),
    )
    .expect("resumed search");
    assert!(resumed.items[0].inline_preview.is_some());
    assert!(!resumed.truncated);

    proc.stop();
}

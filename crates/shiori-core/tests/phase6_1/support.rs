use super::*;

pub(crate) use super::phase5_3_support::*;

pub(crate) fn tiny_png(seed: u8) -> Vec<u8> {
    let mut rgba = vec![0u8; 8 * 8 * 4];
    for (index, chunk) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let value = ((index as u8).wrapping_mul(13).wrapping_add(seed)).wrapping_mul(7);
        chunk[0] = value;
        chunk[1] = value.wrapping_add(seed);
        chunk[2] = 128;
        chunk[3] = 255;
    }
    encode_png(8, 8, &rgba)
}

pub(crate) fn item_with_metadata(
    source: &str,
    placement: Option<&str>,
    title: &str,
    tags: Vec<&str>,
) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some(title.to_string()),
            summary: Some(format!("{title} summary")),
            tags: tags.into_iter().map(str::to_string).collect(),
            ..MetadataFields::default()
        }),
        placement: placement.map(|path| Placement {
            path: path.to_string(),
        }),
        frame_structure: None,
    }
}

pub(crate) fn preflight(
    client: &mut ApiClient,
    params: TransferPreflightParams,
) -> TransferPreflightResult {
    client.admin_transfer_preflight(&params).expect("preflight")
}

pub(crate) fn delete_transfer_receipts(ws: &mut Workspace, transfer_id: &str) {
    ws.stop();
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.execute(
            "DELETE FROM transfer_receipts WHERE transfer_id = ?1",
            rusqlite::params![transfer_id],
        )
        .unwrap();
    }
    ws.restart();
}

pub(crate) fn recompute_package_digest(package_dir: &Path) {
    let manifest_path = package_dir.join("transfer.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest.as_object_mut().unwrap().remove("package_digest");
    let mut material =
        shiori_core::storage::canonical_json::canonical_json_bytes(&manifest).unwrap();
    material.extend_from_slice(b"\nblobs\n");
    let mut blob_sizes: BTreeMap<String, u64> = BTreeMap::new();
    for entry in fs::read_dir(package_dir.join("blobs")).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let size = entry.metadata().unwrap().len();
        blob_sizes.insert(name, size);
    }
    for (sha, size) in blob_sizes {
        material.extend_from_slice(format!("{sha}:{size}\n").as_bytes());
    }
    let digest = shiori_core::process::auth::sha256_hex(&material);
    manifest["package_digest"] = json!(digest);
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

pub(crate) fn copy_package_modified(source: &Path, dest: &Path, mutate: impl FnOnce(&mut Value)) {
    copy_dir_recursive(source, dest);
    let path = dest.join("transfer.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    mutate(&mut manifest);
    fs::write(&path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    recompute_package_digest(dest);
}

pub(crate) fn write_receipt_direct(db_path: &Path) {
    let db = Connection::open(db_path).expect("open db");
    db.execute(
        "INSERT INTO transfer_receipts(
            transfer_id, direction, peer_library_id, asset_id, source_version_id,
            metadata_revision, package_digest, state, detail_json, created_at, updated_at
         ) VALUES (?1, 'export', ?2, ?3, ?4, 1, ?5, 'exported', '{}', ?6, ?6)",
        rusqlite::params![
            "direct-transfer-1",
            "peer-library-id",
            "asset-direct",
            "version-direct",
            "0".repeat(64),
            "2026-12-24T00:00:00Z"
        ],
    )
    .expect("insert receipt");
}

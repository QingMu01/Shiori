//! glTF 2.0 JSON and GLB parser plus render scene extraction.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use base64::Engine as _;
use serde_json::{Value, json};
use shiori_api::{ApiError, AssetClass, FileRole, FrameStructureMode, Rect};

use super::{
    MAX_MODEL_ANIMATIONS, MAX_MODEL_BINARY_BYTES, MAX_MODEL_INDEX_VALUES, MAX_MODEL_MATERIALS,
    MAX_MODEL_MESHES, MAX_MODEL_NODES, MAX_MODEL_SKINS, MAX_MODEL_TEXTURES, MAX_MODEL_TRIANGLES,
    MAX_MODEL_VERTICES, ModelDocument, ModelScene, TextureBudget, build_unit, decode_texture_png,
    dependency_error, dependency_path, limit_error, parse_error, push_partial_warning, push_unit,
    register_dependency, resolve_dependency, unique_name,
};
use crate::content::{FormatDescriptor, PackageFile, ParsedContent};

#[derive(Debug, Clone)]
pub(crate) struct TextureImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub(crate) struct GltfMaterial {
    pub base_color: [u8; 4],
    pub texture: Option<usize>,
}

#[derive(Debug, Clone)]
pub(crate) struct GltfTriangle {
    pub positions: [[f64; 3]; 3],
    pub normals: Option<[[f64; 3]; 3]>,
    pub uvs: Option<[[f64; 2]; 3]>,
    pub material: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct GltfScene {
    pub triangles: Vec<GltfTriangle>,
    pub materials: Vec<GltfMaterial>,
    pub textures: Vec<Option<TextureImage>>,
    pub bounds_min: [f64; 3],
    pub bounds_max: [f64; 3],
    pub truncated: bool,
}

impl GltfScene {
    pub(crate) fn default_material() -> GltfMaterial {
        GltfMaterial {
            base_color: [200, 200, 200, 255],
            texture: None,
        }
    }
}

#[derive(Debug, Clone)]
struct BufferView {
    buffer: usize,
    byte_offset: usize,
    byte_length: usize,
    byte_stride: Option<usize>,
}

#[derive(Debug, Clone)]
struct Accessor {
    buffer_view: Option<usize>,
    byte_offset: usize,
    component_type: u32,
    count: usize,
    ty: String,
    normalized: bool,
}

struct Doc<'a> {
    _marker: std::marker::PhantomData<&'a ()>,
    buffers: Vec<Vec<u8>>,
    views: Vec<BufferView>,
    accessors: Vec<Accessor>,
}

fn array<'a>(root: &'a Value, key: &str) -> &'a [Value] {
    root.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn json_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|v| u64::try_from(v).ok()))
}

fn json_usize(value: &Value) -> Option<usize> {
    json_u64(value).and_then(|v| usize::try_from(v).ok())
}

fn component_size(component_type: u32) -> Option<usize> {
    match component_type {
        5120 | 5121 => Some(1),
        5122 | 5123 => Some(2),
        5125 | 5126 => Some(4),
        _ => None,
    }
}

fn type_components(ty: &str) -> Option<usize> {
    match ty {
        "SCALAR" => Some(1),
        "VEC2" => Some(2),
        "VEC3" => Some(3),
        "VEC4" => Some(4),
        "MAT2" => Some(4),
        "MAT3" => Some(9),
        "MAT4" => Some(16),
        _ => None,
    }
}

fn decode_data_uri(uri: &str) -> Result<Vec<u8>, ApiError> {
    let Some((meta, data)) = uri.split_once(',') else {
        return Err(parse_error(
            "invalid_data_uri",
            "glTF data URI is missing the comma separator",
        ));
    };
    if !meta.ends_with(";base64") {
        return Err(parse_error(
            "invalid_data_uri",
            "only base64 glTF data URIs are supported",
        ));
    }
    base64::engine::general_purpose::STANDARD
        .decode(data.trim().as_bytes())
        .map_err(|_| parse_error("invalid_data_uri", "glTF data URI base64 is invalid"))
}

fn extract_glb_json(bytes: &[u8]) -> Result<(Value, Option<Vec<u8>>), ApiError> {
    if bytes.len() < 12 || !bytes.starts_with(b"glTF") {
        return Err(parse_error("invalid_glb", "file is not a GLB container"));
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version != 2 {
        return Err(parse_error(
            "unsupported_glb_version",
            format!("GLB container version {version} is not supported"),
        ));
    }
    let declared = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if declared != bytes.len() || declared < 20 {
        return Err(parse_error(
            "invalid_glb",
            "GLB declared length does not match the file size",
        ));
    }
    let mut offset = 12usize;
    let mut json_chunk: Option<&[u8]> = None;
    let mut bin_chunk: Option<Vec<u8>> = None;
    let mut chunk_index = 0usize;
    while offset < bytes.len() {
        if offset + 8 > bytes.len() {
            return Err(parse_error("invalid_glb", "GLB chunk header is truncated"));
        }
        let length = u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let kind = &bytes[offset + 4..offset + 8];
        offset += 8;
        if !length.is_multiple_of(4) || offset + length > bytes.len() {
            return Err(parse_error(
                "invalid_glb",
                "GLB chunk length is invalid or out of bounds",
            ));
        }
        let data = &bytes[offset..offset + length];
        offset += length;
        if chunk_index == 0 {
            if kind != b"JSON" {
                return Err(parse_error("invalid_glb", "first GLB chunk must be JSON"));
            }
            if length as u64 > super::MAX_MODEL_TEXT_BYTES {
                return Err(limit_error(
                    "model_input_bytes",
                    "GLB JSON chunk exceeds the input size budget",
                    super::MAX_MODEL_TEXT_BYTES as usize,
                ));
            }
            json_chunk = Some(data);
        } else if kind == b"BIN\0" {
            if bin_chunk.is_some() {
                return Err(parse_error("invalid_glb", "GLB has multiple BIN chunks"));
            }
            bin_chunk = Some(data.to_vec());
        }
        chunk_index += 1;
    }
    let Some(json_bytes) = json_chunk else {
        return Err(parse_error("invalid_glb", "GLB has no JSON chunk"));
    };
    let text = std::str::from_utf8(json_bytes)
        .map_err(|_| parse_error("invalid_glb", "GLB JSON chunk is not UTF-8"))?;
    let value: Value = serde_json::from_str(text.trim_end_matches(['\0', ' ']))
        .map_err(|_| parse_error("invalid_glb", "GLB JSON chunk is invalid JSON"))?;
    if !value.is_object() {
        return Err(parse_error(
            "invalid_gltf",
            "glTF root must be a JSON object",
        ));
    }
    Ok((value, bin_chunk))
}

fn parse_buffers(
    root: &Value,
    bin_chunk: Option<Vec<u8>>,
    primary: &PackageFile,
    files: &[PackageFile],
    parsed: &mut ParsedContent,
) -> Result<Vec<Vec<u8>>, ApiError> {
    let entries = array(root, "buffers");
    let mut buffers = Vec::with_capacity(entries.len());
    let mut total = 0usize;
    let mut bin_chunk = bin_chunk;
    for (index, entry) in entries.iter().enumerate() {
        let byte_length = entry
            .get("byteLength")
            .and_then(json_usize)
            .ok_or_else(|| parse_error("invalid_model_geometry", "buffer is missing byteLength"))?;
        if byte_length as u64 > MAX_MODEL_BINARY_BYTES {
            return Err(limit_error(
                "model_buffer_bytes",
                "glTF buffer exceeds the byte budget",
                MAX_MODEL_BINARY_BYTES as usize,
            ));
        }
        let bytes = match entry.get("uri").and_then(Value::as_str) {
            None => {
                if index == 0 {
                    bin_chunk.take().ok_or_else(|| {
                        parse_error(
                            "missing_dependency",
                            "glTF buffer 0 has no uri and the GLB has no BIN chunk",
                        )
                    })?
                } else {
                    return Err(parse_error(
                        "invalid_model_geometry",
                        "only buffer 0 may use the GLB BIN chunk",
                    ));
                }
            }
            Some(uri) if uri.starts_with("data:") => {
                let bytes = decode_data_uri(uri)?;
                register_dependency(
                    parsed,
                    "buffer",
                    &format!("embedded:buffer/{index}"),
                    true,
                    None,
                );
                bytes
            }
            Some(uri) => {
                let normalized = dependency_path(uri)?;
                let Some(file) = resolve_dependency(files, primary, uri)? else {
                    register_dependency(parsed, "buffer", &normalized, false, None);
                    return Err(dependency_error(&normalized, "buffer"));
                };
                register_dependency(parsed, "buffer", &normalized, true, Some(file));
                file.bytes.clone()
            }
        };
        if bytes.len() < byte_length {
            return Err(parse_error(
                "invalid_model_geometry",
                format!("buffer {index} is shorter than its declared byteLength"),
            ));
        }
        total = total.saturating_add(bytes.len());
        if total as u64 > MAX_MODEL_BINARY_BYTES {
            return Err(limit_error(
                "model_buffer_bytes",
                "glTF buffers exceed the byte budget",
                MAX_MODEL_BINARY_BYTES as usize,
            ));
        }
        buffers.push(bytes);
    }
    Ok(buffers)
}

fn parse_views(
    root: &Value,
    buffers: &[Vec<u8>],
    parsed: &mut ParsedContent,
) -> Result<Vec<BufferView>, ApiError> {
    let entries = array(root, "bufferViews");
    let mut views = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let buffer = entry
            .get("buffer")
            .and_then(json_usize)
            .ok_or_else(|| parse_error("invalid_model_geometry", "bufferView is missing buffer"))?;
        let Some(buffer_bytes) = buffers.get(buffer) else {
            return Err(parse_error(
                "invalid_model_geometry",
                format!("bufferView {index} references an unknown buffer"),
            ));
        };
        let byte_offset = entry.get("byteOffset").and_then(json_usize).unwrap_or(0);
        let byte_length = entry
            .get("byteLength")
            .and_then(json_usize)
            .ok_or_else(|| {
                parse_error("invalid_model_geometry", "bufferView is missing byteLength")
            })?;
        if byte_offset.saturating_add(byte_length) > buffer_bytes.len() {
            return Err(parse_error(
                "invalid_model_geometry",
                format!("bufferView {index} exceeds its buffer bounds"),
            ));
        }
        let byte_stride = entry.get("byteStride").and_then(json_usize);
        if let Some(stride) = byte_stride
            && (stride == 0 || stride > 252)
        {
            push_partial_warning(
                parsed,
                "invalid_buffer_view_stride",
                format!("bufferView {index} byteStride {stride} is outside the glTF range"),
                json!({"buffer_view": index, "byte_stride": stride}),
            );
        }
        views.push(BufferView {
            buffer,
            byte_offset,
            byte_length,
            byte_stride,
        });
    }
    Ok(views)
}

fn parse_accessors(
    root: &Value,
    views: &[BufferView],
    parsed: &mut ParsedContent,
) -> Result<Vec<Accessor>, ApiError> {
    let entries = array(root, "accessors");
    let mut accessors = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let component_type = entry
            .get("componentType")
            .and_then(json_u64)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| {
                parse_error(
                    "invalid_model_geometry",
                    "accessor is missing componentType",
                )
            })?;
        if component_size(component_type).is_none() {
            return Err(parse_error(
                "invalid_model_geometry",
                format!("accessor {index} has an invalid componentType"),
            ));
        }
        let ty = entry
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| parse_error("invalid_model_geometry", "accessor is missing type"))?;
        if type_components(ty).is_none() {
            return Err(parse_error(
                "invalid_model_geometry",
                format!("accessor {index} has an unsupported type"),
            ));
        }
        let count = entry
            .get("count")
            .and_then(json_usize)
            .ok_or_else(|| parse_error("invalid_model_geometry", "accessor is missing count"))?;
        let byte_offset = entry.get("byteOffset").and_then(json_usize).unwrap_or(0);
        let buffer_view = entry.get("bufferView").and_then(json_usize);
        if let Some(sparse) = entry.get("sparse")
            && sparse.is_object()
        {
            let _ = sparse;
            push_partial_warning(
                parsed,
                "sparse_accessor_unsupported",
                format!("accessor {index} uses sparse storage; base values are used"),
                json!({"accessor": index}),
            );
        }
        if let Some(view_index) = buffer_view {
            let Some(view) = views.get(view_index) else {
                return Err(parse_error(
                    "invalid_model_geometry",
                    format!("accessor {index} references an unknown bufferView"),
                ));
            };
            let element_size =
                component_size(component_type).unwrap() * type_components(ty).unwrap();
            let stride = view.byte_stride.unwrap_or(element_size);
            if stride < element_size {
                return Err(parse_error(
                    "invalid_model_geometry",
                    format!("bufferView {view_index} byteStride is smaller than the element size"),
                ));
            }
            let needed = if count == 0 {
                0
            } else {
                stride
                    .checked_mul(count - 1)
                    .and_then(|value| value.checked_add(element_size))
                    .ok_or_else(|| {
                        parse_error("invalid_model_geometry", "accessor range overflows")
                    })?
            };
            if byte_offset.saturating_add(needed) > view.byte_length {
                return Err(parse_error(
                    "invalid_model_geometry",
                    format!("accessor {index} exceeds its bufferView bounds"),
                ));
            }
        }
        accessors.push(Accessor {
            buffer_view,
            byte_offset,
            component_type,
            count,
            ty: ty.to_string(),
            normalized: entry
                .get("normalized")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
    }
    Ok(accessors)
}

fn read_component(bytes: &[u8], offset: usize, component_type: u32, normalized: bool) -> f64 {
    let value = match component_type {
        5120 => i8::from_le_bytes([bytes[offset]]) as f64,
        5121 => u8::from_le_bytes([bytes[offset]]) as f64,
        5122 => i16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as f64,
        5123 => u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as f64,
        5125 => u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as f64,
        5126 => f32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as f64,
        _ => 0.0,
    };
    if normalized {
        match component_type {
            5120 => (value / 127.0).max(-1.0),
            5121 => value / 255.0,
            5122 => (value / 32767.0).max(-1.0),
            5123 => value / 65535.0,
            5125 => value / 4_294_967_295.0,
            _ => value,
        }
    } else {
        value
    }
}

fn read_accessor_rows(
    doc: &Doc<'_>,
    accessor_index: usize,
    max_rows: usize,
) -> Result<Vec<Vec<f64>>, ApiError> {
    let Some(accessor) = doc.accessors.get(accessor_index) else {
        return Err(parse_error(
            "invalid_model_geometry",
            format!("accessor {accessor_index} does not exist"),
        ));
    };
    let components = type_components(&accessor.ty)
        .ok_or_else(|| parse_error("invalid_model_geometry", "unsupported accessor type"))?;
    let comp_size = component_size(accessor.component_type).ok_or_else(|| {
        parse_error(
            "invalid_model_geometry",
            "unsupported accessor component type",
        )
    })?;
    let Some(view_index) = accessor.buffer_view else {
        let rows = accessor.count.min(max_rows);
        return Ok(vec![vec![0.0; components]; rows]);
    };
    let Some(view) = doc.views.get(view_index) else {
        return Err(parse_error(
            "invalid_model_geometry",
            "accessor references unknown bufferView",
        ));
    };
    let Some(buffer) = doc.buffers.get(view.buffer) else {
        return Err(parse_error(
            "invalid_model_geometry",
            "bufferView references unknown buffer",
        ));
    };
    let element_size = comp_size * components;
    let stride = view.byte_stride.unwrap_or(element_size);
    let rows_to_read = accessor.count.min(max_rows);
    let mut rows = Vec::with_capacity(rows_to_read);
    for row in 0..rows_to_read {
        let base = view
            .byte_offset
            .checked_add(accessor.byte_offset)
            .and_then(|value| value.checked_add(row * stride))
            .ok_or_else(|| parse_error("invalid_model_geometry", "accessor offset overflows"))?;
        if base + element_size > view.byte_offset + view.byte_length
            || base + element_size > buffer.len()
        {
            return Err(parse_error(
                "invalid_model_geometry",
                "accessor data is out of bounds",
            ));
        }
        let mut values = Vec::with_capacity(components);
        for component in 0..components {
            values.push(read_component(
                buffer,
                base + component * comp_size,
                accessor.component_type,
                accessor.normalized,
            ));
        }
        rows.push(values);
    }
    Ok(rows)
}

fn read_indices(
    doc: &Doc<'_>,
    accessor_index: usize,
    max_values: usize,
) -> Result<Vec<usize>, ApiError> {
    let rows = read_accessor_rows(doc, accessor_index, max_values)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(value) = row.first() else {
            continue;
        };
        if !value.is_finite() || *value < 0.0 || value.fract() != 0.0 {
            return Err(parse_error(
                "invalid_model_geometry",
                "glTF index accessor contains a non-integer value",
            ));
        }
        out.push(*value as usize);
    }
    Ok(out)
}

fn node_matrix(node: &Value, index: usize) -> Result<[[f64; 4]; 4], ApiError> {
    if let Some(matrix) = node.get("matrix").and_then(Value::as_array) {
        if matrix.len() != 16 {
            return Err(parse_error(
                "invalid_model_geometry",
                format!("node {index} matrix must have 16 values"),
            ));
        }
        let mut values = [0.0f64; 16];
        for (slot, item) in matrix.iter().enumerate() {
            values[slot] = item.as_f64().ok_or_else(|| {
                parse_error(
                    "invalid_model_geometry",
                    "node matrix values must be numbers",
                )
            })?;
        }
        // glTF matrices are column-major.
        let mut out = [[0.0f64; 4]; 4];
        for row in 0..4 {
            for col in 0..4 {
                out[row][col] = values[col * 4 + row];
            }
        }
        return Ok(out);
    }
    let translation = node
        .get("translation")
        .and_then(Value::as_array)
        .map(|items| {
            let mut out = [0.0f64; 3];
            for (i, item) in items.iter().take(3).enumerate() {
                out[i] = item.as_f64().unwrap_or(0.0);
            }
            out
        })
        .unwrap_or([0.0, 0.0, 0.0]);
    let rotation = node
        .get("rotation")
        .and_then(Value::as_array)
        .map(|items| {
            let mut out = [0.0f64; 4];
            for (i, item) in items.iter().take(4).enumerate() {
                out[i] = item.as_f64().unwrap_or(0.0);
            }
            out
        })
        .unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let scale = node
        .get("scale")
        .and_then(Value::as_array)
        .map(|items| {
            let mut out = [1.0f64; 3];
            for (i, item) in items.iter().take(3).enumerate() {
                out[i] = item.as_f64().unwrap_or(1.0);
            }
            out
        })
        .unwrap_or([1.0, 1.0, 1.0]);
    let [x, y, z, w] = rotation;
    let norm = (x * x + y * y + z * z + w * w).sqrt();
    let (x, y, z, w) = if norm > 0.0 {
        (x / norm, y / norm, z / norm, w / norm)
    } else {
        (0.0, 0.0, 0.0, 1.0)
    };
    let rot = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    Ok([
        [
            rot[0][0] * scale[0],
            rot[0][1] * scale[1],
            rot[0][2] * scale[2],
            translation[0],
        ],
        [
            rot[1][0] * scale[0],
            rot[1][1] * scale[1],
            rot[1][2] * scale[2],
            translation[1],
        ],
        [
            rot[2][0] * scale[0],
            rot[2][1] * scale[1],
            rot[2][2] * scale[2],
            translation[2],
        ],
        [0.0, 0.0, 0.0, 1.0],
    ])
}

fn mul_mat4(a: &[[f64; 4]; 4], b: &[[f64; 4]; 4]) -> [[f64; 4]; 4] {
    let mut out = [[0.0f64; 4]; 4];
    for row in 0..4 {
        for col in 0..4 {
            let mut value = 0.0;
            for k in 0..4 {
                value += a[row][k] * b[k][col];
            }
            out[row][col] = value;
        }
    }
    out
}

fn transform_point(matrix: &[[f64; 4]; 4], point: [f64; 3]) -> [f64; 3] {
    [
        matrix[0][0] * point[0] + matrix[0][1] * point[1] + matrix[0][2] * point[2] + matrix[0][3],
        matrix[1][0] * point[0] + matrix[1][1] * point[1] + matrix[1][2] * point[2] + matrix[1][3],
        matrix[2][0] * point[0] + matrix[2][1] * point[1] + matrix[2][2] * point[2] + matrix[2][3],
    ]
}

fn material_color(material: &Value) -> [u8; 4] {
    let values = material
        .get("pbrMetallicRoughness")
        .and_then(|pbr| pbr.get("baseColorFactor"))
        .and_then(Value::as_array);
    let mut out = [255u8; 4];
    if let Some(values) = values {
        for (index, item) in values.iter().take(4).enumerate() {
            let value = item.as_f64().unwrap_or(1.0).clamp(0.0, 1.0);
            out[index] = (value * 255.0).round() as u8;
        }
    }
    out
}

fn world_matrix(
    index: usize,
    local: &[[[f64; 4]; 4]],
    parents: &HashMap<usize, usize>,
    cache: &mut HashMap<usize, [[f64; 4]; 4]>,
    visiting: &mut HashSet<usize>,
) -> Result<[[f64; 4]; 4], ApiError> {
    if let Some(matrix) = cache.get(&index) {
        return Ok(*matrix);
    }
    if !visiting.insert(index) {
        return Err(parse_error(
            "invalid_model_geometry",
            "glTF node hierarchy contains a cycle",
        ));
    }
    let matrix = match parents.get(&index) {
        Some(parent) => {
            let parent_matrix = world_matrix(*parent, local, parents, cache, visiting)?;
            mul_mat4(&parent_matrix, &local[index])
        }
        None => local[index],
    };
    visiting.remove(&index);
    cache.insert(index, matrix);
    Ok(matrix)
}

fn visit_children(
    index: usize,
    node_entries: &[Value],
    local: &[[[f64; 4]; 4]],
    parents: &HashMap<usize, usize>,
    cache: &mut HashMap<usize, [[f64; 4]; 4]>,
    out: &mut Vec<(usize, [[f64; 4]; 4])>,
) -> Result<(), ApiError> {
    let mut visiting = HashSet::new();
    let matrix = world_matrix(index, local, parents, cache, &mut visiting)?;
    out.push((index, matrix));
    if let Some(children) = node_entries[index]
        .get("children")
        .and_then(Value::as_array)
    {
        for child in children {
            if let Some(child) = child.as_u64().map(|v| v as usize) {
                visit_children(child, node_entries, local, parents, cache, out)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn parse(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ModelDocument, ApiError> {
    let mut parsed = ParsedContent::new(
        AssetClass::Model,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let (root, bin_chunk) = if descriptor.format_id == "glb" {
        extract_glb_json(&primary.bytes)?
    } else {
        if primary.bytes.len() as u64 > super::MAX_MODEL_TEXT_BYTES {
            return Err(limit_error(
                "model_input_bytes",
                "glTF JSON exceeds the input size budget",
                super::MAX_MODEL_TEXT_BYTES as usize,
            ));
        }
        let text = super::utf8_text(&primary.bytes, "invalid_gltf", "glTF JSON")?;
        let value: Value = serde_json::from_str(text)
            .map_err(|_| parse_error("invalid_gltf", "glTF JSON is invalid"))?;
        if !value.is_object() {
            return Err(parse_error(
                "invalid_gltf",
                "glTF root must be a JSON object",
            ));
        }
        (value, None)
    };
    let version = root
        .get("asset")
        .and_then(|asset| asset.get("version"))
        .and_then(Value::as_str)
        .ok_or_else(|| parse_error("invalid_gltf", "glTF asset.version is missing"))?;
    if !version.starts_with("2.") {
        return Err(parse_error(
            "unsupported_gltf_version",
            format!("glTF asset version `{version}` is not supported"),
        ));
    }
    parsed.format_version = Some(version.to_string());
    parsed.subtype = Some("gltf".to_string());

    // Extensions used/required: all unknown to the built-in parser are
    // reported; compressed geometry primitives are skipped when parsed.
    let required: HashSet<String> = root
        .get("extensionsRequired")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut extension_names: Vec<(String, bool)> = Vec::new();
    let mut seen_extensions = HashSet::new();
    for (key, is_required) in [("extensionsUsed", false), ("extensionsRequired", true)] {
        if let Some(items) = root.get(key).and_then(Value::as_array) {
            for item in items {
                if let Some(name) = item.as_str()
                    && seen_extensions.insert(name.to_string())
                {
                    extension_names
                        .push((name.to_string(), required.contains(name) || is_required));
                }
            }
        }
    }
    for (name, _is_required) in &extension_names {
        push_partial_warning(
            &mut parsed,
            "unsupported_extension",
            format!("glTF extension `{name}` is not supported by the built-in parser"),
            json!({"extension": name, "required": required.contains(name)}),
        );
    }

    if array(&root, "nodes").len() > MAX_MODEL_NODES {
        return Err(limit_error(
            "model_nodes",
            "glTF node count exceeds the budget",
            MAX_MODEL_NODES,
        ));
    }
    if array(&root, "meshes").len() > MAX_MODEL_MESHES {
        return Err(limit_error(
            "model_meshes",
            "glTF mesh count exceeds the budget",
            MAX_MODEL_MESHES,
        ));
    }
    if array(&root, "materials").len() > MAX_MODEL_MATERIALS {
        return Err(limit_error(
            "model_materials",
            "glTF material count exceeds the budget",
            MAX_MODEL_MATERIALS,
        ));
    }
    if array(&root, "textures").len() > MAX_MODEL_TEXTURES
        || array(&root, "images").len() > MAX_MODEL_TEXTURES
    {
        return Err(limit_error(
            "model_textures",
            "glTF texture count exceeds the budget",
            MAX_MODEL_TEXTURES,
        ));
    }
    if array(&root, "animations").len() > MAX_MODEL_ANIMATIONS {
        return Err(limit_error(
            "model_animations",
            "glTF animation count exceeds the budget",
            MAX_MODEL_ANIMATIONS,
        ));
    }
    if array(&root, "skins").len() > MAX_MODEL_SKINS {
        return Err(limit_error(
            "model_skins",
            "glTF skin count exceeds the budget",
            MAX_MODEL_SKINS,
        ));
    }

    let buffers = parse_buffers(&root, bin_chunk, primary, files, &mut parsed)?;
    let views = parse_views(&root, &buffers, &mut parsed)?;
    let accessors = parse_accessors(&root, &views, &mut parsed)?;
    let doc = Doc {
        _marker: std::marker::PhantomData,
        buffers,
        views,
        accessors,
    };

    // Images and textures.
    let images = array(&root, "images");
    struct ImageInfo {
        path: Option<String>,
        present: bool,
        dims: Option<(u32, u32)>,
    }
    let mut image_infos: Vec<ImageInfo> = Vec::new();
    let mut image_pixels: Vec<Option<TextureImage>> = Vec::new();
    let mut texture_budget = TextureBudget::new();
    for (index, image) in images.iter().enumerate() {
        let mut embedded = false;
        let mut present = false;
        let mut pixels: Option<TextureImage> = None;
        let mut info_path: Option<String> = None;
        if let Some(uri) = image.get("uri").and_then(Value::as_str) {
            if uri.starts_with("data:") {
                embedded = true;
                match decode_data_uri(uri) {
                    Ok(bytes) => {
                        register_dependency(
                            &mut parsed,
                            "texture",
                            &format!("embedded:texture/{index}"),
                            true,
                            None,
                        );
                        texture_budget.reserve_png_bytes(&bytes)?;
                        match crate::preview::media::decode_png_bytes(&bytes) {
                            Ok(decoded) => {
                                info_path = Some(format!("embedded:texture/{index}"));
                                present = true;
                                pixels = Some(TextureImage {
                                    width: decoded.width,
                                    height: decoded.height,
                                    rgba: Arc::new(decoded.rgba),
                                });
                            }
                            Err(_) => push_partial_warning(
                                &mut parsed,
                                "unsupported_texture_format",
                                format!("embedded texture {index} is not a supported PNG image"),
                                json!({"texture": index}),
                            ),
                        }
                    }
                    Err(_) => push_partial_warning(
                        &mut parsed,
                        "invalid_data_uri",
                        format!("embedded texture {index} data URI is invalid"),
                        json!({"texture": index}),
                    ),
                }
            } else {
                let normalized = dependency_path(uri)?;
                info_path = Some(normalized.clone());
                match resolve_dependency(files, primary, uri)? {
                    Some(file) => {
                        register_dependency(&mut parsed, "texture", &normalized, true, Some(file));
                        info_path = Some(file.relative_path.clone());
                        present = true;
                        texture_budget.reserve_file(file)?;
                        match decode_texture_png(file) {
                            Ok(decoded) => {
                                pixels = Some(TextureImage {
                                    width: decoded.width,
                                    height: decoded.height,
                                    rgba: Arc::new(decoded.rgba.clone()),
                                });
                            }
                            Err(_) => push_partial_warning(
                                &mut parsed,
                                "unsupported_texture_format",
                                format!("texture `{normalized}` is not a supported PNG image"),
                                json!({"texture": index, "path": normalized}),
                            ),
                        }
                    }
                    None => {
                        register_dependency(&mut parsed, "texture", &normalized, false, None);
                        push_partial_warning(
                            &mut parsed,
                            "missing_texture_dependency",
                            format!("texture `{normalized}` is missing from the package"),
                            json!({"texture": index, "path": normalized}),
                        );
                    }
                }
            }
        } else if let Some(view_index) = image.get("bufferView").and_then(json_usize) {
            embedded = true;
            let bytes = doc
                .views
                .get(view_index)
                .and_then(|view| doc.buffers.get(view.buffer).map(|buffer| (view, buffer)))
                .and_then(|(view, buffer)| {
                    buffer.get(view.byte_offset..view.byte_offset + view.byte_length)
                })
                .ok_or_else(|| {
                    parse_error(
                        "invalid_model_geometry",
                        "image bufferView is out of bounds",
                    )
                })?;
            register_dependency(
                &mut parsed,
                "texture",
                &format!("embedded:texture/{index}"),
                true,
                None,
            );
            texture_budget.reserve_png_bytes(bytes)?;
            match crate::preview::media::decode_png_bytes(bytes) {
                Ok(decoded) => {
                    info_path = Some(format!("embedded:texture/{index}"));
                    present = true;
                    pixels = Some(TextureImage {
                        width: decoded.width,
                        height: decoded.height,
                        rgba: Arc::new(decoded.rgba),
                    });
                }
                Err(_) => push_partial_warning(
                    &mut parsed,
                    "unsupported_texture_format",
                    format!("embedded texture {index} is not a supported PNG image"),
                    json!({"texture": index}),
                ),
            }
        } else {
            push_partial_warning(
                &mut parsed,
                "invalid_texture_reference",
                format!("image {index} has neither uri nor bufferView"),
                json!({"texture": index}),
            );
        }
        let _ = embedded;
        image_infos.push(ImageInfo {
            path: info_path,
            present,
            dims: pixels.as_ref().map(|p| (p.width, p.height)),
        });
        image_pixels.push(pixels);
    }
    let texture_entries = array(&root, "textures");
    let mut texture_source: Vec<Option<usize>> = Vec::with_capacity(texture_entries.len());
    let mut textures: Vec<Option<TextureImage>> = Vec::with_capacity(texture_entries.len());
    for (index, texture) in texture_entries.iter().enumerate() {
        let source = texture.get("source").and_then(json_usize);
        let valid = source.filter(|source| *source < image_pixels.len());
        if texture.get("source").is_some() && valid.is_none() {
            push_partial_warning(
                &mut parsed,
                "invalid_texture_reference",
                format!("texture {index} references an unknown image"),
                json!({"texture": index}),
            );
        }
        texture_source.push(valid);
        textures.push(valid.and_then(|source| image_pixels[source].clone()));
    }

    // Materials.
    let material_entries = array(&root, "materials");
    let mut materials: Vec<GltfMaterial> = Vec::with_capacity(material_entries.len());
    for material in material_entries {
        let base_color = material_color(material);
        let texture = material
            .get("pbrMetallicRoughness")
            .and_then(|pbr| pbr.get("baseColorTexture"))
            .and_then(|texture| texture.get("index"))
            .and_then(json_usize);
        let texture = texture.and_then(|index| {
            if index < textures.len() {
                Some(index)
            } else {
                push_partial_warning(
                    &mut parsed,
                    "invalid_texture_reference",
                    "material references an unknown texture",
                    json!({"texture": index}),
                );
                None
            }
        });
        materials.push(GltfMaterial {
            base_color,
            texture,
        });
    }
    if materials.is_empty() {
        materials.push(GltfScene::default_material());
    }

    // Build mesh primitives once (local geometry); instantiate via nodes below.
    struct LocalPrimitive {
        positions: Vec<[f64; 3]>,
        normals: Option<Vec<[f64; 3]>>,
        uvs: Option<Vec<[f64; 2]>>,
        indices: Vec<usize>,
        material: usize,
    }
    struct LocalMesh {
        primitives: Vec<LocalPrimitive>,
    }
    let mut total_read_vertices = 0usize;
    let mut total_read_indices = 0usize;
    let mesh_entries = array(&root, "meshes");
    let mut local_meshes: Vec<LocalMesh> = Vec::with_capacity(mesh_entries.len());
    let mut truncated_geometry = false;
    for (mesh_index, mesh) in mesh_entries.iter().enumerate() {
        let mut primitives = Vec::new();
        for (primitive_index, primitive) in array(mesh, "primitives").iter().enumerate() {
            if primitive
                .get("extensions")
                .and_then(Value::as_object)
                .is_some_and(|object| !object.is_empty())
            {
                push_partial_warning(
                    &mut parsed,
                    "unsupported_primitive_extension",
                    format!(
                        "mesh {mesh_index} primitive {primitive_index} uses an unsupported extension and was skipped"
                    ),
                    json!({"mesh": mesh_index, "primitive": primitive_index}),
                );
                continue;
            }
            let mode = primitive.get("mode").and_then(json_u64).unwrap_or(4);
            if mode != 4 {
                push_partial_warning(
                    &mut parsed,
                    "unsupported_primitive_mode",
                    format!(
                        "mesh {mesh_index} primitive {primitive_index} mode {mode} is not TRIANGLES"
                    ),
                    json!({"mesh": mesh_index, "primitive": primitive_index, "mode": mode}),
                );
                continue;
            }
            let Some(attributes) = primitive.get("attributes").and_then(Value::as_object) else {
                push_partial_warning(
                    &mut parsed,
                    "invalid_primitive_geometry",
                    format!("mesh {mesh_index} primitive {primitive_index} has no attributes"),
                    json!({"mesh": mesh_index, "primitive": primitive_index}),
                );
                continue;
            };
            let Some(position_index) = attributes.get("POSITION").and_then(json_usize) else {
                push_partial_warning(
                    &mut parsed,
                    "invalid_primitive_geometry",
                    format!(
                        "mesh {mesh_index} primitive {primitive_index} has no POSITION accessor"
                    ),
                    json!({"mesh": mesh_index, "primitive": primitive_index}),
                );
                continue;
            };
            let declared_positions = doc
                .accessors
                .get(position_index)
                .map(|accessor| accessor.count)
                .ok_or_else(|| {
                    parse_error(
                        "invalid_model_geometry",
                        "primitive POSITION accessor does not exist",
                    )
                })?;
            let remaining_vertices = MAX_MODEL_VERTICES.saturating_sub(total_read_vertices);
            let take_vertices = declared_positions.min(remaining_vertices);
            if take_vertices < declared_positions {
                truncated_geometry = true;
            }
            let position_rows = read_accessor_rows(&doc, position_index, take_vertices)?;
            let mut positions = Vec::with_capacity(position_rows.len());
            for row in position_rows {
                if row.len() < 3 {
                    return Err(parse_error(
                        "invalid_model_geometry",
                        "POSITION accessor is not VEC3",
                    ));
                }
                positions.push([row[0], row[1], row[2]]);
            }
            total_read_vertices += positions.len();
            let normal_rows = attributes
                .get("NORMAL")
                .and_then(json_usize)
                .map(|index| read_accessor_rows(&doc, index, positions.len()))
                .transpose()?
                .unwrap_or_default();
            let normals = if normal_rows.len() == positions.len()
                && !normal_rows.is_empty()
                && normal_rows.iter().all(|row| row.len() >= 3)
            {
                Some(
                    normal_rows
                        .into_iter()
                        .map(|row| [row[0], row[1], row[2]])
                        .collect(),
                )
            } else {
                None
            };
            let uv_rows = attributes
                .get("TEXCOORD_0")
                .and_then(json_usize)
                .map(|index| read_accessor_rows(&doc, index, positions.len()))
                .transpose()?
                .unwrap_or_default();
            let uvs = if uv_rows.len() == positions.len()
                && !uv_rows.is_empty()
                && uv_rows.iter().all(|row| row.len() >= 2)
            {
                Some(
                    uv_rows
                        .into_iter()
                        .map(|row| [row[0], row[1]])
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            };
            let index_accessor = primitive.get("indices").and_then(json_usize);
            let indices = if let Some(accessor_index) = index_accessor {
                let declared = doc
                    .accessors
                    .get(accessor_index)
                    .map(|accessor| accessor.count)
                    .unwrap_or(0);
                let remaining_indices = MAX_MODEL_INDEX_VALUES.saturating_sub(total_read_indices);
                let max_values = declared.min(remaining_indices);
                if max_values < declared {
                    truncated_geometry = true;
                }
                let indices = read_indices(&doc, accessor_index, max_values)?;
                total_read_indices = total_read_indices.saturating_add(indices.len());
                indices
            } else {
                positions
                    .iter()
                    .enumerate()
                    .map(|(index, _)| index)
                    .collect()
            };
            let material = primitive
                .get("material")
                .and_then(json_usize)
                .map(|index| {
                    if index < materials.len() {
                        index
                    } else {
                        push_partial_warning(
                            &mut parsed,
                            "invalid_material_index",
                            "primitive references an unknown material; the default material is used",
                            json!({"material": index}),
                        );
                        0
                    }
                })
                .unwrap_or(0);
            primitives.push(LocalPrimitive {
                positions,
                normals,
                uvs,
                indices,
                material,
            });
        }
        local_meshes.push(LocalMesh { primitives });
    }
    if truncated_geometry {
        push_partial_warning(
            &mut parsed,
            "model_geometry_truncated",
            "glTF geometry exceeded the vertex or triangle budget and was truncated",
            json!({"max_vertices": MAX_MODEL_VERTICES, "max_triangles": MAX_MODEL_TRIANGLES}),
        );
    }

    // Node validation and world transforms.
    let node_entries = array(&root, "nodes");
    let mut node_local: Vec<[[f64; 4]; 4]> = Vec::with_capacity(node_entries.len());
    for (index, node) in node_entries.iter().enumerate() {
        if let Some(mesh) = node.get("mesh").and_then(json_usize)
            && mesh >= mesh_entries.len()
        {
            return Err(parse_error(
                "invalid_model_geometry",
                format!("node {index} references an unknown mesh"),
            ));
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children {
                let child = child.as_u64().map(|v| v as usize).ok_or_else(|| {
                    parse_error(
                        "invalid_model_geometry",
                        "node child index must be an integer",
                    )
                })?;
                if child >= node_entries.len() {
                    return Err(parse_error(
                        "invalid_model_geometry",
                        format!("node {index} references an unknown child"),
                    ));
                }
            }
        }
        node_local.push(node_matrix(node, index)?);
    }
    let mut parents: HashMap<usize, usize> = HashMap::new();
    for (index, node) in node_entries.iter().enumerate() {
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children {
                if let Some(child) = child.as_u64().map(|v| v as usize) {
                    parents.insert(child, index);
                }
            }
        }
    }
    let mut world_cache: HashMap<usize, [[f64; 4]; 4]> = HashMap::new();
    let mut instance_order: Vec<(usize, [[f64; 4]; 4])> = Vec::new();
    let scenes = array(&root, "scenes");
    if !scenes.is_empty() {
        let scene_index = root.get("scene").and_then(json_usize).unwrap_or(0);
        let scene = scenes.get(scene_index).ok_or_else(|| {
            parse_error(
                "invalid_model_geometry",
                "glTF default scene index is invalid",
            )
        })?;
        let mut visiting = HashSet::new();
        for node in scene
            .get("nodes")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            let index = node.as_u64().map(|v| v as usize).ok_or_else(|| {
                parse_error(
                    "invalid_model_geometry",
                    "scene node index must be an integer",
                )
            })?;
            if index >= node_entries.len() {
                return Err(parse_error(
                    "invalid_model_geometry",
                    "scene references an unknown node",
                ));
            }
            let matrix = world_matrix(
                index,
                &node_local,
                &parents,
                &mut world_cache,
                &mut visiting,
            )?;
            instance_order.push((index, matrix));
        }
        // Children of a scene node are still instantiated in traversal order.
        let mut expanded: Vec<(usize, [[f64; 4]; 4])> = Vec::new();
        if !instance_order.is_empty() {
            expanded.clear();
            for (index, _) in &instance_order {
                visit_children(
                    *index,
                    node_entries,
                    &node_local,
                    &parents,
                    &mut world_cache,
                    &mut expanded,
                )?;
            }
        }
        instance_order = expanded;
    } else if !node_entries.is_empty() {
        let roots: Vec<usize> = (0..node_entries.len())
            .filter(|index| !parents.contains_key(index))
            .collect();
        let mut out = Vec::new();
        for root in roots {
            visit_children(
                root,
                node_entries,
                &node_local,
                &parents,
                &mut world_cache,
                &mut out,
            )?;
        }
        instance_order = out;
    } else {
        // No nodes: instantiate each mesh with identity transform.
        for index in 0..local_meshes.len() {
            instance_order.push((
                usize::MAX,
                [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ],
            ));
            let _ = index;
        }
    }

    // Instantiate geometry.
    let mut triangles: Vec<GltfTriangle> = Vec::new();
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut saw_position = false;
    let mut index_warning_count = 0usize;
    let mut truncated_triangles = false;
    let mut identity_mesh_index = 0usize;
    for (node_index, matrix) in &instance_order {
        let mesh_index = if *node_index == usize::MAX {
            let value = identity_mesh_index;
            identity_mesh_index += 1;
            value
        } else {
            match node_entries[*node_index].get("mesh").and_then(json_usize) {
                Some(mesh) => mesh,
                None => continue,
            }
        };
        let Some(mesh) = local_meshes.get(mesh_index) else {
            continue;
        };
        for primitive in &mesh.primitives {
            let positions: Vec<[f64; 3]> = primitive
                .positions
                .iter()
                .map(|point| transform_point(matrix, *point))
                .collect();
            for point in &positions {
                saw_position = true;
                for axis in 0..3 {
                    if point[axis] < min[axis] {
                        min[axis] = point[axis];
                    }
                    if point[axis] > max[axis] {
                        max[axis] = point[axis];
                    }
                }
            }
            let triangle_count = primitive.indices.len() / 3;
            for triangle_index in 0..triangle_count {
                if triangles.len() >= MAX_MODEL_TRIANGLES {
                    truncated_triangles = true;
                    break;
                }
                let i0 = primitive.indices[triangle_index * 3];
                let i1 = primitive.indices[triangle_index * 3 + 1];
                let i2 = primitive.indices[triangle_index * 3 + 2];
                if i0 >= positions.len() || i1 >= positions.len() || i2 >= positions.len() {
                    index_warning_count += 1;
                    continue;
                }
                let local_normals = primitive
                    .normals
                    .as_ref()
                    .map(|normals| [normals[i0], normals[i1], normals[i2]]);
                let local_uvs = primitive
                    .uvs
                    .as_ref()
                    .map(|uvs| [uvs[i0], uvs[i1], uvs[i2]]);
                triangles.push(GltfTriangle {
                    positions: [positions[i0], positions[i1], positions[i2]],
                    normals: local_normals,
                    uvs: local_uvs,
                    material: primitive.material.min(materials.len().saturating_sub(1)),
                });
            }
            if truncated_triangles {
                break;
            }
        }
        if truncated_triangles {
            break;
        }
    }
    if index_warning_count > 0 {
        push_partial_warning(
            &mut parsed,
            "invalid_primitive_index",
            format!(
                "{index_warning_count} glTF triangles referenced out-of-range vertices and were skipped"
            ),
            json!({"skipped": index_warning_count}),
        );
    }
    if truncated_triangles {
        push_partial_warning(
            &mut parsed,
            "model_geometry_truncated",
            "glTF triangle count exceeded the budget and was truncated",
            json!({"max_triangles": MAX_MODEL_TRIANGLES}),
        );
    }
    if !saw_position {
        min = [0.0, 0.0, 0.0];
        max = [0.0, 0.0, 0.0];
        push_partial_warning(
            &mut parsed,
            "no_renderable_geometry",
            "glTF contains no renderable triangle geometry",
            json!({}),
        );
    }

    // Build deterministic content units and statistics.
    let mut used_node_names = HashSet::new();
    let mut node_display_names = Vec::new();
    for (index, node) in node_entries.iter().enumerate() {
        let raw = node
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("node-{index}"));
        let name = unique_name(&raw, &mut used_node_names, "model_node", &mut parsed);
        let mesh = node.get("mesh").and_then(json_usize);
        node_display_names.push(name.clone());
        push_unit(
            &mut parsed,
            build_unit(
                "model_node",
                FileRole::Primary,
                0,
                Some(primary.relative_path.clone()),
                json!({"kind": "model_node", "path": format!("/nodes/{index}"), "index": index}),
                format!("model_node {name}"),
                json!({"name": name, "index": index, "mesh": mesh}),
            ),
        );
    }

    let mut used_mesh_names = HashSet::new();
    let mut mesh_display_names = Vec::new();
    for (index, mesh) in mesh_entries.iter().enumerate() {
        let raw = mesh
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("mesh-{index}"));
        let name = unique_name(&raw, &mut used_mesh_names, "model_mesh", &mut parsed);
        let primitive_count = array(mesh, "primitives").len();
        mesh_display_names.push(name.clone());
        push_unit(
            &mut parsed,
            build_unit(
                "model_mesh",
                FileRole::Primary,
                0,
                Some(primary.relative_path.clone()),
                json!({"kind": "model_mesh", "path": format!("/meshes/{index}"), "index": index}),
                format!("model_mesh {name}"),
                json!({"name": name, "index": index, "primitive_count": primitive_count}),
            ),
        );
    }

    let mut used_material_names = HashSet::new();
    let mut material_names = Vec::new();
    for (index, material) in material_entries.iter().enumerate() {
        let raw = material
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("material-{index}"));
        let name = unique_name(
            &raw,
            &mut used_material_names,
            "model_material",
            &mut parsed,
        );
        material_names.push(name.clone());
        let texture = material
            .get("pbrMetallicRoughness")
            .and_then(|pbr| pbr.get("baseColorTexture"))
            .and_then(|texture| texture.get("index"))
            .and_then(json_usize);
        push_unit(
            &mut parsed,
            build_unit(
                "model_material",
                FileRole::Primary,
                0,
                Some(primary.relative_path.clone()),
                json!({"kind": "model_material", "path": format!("/materials/{index}"), "index": index}),
                format!("model_material {name}"),
                json!({"name": name, "index": index, "texture": texture}),
            ),
        );
    }

    let mut used_texture_names = HashSet::new();
    let mut texture_names = Vec::new();
    let mut texture_files = Vec::new();
    for (index, image) in images.iter().enumerate() {
        let fallback_name = image_infos[index]
            .path
            .as_deref()
            .map(|path| path.rsplit('/').next().unwrap_or(path).to_string())
            .unwrap_or_else(|| format!("texture-{index}"));
        let raw = image
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or(fallback_name);
        let name = unique_name(&raw, &mut used_texture_names, "model_texture", &mut parsed);
        texture_names.push(name.clone());
        let ImageInfo {
            path: info_path,
            present,
            dims,
        } = &image_infos[index];
        let file = info_path
            .as_deref()
            .and_then(|path| files.iter().find(|file| file.relative_path == path));
        let (role, ordinal, relative_path) = match file {
            Some(file) => (file.role, file.ordinal, Some(file.relative_path.clone())),
            None if info_path
                .as_deref()
                .is_some_and(|path| path.starts_with("embedded:")) =>
            {
                (
                    FileRole::Primary,
                    primary.ordinal,
                    Some(primary.relative_path.clone()),
                )
            }
            None => (FileRole::Texture, 0, info_path.clone()),
        };
        let unit_text = match &relative_path {
            Some(path) => format!("model_texture {name} {path}"),
            None => format!("model_texture {name}"),
        };
        push_unit(
            &mut parsed,
            build_unit(
                "model_texture",
                role,
                ordinal,
                relative_path.clone(),
                json!({"kind": "model_texture", "path": format!("/images/{index}"), "index": index}),
                unit_text,
                json!({
                    "name": name,
                    "index": index,
                    "relative_path": relative_path,
                    "present": present,
                    "width": dims.map(|d| d.0),
                    "height": dims.map(|d| d.1),
                }),
            ),
        );
        texture_files.push(json!({
            "role": crate::assets::role_as_str(role),
            "ordinal": ordinal,
            "relative_path": relative_path,
            "present": present,
            "width": dims.map(|d| d.0),
            "height": dims.map(|d| d.1),
        }));
    }

    let mut used_skin_names = HashSet::new();
    let mut skin_names = Vec::new();
    for (index, skin) in array(&root, "skins").iter().enumerate() {
        let raw = skin
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("skin-{index}"));
        let name = unique_name(&raw, &mut used_skin_names, "model_skin", &mut parsed);
        let joints = array(skin, "joints");
        for joint in joints {
            let joint = joint.as_u64().map(|v| v as usize).unwrap_or(usize::MAX);
            if joint >= node_entries.len() {
                return Err(parse_error(
                    "invalid_model_geometry",
                    format!("skin {index} references an unknown joint node"),
                ));
            }
        }
        if let Some(ibm) = skin.get("inverseBindMatrices").and_then(json_usize)
            && ibm >= doc.accessors.len()
        {
            return Err(parse_error(
                "invalid_model_geometry",
                format!("skin {index} inverseBindMatrices accessor does not exist"),
            ));
        }
        skin_names.push(name.clone());
        push_unit(
            &mut parsed,
            build_unit(
                "model_skin",
                FileRole::Primary,
                0,
                Some(primary.relative_path.clone()),
                json!({"kind": "model_skin", "path": format!("/skins/{index}"), "index": index}),
                format!("model_skin {name}"),
                json!({"name": name, "index": index, "joint_count": joints.len()}),
            ),
        );
    }

    let mut used_animation_names = HashSet::new();
    let mut animation_names = Vec::new();
    for (index, animation) in array(&root, "animations").iter().enumerate() {
        let raw = animation
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("animation-{index}"));
        let name = unique_name(
            &raw,
            &mut used_animation_names,
            "model_animation",
            &mut parsed,
        );
        let channels = array(animation, "channels");
        let samplers = array(animation, "samplers");
        for channel in channels {
            let Some(sampler) = channel.get("sampler").and_then(json_usize) else {
                return Err(parse_error(
                    "invalid_model_geometry",
                    format!("animation {index} channel is missing a sampler"),
                ));
            };
            if sampler >= samplers.len() {
                return Err(parse_error(
                    "invalid_model_geometry",
                    format!("animation {index} references an unknown sampler"),
                ));
            }
        }
        for sampler in samplers {
            for key in ["input", "output"] {
                if let Some(accessor_index) = sampler.get(key).and_then(json_usize) {
                    let accessor = doc.accessors.get(accessor_index).ok_or_else(|| {
                        parse_error(
                            "invalid_model_geometry",
                            format!("animation {index} sampler {key} accessor does not exist"),
                        )
                    })?;
                    if accessor.count == 0 {
                        return Err(parse_error(
                            "invalid_model_geometry",
                            format!("animation {index} sampler {key} accessor is empty"),
                        ));
                    }
                } else {
                    return Err(parse_error(
                        "invalid_model_geometry",
                        format!("animation {index} sampler is missing {key}"),
                    ));
                }
            }
        }
        animation_names.push(name.clone());
        push_unit(
            &mut parsed,
            build_unit(
                "model_animation",
                FileRole::Primary,
                0,
                Some(primary.relative_path.clone()),
                json!({"kind": "model_animation", "path": format!("/animations/{index}"), "index": index}),
                format!("model_animation {name}"),
                json!({"name": name, "index": index, "channel_count": channels.len(), "sampler_count": samplers.len()}),
            ),
        );
    }

    let vertex_count: usize = local_meshes
        .iter()
        .flat_map(|mesh| mesh.primitives.iter())
        .map(|primitive| primitive.positions.len())
        .sum();
    let triangle_count = triangles.len();
    let bounds = if saw_position {
        json!({"min": min, "max": max})
    } else {
        json!({"min": [0.0, 0.0, 0.0], "max": [0.0, 0.0, 0.0]})
    };
    parsed.statistics = json!({
        "family": "3d",
        "format": descriptor.format_id,
        "format_version": version,
        "generator": root.get("asset").and_then(|asset| asset.get("generator")).and_then(Value::as_str),
        "vertex_count": vertex_count,
        "triangle_count": triangle_count,
        "node_count": node_entries.len(),
        "mesh_count": mesh_entries.len(),
        "material_count": material_entries.len(),
        "texture_count": images.len(),
        "skin_count": array(&root, "skins").len(),
        "animation_count": array(&root, "animations").len(),
        "bounds": bounds,
        "node_names": node_display_names,
        "mesh_names": mesh_display_names,
        "material_names": material_names,
        "texture_names": texture_names,
        "skin_names": skin_names,
        "action_names": animation_names,
        "texture_files": texture_files,
        "extensions": extension_names.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>(),
    });
    parsed.limitations = vec![
        "preview rasterizer supports triangles with base color/PNG base color textures only"
            .to_string(),
        "compressed geometry extensions (Draco/meshopt) are parsed as warnings and not decoded"
            .to_string(),
    ];

    let _ = FrameStructureMode::None;
    let _ = Rect {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };
    let scene = GltfScene {
        triangles,
        materials,
        textures,
        bounds_min: min,
        bounds_max: max,
        truncated: truncated_geometry || truncated_triangles,
    };
    Ok(ModelDocument {
        content: parsed,
        scene: ModelScene::Gltf(scene),
    })
}

//! Wavefront OBJ/MTL parser with package dependency closure.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Value, json};
use shiori_api::{ApiError, AssetClass, FileRole};

use super::gltf::{GltfMaterial, GltfTriangle, TextureImage};
use super::{
    MAX_MODEL_MATERIALS, MAX_MODEL_TEXTURES, MAX_MODEL_TRIANGLES, MAX_MODEL_VERTICES,
    ModelDocument, ModelScene, TextureBudget, build_unit, decode_texture_png, dependency_path,
    limit_error, parse_error, push_partial_warning, push_unit, register_dependency,
    resolve_dependency, unique_name,
};
use crate::content::{FormatDescriptor, PackageFile, ParsedContent};

#[derive(Debug, Clone)]
pub(crate) struct ObjScene {
    pub triangles: Vec<GltfTriangle>,
    pub materials: Vec<GltfMaterial>,
    pub textures: Vec<Option<TextureImage>>,
    pub bounds_min: [f64; 3],
    pub bounds_max: [f64; 3],
    pub truncated: bool,
}

#[derive(Debug, Clone)]
struct ObjMaterialEntry {
    raw_name: String,
    display_name: String,
    base_color: [u8; 4],
    texture_ref: Option<String>,
    texture_index: Option<usize>,
    defined: bool,
}

#[derive(Debug, Clone)]
struct ObjTextureEntry {
    reference: String,
    relative_path: String,
    present: bool,
    dims: Option<(u32, u32)>,
    file_role: FileRole,
    file_ordinal: u32,
}

struct ObjObject {
    raw_name: String,
    display_name: String,
    face_count: usize,
    triangle_count: usize,
}

struct ObjParser<'a> {
    parsed: ParsedContent,
    primary: &'a PackageFile,
    files: &'a [PackageFile],
    positions: Vec<[f64; 3]>,
    uvs: Vec<[f64; 2]>,
    normals: Vec<[f64; 3]>,
    objects: Vec<ObjObject>,
    current_object: Option<usize>,
    materials: Vec<ObjMaterialEntry>,
    material_map: HashMap<String, usize>,
    textures: Vec<ObjTextureEntry>,
    texture_pixels: Vec<Option<TextureImage>>,
    texture_map: HashMap<String, usize>,
    texture_budget: TextureBudget,
    current_material: usize,
    triangles: Vec<GltfTriangle>,
    truncated_geometry: bool,
    invalid_faces: usize,
    truncated_vertices: bool,
}

impl<'a> ObjParser<'a> {
    fn new(
        descriptor: &FormatDescriptor,
        primary: &'a PackageFile,
        files: &'a [PackageFile],
    ) -> Self {
        let mut parsed = ParsedContent::new(
            AssetClass::Model,
            descriptor.format_id,
            descriptor.subtype,
            descriptor.parser_id,
            descriptor.parser_version,
        );
        parsed.format_version = Some("wavefront-obj".to_string());
        parsed.subtype = Some("obj".to_string());
        Self {
            parsed,
            primary,
            files,
            positions: Vec::new(),
            uvs: Vec::new(),
            normals: Vec::new(),
            objects: Vec::new(),
            current_object: None,
            materials: Vec::new(),
            material_map: HashMap::new(),
            textures: Vec::new(),
            texture_pixels: Vec::new(),
            texture_map: HashMap::new(),
            texture_budget: TextureBudget::new(),
            current_material: 0,
            triangles: Vec::new(),
            truncated_geometry: false,
            invalid_faces: 0,
            truncated_vertices: false,
        }
    }

    fn ensure_object(&mut self, raw_name: Option<String>) -> usize {
        if let Some(index) = self.current_object {
            return index;
        }
        let raw = raw_name.unwrap_or_else(|| "default".to_string());
        self.objects.push(ObjObject {
            raw_name: raw.clone(),
            display_name: raw,
            face_count: 0,
            triangle_count: 0,
        });
        let index = self.objects.len() - 1;
        self.current_object = Some(index);
        index
    }

    fn start_object(&mut self, raw_name: String) {
        self.objects.push(ObjObject {
            raw_name: raw_name.clone(),
            display_name: raw_name,
            face_count: 0,
            triangle_count: 0,
        });
        self.current_object = Some(self.objects.len() - 1);
    }

    fn ensure_material(&mut self, raw_name: &str, defined: bool) -> usize {
        if let Some(index) = self.material_map.get(raw_name) {
            if defined && let Some(entry) = self.materials.get_mut(*index) {
                if !entry.defined {
                    entry.defined = true;
                } else {
                    push_partial_warning(
                        &mut self.parsed,
                        "duplicate_material_name",
                        format!("duplicate OBJ material `{raw_name}` was ignored"),
                        json!({"name": raw_name}),
                    );
                }
            }
            return *index;
        }
        if self.materials.len() >= MAX_MODEL_MATERIALS {
            return 0;
        }
        let index = self.materials.len();
        self.materials.push(ObjMaterialEntry {
            raw_name: raw_name.to_string(),
            display_name: raw_name.to_string(),
            base_color: [200, 200, 200, 255],
            texture_ref: None,
            texture_index: None,
            defined,
        });
        self.material_map.insert(raw_name.to_string(), index);
        index
    }

    fn set_current_material(&mut self, raw_name: &str) {
        let index = self.ensure_material(raw_name, false);
        if !self.materials[index].defined
            && !self
                .parsed
                .warnings
                .iter()
                .any(|warning| warning.code == "missing_material_definition")
            && !self
                .parsed
                .dependencies
                .iter()
                .any(|dep| dep.kind == "material" && !dep.present)
        {
            // The MTL file may appear later; report once at the end if the
            // material remains undefined.
        }
        self.current_material = index;
    }

    fn register_texture(&mut self, reference: &str) -> Result<Option<usize>, ApiError> {
        let normalized = dependency_path(reference)?;
        if let Some(index) = self.texture_map.get(&normalized) {
            return Ok(Some(*index));
        }
        if self.textures.len() >= MAX_MODEL_TEXTURES {
            return Err(limit_error(
                "model_textures",
                "OBJ texture reference count exceeds the budget",
                MAX_MODEL_TEXTURES,
            ));
        }
        let file = resolve_dependency(self.files, self.primary, &normalized)?;
        let mut present = false;
        let mut dims = None;
        let mut pixels = None;
        let mut relative_path = normalized.clone();
        let mut role = FileRole::Primary;
        let mut ordinal = 0u32;
        match file {
            Some(file) => {
                relative_path = file.relative_path.clone();
                role = file.role;
                ordinal = file.ordinal;
                present = true;
                register_dependency(&mut self.parsed, "texture", &normalized, true, Some(file));
                self.texture_budget.reserve_file(file)?;
                match decode_texture_png(file) {
                    Ok(decoded) => {
                        dims = Some((decoded.width, decoded.height));
                        pixels = Some(TextureImage {
                            width: decoded.width,
                            height: decoded.height,
                            rgba: Arc::new(decoded.rgba.clone()),
                        });
                    }
                    Err(_) => {
                        present = false;
                        push_partial_warning(
                            &mut self.parsed,
                            "unsupported_texture_format",
                            format!("texture `{normalized}` is not a supported PNG image"),
                            json!({"path": normalized}),
                        );
                    }
                }
            }
            None => {
                register_dependency(&mut self.parsed, "texture", &normalized, false, None);
                push_partial_warning(
                    &mut self.parsed,
                    "missing_texture_dependency",
                    format!("texture `{normalized}` is missing from the package"),
                    json!({"path": normalized}),
                );
            }
        }
        let index = self.textures.len();
        self.textures.push(ObjTextureEntry {
            reference: reference.to_string(),
            relative_path,
            present,
            dims,
            file_role: role,
            file_ordinal: ordinal,
        });
        self.texture_pixels.push(pixels);
        self.texture_map.insert(normalized, index);
        Ok(Some(index))
    }

    fn parse_mtl(&mut self, reference: &str) -> Result<(), ApiError> {
        let normalized = dependency_path(reference)?;
        let Some(file) = resolve_dependency(self.files, self.primary, reference)? else {
            register_dependency(&mut self.parsed, "material", &normalized, false, None);
            push_partial_warning(
                &mut self.parsed,
                "missing_material_library",
                format!("material library `{normalized}` is missing from the package"),
                json!({"path": normalized}),
            );
            return Ok(());
        };
        register_dependency(&mut self.parsed, "material", &normalized, true, Some(file));
        if file.bytes.len() as u64 > super::MAX_MODEL_TEXT_BYTES {
            return Err(limit_error(
                "model_input_bytes",
                "OBJ material library exceeds the input size budget",
                super::MAX_MODEL_TEXT_BYTES as usize,
            ));
        }
        let Ok(text) = std::str::from_utf8(super::strip_bom(&file.bytes)) else {
            push_partial_warning(
                &mut self.parsed,
                "invalid_material_library",
                format!("material library `{normalized}` is not valid UTF-8"),
                json!({"path": normalized}),
            );
            return Ok(());
        };
        let mut current: Option<usize> = None;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            let Some(keyword) = parts.next() else {
                continue;
            };
            match keyword.to_ascii_lowercase().as_str() {
                "newmtl" => {
                    let name = parts.collect::<Vec<_>>().join(" ");
                    if name.is_empty() {
                        continue;
                    }
                    let existed = self.material_map.contains_key(&name);
                    let index = self.ensure_material(&name, true);
                    if existed {
                        // ensure_material reported duplicate if it was defined.
                    }
                    current = Some(index);
                }
                "kd" => {
                    if let Some(index) = current {
                        let values: Vec<f64> = parts.filter_map(|part| part.parse().ok()).collect();
                        if values.len() >= 3
                            && let Some(entry) = self.materials.get_mut(index)
                        {
                            entry.base_color[0] = (values[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                            entry.base_color[1] = (values[1].clamp(0.0, 1.0) * 255.0).round() as u8;
                            entry.base_color[2] = (values[2].clamp(0.0, 1.0) * 255.0).round() as u8;
                        }
                    }
                }
                "d" => {
                    if let Some(index) = current
                        && let Some(alpha) = parts.next().and_then(|part| part.parse::<f64>().ok())
                        && let Some(entry) = self.materials.get_mut(index)
                    {
                        entry.base_color[3] = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                }
                "tr" => {
                    if let Some(index) = current
                        && let Some(transparency) =
                            parts.next().and_then(|part| part.parse::<f64>().ok())
                        && let Some(entry) = self.materials.get_mut(index)
                    {
                        entry.base_color[3] =
                            ((1.0 - transparency).clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                }
                "map_kd" => {
                    let Some(index) = current else { continue };
                    let tokens: Vec<&str> = parts.collect();
                    let Some(reference) = tokens.last().copied() else {
                        continue;
                    };
                    let texture_index = self.register_texture(reference)?;
                    if let Some(entry) = self.materials.get_mut(index) {
                        entry.texture_ref = Some(dependency_path(reference)?);
                        entry.texture_index = texture_index;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn resolve_index(raw: &str, len: usize) -> Option<usize> {
        let value: i64 = raw.parse().ok()?;
        if value == 0 {
            return None;
        }
        let index = if value > 0 {
            value - 1
        } else {
            len as i64 + value
        };
        if index < 0 || index >= len as i64 {
            None
        } else {
            Some(index as usize)
        }
    }

    fn parse_face(&mut self, tokens: &[&str]) {
        if tokens.len() < 3 {
            self.invalid_faces += 1;
            return;
        }
        let mut face: Vec<(usize, Option<usize>, Option<usize>)> = Vec::with_capacity(tokens.len());
        for token in tokens {
            let parts: Vec<&str> = token.split('/').collect();
            if parts.len() > 3 {
                self.invalid_faces += 1;
                return;
            }
            let Some(vertex) = Self::resolve_index(parts[0], self.positions.len()) else {
                self.invalid_faces += 1;
                return;
            };
            let uv = match parts.get(1).copied().filter(|part| !part.is_empty()) {
                Some(raw) => match Self::resolve_index(raw, self.uvs.len()) {
                    Some(index) => Some(index),
                    None => {
                        self.invalid_faces += 1;
                        return;
                    }
                },
                None => None,
            };
            let normal = match parts.get(2).copied().filter(|part| !part.is_empty()) {
                Some(raw) => match Self::resolve_index(raw, self.normals.len()) {
                    Some(index) => Some(index),
                    None => {
                        self.invalid_faces += 1;
                        return;
                    }
                },
                None => None,
            };
            face.push((vertex, uv, normal));
        }
        let object_index = self.ensure_object(None);
        let material = self.current_material;
        let mut added = 0usize;
        for index in 1..face.len().saturating_sub(1) {
            if self.triangles.len() >= MAX_MODEL_TRIANGLES {
                self.truncated_geometry = true;
                break;
            }
            let picked = [face[0], face[index], face[index + 1]];
            let positions = [
                self.positions[picked[0].0],
                self.positions[picked[1].0],
                self.positions[picked[2].0],
            ];
            let normals = if picked.iter().all(|item| item.2.is_some()) {
                Some([
                    self.normals[picked[0].2.unwrap()],
                    self.normals[picked[1].2.unwrap()],
                    self.normals[picked[2].2.unwrap()],
                ])
            } else {
                None
            };
            let uvs = if picked.iter().all(|item| item.1.is_some()) {
                Some([
                    self.uvs[picked[0].1.unwrap()],
                    self.uvs[picked[1].1.unwrap()],
                    self.uvs[picked[2].1.unwrap()],
                ])
            } else {
                None
            };
            self.triangles.push(GltfTriangle {
                positions,
                normals,
                uvs,
                material,
            });
            added += 1;
        }
        if let Some(object) = self.objects.get_mut(object_index) {
            object.face_count += 1;
            object.triangle_count += added;
        }
    }

    fn finish(mut self) -> Result<ModelDocument, ApiError> {
        if self.positions.is_empty() {
            return Err(parse_error(
                "invalid_model_geometry",
                "OBJ file contains no vertices",
            ));
        }
        if self.objects.is_empty() {
            let raw = "default".to_string();
            self.objects.push(ObjObject {
                raw_name: raw.clone(),
                display_name: raw,
                face_count: 0,
                triangle_count: 0,
            });
        }
        if self.invalid_faces > 0 {
            push_partial_warning(
                &mut self.parsed,
                "invalid_obj_face_index",
                format!(
                    "{} OBJ faces referenced out-of-range vertices and were skipped",
                    self.invalid_faces
                ),
                json!({"skipped_faces": self.invalid_faces}),
            );
        }
        if self.truncated_geometry || self.truncated_vertices {
            push_partial_warning(
                &mut self.parsed,
                "model_geometry_truncated",
                "OBJ geometry exceeded the vertex or triangle budget and was truncated",
                json!({"max_vertices": MAX_MODEL_VERTICES, "max_triangles": MAX_MODEL_TRIANGLES}),
            );
        }
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for point in &self.positions {
            for axis in 0..3 {
                min[axis] = min[axis].min(point[axis]);
                max[axis] = max[axis].max(point[axis]);
            }
        }
        if self.triangles.is_empty() {
            push_partial_warning(
                &mut self.parsed,
                "no_renderable_geometry",
                "OBJ file contains no renderable triangles",
                json!({}),
            );
        }

        // Material display names (deterministic, duplicate-safe).
        let mut used_material_names = HashSet::new();
        let mut material_names = Vec::new();
        for index in 0..self.materials.len() {
            let raw = self.materials[index].raw_name.clone();
            let display = unique_name(
                &raw,
                &mut used_material_names,
                "model_material",
                &mut self.parsed,
            );
            self.materials[index].display_name = display.clone();
            material_names.push(display);
        }
        for material in &self.materials {
            if !material.defined
                && material.raw_name != "default"
                && !self
                    .parsed
                    .dependencies
                    .iter()
                    .any(|dep| dep.kind == "material" && !dep.present)
            {
                // Material referenced without a definition and without a
                // missing MTL library; keep parse success with a warning.
            }
        }
        if !self
            .materials
            .iter()
            .any(|material| material.raw_name == "default" && !material.defined)
            && self
                .materials
                .iter()
                .any(|material| !material.defined && material.raw_name != "default")
        {
            push_partial_warning(
                &mut self.parsed,
                "missing_material_definition",
                "OBJ references materials without an MTL definition",
                json!({}),
            );
        }

        let mut used_node_names = HashSet::new();
        let mut node_display_names = Vec::new();
        let mut used_mesh_names = HashSet::new();
        let mut mesh_display_names = Vec::new();
        for (index, object) in self.objects.iter_mut().enumerate() {
            let display = unique_name(
                &object.raw_name,
                &mut used_node_names,
                "model_node",
                &mut self.parsed,
            );
            object.display_name = display.clone();
            node_display_names.push(display.clone());
            push_unit(
                &mut self.parsed,
                build_unit(
                    "model_node",
                    FileRole::Primary,
                    self.primary.ordinal,
                    Some(self.primary.relative_path.clone()),
                    json!({"kind": "model_node", "path": format!("/objects/{index}"), "index": index}),
                    format!("model_node {display}"),
                    json!({"name": display, "index": index, "face_count": object.face_count, "triangle_count": object.triangle_count}),
                ),
            );
            let mesh_display = unique_name(
                &object.raw_name,
                &mut used_mesh_names,
                "model_mesh",
                &mut self.parsed,
            );
            mesh_display_names.push(mesh_display.clone());
            push_unit(
                &mut self.parsed,
                build_unit(
                    "model_mesh",
                    FileRole::Primary,
                    self.primary.ordinal,
                    Some(self.primary.relative_path.clone()),
                    json!({"kind": "model_mesh", "path": format!("/objects/{index}/mesh"), "index": index}),
                    format!("model_mesh {mesh_display}"),
                    json!({"name": mesh_display, "index": index, "face_count": object.face_count, "triangle_count": object.triangle_count}),
                ),
            );
        }
        for (index, material) in self.materials.iter().enumerate() {
            let name = material.display_name.clone();
            push_unit(
                &mut self.parsed,
                build_unit(
                    "model_material",
                    FileRole::Primary,
                    self.primary.ordinal,
                    Some(self.primary.relative_path.clone()),
                    json!({"kind": "model_material", "path": format!("/materials/{index}"), "index": index}),
                    format!("model_material {name}"),
                    json!({
                        "name": name,
                        "index": index,
                        "defined": material.defined,
                        "texture": material.texture_ref,
                    }),
                ),
            );
        }
        let mut used_texture_names = HashSet::new();
        let mut texture_names = Vec::new();
        let mut texture_files = Vec::new();
        for (index, texture) in self.textures.iter().enumerate() {
            let basename = texture
                .relative_path
                .rsplit('/')
                .next()
                .unwrap_or(&texture.relative_path)
                .to_string();
            let name = unique_name(
                &basename,
                &mut used_texture_names,
                "model_texture",
                &mut self.parsed,
            );
            texture_names.push(name.clone());
            push_unit(
                &mut self.parsed,
                build_unit(
                    "model_texture",
                    texture.file_role,
                    texture.file_ordinal,
                    Some(texture.relative_path.clone()),
                    json!({"kind": "model_texture", "path": format!("/textures/{index}"), "index": index}),
                    format!(
                        "model_texture {name} {} {}",
                        texture.relative_path, texture.reference
                    ),
                    json!({
                        "name": name,
                        "index": index,
                        "reference": texture.reference,
                        "relative_path": texture.relative_path,
                        "present": texture.present,
                        "width": texture.dims.map(|d| d.0),
                        "height": texture.dims.map(|d| d.1),
                    }),
                ),
            );
            texture_files.push(json!({
                "role": crate::assets::role_as_str(texture.file_role),
                "ordinal": texture.file_ordinal,
                "relative_path": texture.relative_path,
                "present": texture.present,
                "width": texture.dims.map(|d| d.0),
                "height": texture.dims.map(|d| d.1),
            }));
        }

        let mut scene_materials: Vec<GltfMaterial> = self
            .materials
            .iter()
            .map(|material| GltfMaterial {
                base_color: material.base_color,
                texture: material.texture_index,
            })
            .collect();
        if scene_materials.is_empty() {
            scene_materials.push(super::gltf::GltfScene::default_material());
        }
        let triangle_count = self.triangles.len();
        let object_count = self.objects.len();
        let material_count = self.materials.len();
        let texture_count = self.textures.len();
        let vertex_count = self.positions.len();
        self.parsed.statistics = json!({
            "family": "3d",
            "format": "obj",
            "format_version": "wavefront-obj",
            "vertex_count": vertex_count,
            "triangle_count": triangle_count,
            "object_count": object_count,
            "node_count": object_count,
            "mesh_count": object_count,
            "material_count": material_count,
            "texture_count": texture_count,
            "bounds": {"min": min, "max": max},
            "node_names": node_display_names,
            "mesh_names": mesh_display_names,
            "material_names": material_names,
            "texture_names": texture_names,
            "action_names": [],
            "skin_names": [],
            "texture_files": texture_files,
        });
        self.parsed.limitations = vec![
            "OBJ parser triangulates polygons by fan and supports PNG map_Kd textures".to_string(),
            "MTL files and textures are optional package dependencies reported as warnings when missing".to_string(),
        ];
        let scene = ObjScene {
            triangles: self.triangles,
            materials: scene_materials,
            textures: self.texture_pixels,
            bounds_min: min,
            bounds_max: max,
            truncated: self.truncated_geometry || self.truncated_vertices,
        };
        Ok(ModelDocument {
            content: self.parsed,
            scene: ModelScene::Obj(scene),
        })
    }
}

pub(crate) fn parse(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    files: &[PackageFile],
) -> Result<ModelDocument, ApiError> {
    if primary.bytes.len() as u64 > super::MAX_MODEL_TEXT_BYTES {
        return Err(limit_error(
            "model_input_bytes",
            "OBJ file exceeds the input size budget",
            super::MAX_MODEL_TEXT_BYTES as usize,
        ));
    }
    let text = super::utf8_text(&primary.bytes, "invalid_obj", "OBJ file")?;
    let mut parser = ObjParser::new(descriptor, primary, files);
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (keyword, rest) = match line.split_once(char::is_whitespace) {
            Some((keyword, rest)) => (keyword, rest.trim()),
            None => (line, ""),
        };
        match keyword {
            "v" => {
                if parser.positions.len() >= MAX_MODEL_VERTICES {
                    parser.truncated_vertices = true;
                    continue;
                }
                let values: Vec<f64> = rest
                    .split_whitespace()
                    .filter_map(|part| part.parse::<f64>().ok())
                    .collect();
                if values.len() < 3 {
                    return Err(parse_error(
                        "invalid_model_geometry",
                        "OBJ vertex line must have at least three coordinates",
                    ));
                }
                parser.positions.push([values[0], values[1], values[2]]);
            }
            "vt" => {
                let values: Vec<f64> = rest
                    .split_whitespace()
                    .filter_map(|part| part.parse::<f64>().ok())
                    .collect();
                if values.len() >= 2 {
                    parser.uvs.push([values[0], values[1]]);
                }
            }
            "vn" => {
                let values: Vec<f64> = rest
                    .split_whitespace()
                    .filter_map(|part| part.parse::<f64>().ok())
                    .collect();
                if values.len() >= 3 {
                    parser.normals.push([values[0], values[1], values[2]]);
                }
            }
            "o" | "g" => {
                let name = if rest.is_empty() {
                    keyword.to_string()
                } else {
                    rest.to_string()
                };
                parser.start_object(name);
            }
            "mtllib" => {
                for reference in rest.split_whitespace() {
                    parser.parse_mtl(reference)?;
                }
            }
            "usemtl" => {
                if !rest.is_empty() {
                    parser.set_current_material(rest);
                }
            }
            "f" => {
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                parser.parse_face(&tokens);
            }
            _ => {}
        }
    }
    parser.finish()
}

#[allow(dead_code)]
fn _obj_placeholder(_: &Value, _: &FileRole) {}

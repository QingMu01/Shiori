//! Text, table, subtitle, HTML/SVG, PDF and ZIP content parsers.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentParseState, ContentPreviewState, ContentToolView, ErrorCode,
    FileRole,
};

use super::tools::{self, ToolFailure};
use super::{
    ContentWarning, FormatDescriptor, MAX_CONTENT_UNITS, MAX_HTML_NODES, MAX_PDF_OUTPUT_BYTES,
    MAX_PDF_PAGES, MAX_PDF_PARAGRAPHS, MAX_STRUCTURED_INPUT_BYTES, MAX_TABLE_CELLS,
    MAX_TABLE_COLUMNS, MAX_TEXT_INPUT_BYTES, MAX_XML_DEPTH, MAX_ZIP_COMPRESSION_RATIO,
    MAX_ZIP_ENTRIES, MAX_ZIP_ENTRY_BYTES, MAX_ZIP_TEXT_ENTRIES, MAX_ZIP_TEXT_ENTRY_BYTES,
    MAX_ZIP_TEXT_TOTAL_BYTES, MAX_ZIP_UNCOMPRESSED_TOTAL, PackageFile, ParsedContent, ParsedUnit,
    format_descriptor, warning,
};

fn content_error(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("reason", reason)
        .with_detail("field", "source")
}

fn limit_error(reason: &str, message: impl Into<String>, limit: impl Into<Value>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("reason", "content_limit_exceeded")
        .with_detail("limit", reason.to_string())
        .with_detail("limit_value", limit.into())
        .with_detail("field", "source")
}

fn decode_text(bytes: &[u8], reason: &str) -> Result<String, ApiError> {
    if bytes.len() as u64 > MAX_TEXT_INPUT_BYTES {
        return Err(limit_error(
            "text_input_bytes",
            "text document exceeds the text input size limit",
            MAX_TEXT_INPUT_BYTES,
        ));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(rest)
            .map(str::to_string)
            .map_err(|_| content_error(reason, "text document is not valid UTF-8"));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, true, reason);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, false, reason);
    }
    std::str::from_utf8(bytes)
        .map(str::to_string)
        .map_err(|_| content_error(reason, "text document is not valid UTF-8 or UTF-16"))
}

fn decode_utf16(bytes: &[u8], little_endian: bool, reason: &str) -> Result<String, ApiError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(content_error(reason, "UTF-16 text has an odd byte length"));
    }
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.as_chunks::<2>().0 {
        units.push(if little_endian {
            u16::from_le_bytes([chunk[0], chunk[1]])
        } else {
            u16::from_be_bytes([chunk[0], chunk[1]])
        });
    }
    String::from_utf16(&units)
        .map_err(|_| content_error(reason, "text document has invalid UTF-16"))
}

fn unit(
    primary: &PackageFile,
    kind: &str,
    locator: Value,
    text: Option<String>,
    metadata: Value,
) -> ParsedUnit {
    ParsedUnit {
        kind: kind.to_string(),
        file_role: FileRole::Primary,
        ordinal: 0,
        relative_path: Some(primary.relative_path.clone()),
        locator,
        text,
        metadata,
        track_id: None,
        start_ms: None,
        end_ms: None,
    }
}

#[derive(Clone, Copy)]
struct LineInfo<'a> {
    text: &'a str,
    line_number: usize,
    byte_start: usize,
    byte_end: usize,
    char_start: usize,
    char_end: usize,
}

struct LineInfoIter<'a> {
    rest: &'a str,
    line_number: usize,
    byte_start: usize,
    char_start: usize,
}

impl<'a> Iterator for LineInfoIter<'a> {
    type Item = LineInfo<'a>;

    fn next(&mut self) -> Option<LineInfo<'a>> {
        if self.rest.is_empty() {
            return None;
        }
        let rest = self.rest;
        let raw = match rest.find('\n') {
            Some(index) => &rest[..=index],
            None => rest,
        };
        let content = match raw.strip_suffix('\n') {
            Some(stripped) => stripped.strip_suffix('\r').unwrap_or(stripped),
            None => raw,
        };
        let byte_end = self.byte_start + raw.len();
        let chars = content.chars().count();
        let info = LineInfo {
            text: content,
            line_number: self.line_number,
            byte_start: self.byte_start,
            byte_end,
            char_start: self.char_start,
            char_end: self.char_start + chars,
        };
        self.rest = &rest[raw.len()..];
        self.byte_start = byte_end;
        self.char_start += chars + 1;
        self.line_number += 1;
        Some(info)
    }
}

fn line_infos(text: &str) -> LineInfoIter<'_> {
    LineInfoIter {
        rest: text,
        line_number: 1,
        byte_start: 0,
        char_start: 0,
    }
}

struct ParagraphAccum<'a> {
    first: Option<LineInfo<'a>>,
    last: Option<LineInfo<'a>>,
    text: String,
}

impl<'a> ParagraphAccum<'a> {
    fn new() -> Self {
        Self {
            first: None,
            last: None,
            text: String::new(),
        }
    }

    fn push(&mut self, line: LineInfo<'a>) {
        if self.first.is_none() {
            self.first = Some(line);
        }
        self.last = Some(line);
        if !self.text.is_empty() {
            self.text.push('\n');
        }
        self.text.push_str(line.text);
    }

    fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    fn take(&mut self) -> (Option<LineInfo<'a>>, Option<LineInfo<'a>>, String) {
        (
            self.first.take(),
            self.last.take(),
            std::mem::take(&mut self.text),
        )
    }
}

fn parse_plain_paragraphs(
    primary: &PackageFile,
    parsed: &mut ParsedContent,
    text: &str,
    markdown: bool,
) -> Result<(), ApiError> {
    let mut paragraph = ParagraphAccum::new();
    let mut paragraph_index = 0usize;
    let mut heading_index = 0usize;
    let mut in_code_fence = false;
    let flush_paragraph = |paragraph: &mut ParagraphAccum<'_>,
                           paragraph_index: &mut usize,
                           parsed: &mut ParsedContent|
     -> Result<(), ApiError> {
        if paragraph.is_empty() {
            return Ok(());
        }
        let (first, last, text_out) = paragraph.take();
        let trimmed = text_out.trim();
        if !trimmed.is_empty() {
            if parsed.units.len() >= MAX_CONTENT_UNITS {
                return Err(limit_error(
                    "content_units",
                    "document contains too many content units",
                    MAX_CONTENT_UNITS,
                ));
            }
            let first = first.expect("non-empty paragraph has first line");
            let last = last.expect("non-empty paragraph has last line");
            parsed.units.push(unit(
                primary,
                "paragraph",
                json!({
                    "kind": "paragraph",
                    "index": *paragraph_index,
                    "line_start": first.line_number,
                    "line_end": last.line_number,
                    "byte_start": first.byte_start,
                    "byte_end": last.byte_end,
                    "char_start": first.char_start,
                    "char_end": last.char_end,
                }),
                Some(trimmed.to_string()),
                json!({}),
            ));
            *paragraph_index += 1;
        }
        Ok(())
    };
    for line in line_infos(text) {
        let trimmed = line.text.trim();
        if markdown && trimmed.starts_with("```") {
            in_code_fence = !in_code_fence;
            paragraph.push(line);
            continue;
        }
        if markdown && !in_code_fence && trimmed.starts_with('#') {
            let hashes = trimmed.chars().take_while(|c| *c == '#').count();
            if (1..=6).contains(&hashes)
                && trimmed
                    .chars()
                    .nth(hashes)
                    .is_none_or(|c| c == ' ' || c == '\t')
            {
                flush_paragraph(&mut paragraph, &mut paragraph_index, parsed)?;
                let content = trimmed[hashes..].trim();
                if !content.is_empty() {
                    if parsed.units.len() >= MAX_CONTENT_UNITS {
                        return Err(limit_error(
                            "content_units",
                            "document contains too many content units",
                            MAX_CONTENT_UNITS,
                        ));
                    }
                    parsed.units.push(unit(
                        primary,
                        "heading",
                        json!({
                            "kind": "heading",
                            "index": heading_index,
                            "level": hashes,
                            "line_start": line.line_number,
                            "line_end": line.line_number,
                            "byte_start": line.byte_start,
                            "byte_end": line.byte_end,
                            "char_start": line.char_start,
                            "char_end": line.char_end,
                        }),
                        Some(content.to_string()),
                        json!({"level": hashes}),
                    ));
                    heading_index += 1;
                }
                continue;
            }
        }
        if trimmed.is_empty() {
            flush_paragraph(&mut paragraph, &mut paragraph_index, parsed)?;
        } else {
            paragraph.push(line);
        }
    }
    flush_paragraph(&mut paragraph, &mut paragraph_index, parsed)?;
    Ok(())
}

pub fn parse_document(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    temp_dir: &Path,
) -> Result<ParsedContent, ApiError> {
    match descriptor.format_id {
        "plain_text" | "json_document" | "markdown" => {
            let text = decode_text(&primary.bytes, &format!("invalid_{}", descriptor.format_id))?;
            let mut parsed = ParsedContent::new(
                AssetClass::Document,
                descriptor.format_id,
                descriptor.subtype,
                descriptor.parser_id,
                descriptor.parser_version,
            );
            let markdown = descriptor.format_id == "markdown";
            parse_plain_paragraphs(primary, &mut parsed, &text, markdown)?;
            parsed.statistics = json!({
                "description_file": primary.relative_path,
                "char_count": text.chars().count(),
                "unit_count": parsed.units.len(),
                "markdown": markdown,
            });
            Ok(parsed)
        }
        "html" => {
            let text = decode_text(&primary.bytes, "invalid_html")?;
            let mut parsed = ParsedContent::new(
                AssetClass::Document,
                descriptor.format_id,
                descriptor.subtype,
                descriptor.parser_id,
                descriptor.parser_version,
            );
            let blocks = extract_html_blocks(primary, &text)?;
            parsed.units = blocks;
            parsed.statistics = json!({
                "description_file": primary.relative_path,
                "unit_count": parsed.units.len(),
                "sanitized": true,
                "scripts_and_external_content_stripped": true,
            });
            Ok(parsed)
        }
        "svg" => {
            let text = decode_text(&primary.bytes, "invalid_svg")?;
            let mut parsed = ParsedContent::new(
                AssetClass::Document,
                descriptor.format_id,
                descriptor.subtype,
                descriptor.parser_id,
                descriptor.parser_version,
            );
            let blocks = extract_svg_blocks(primary, &text)?;
            parsed.units = blocks;
            parsed.statistics = json!({
                "description_file": primary.relative_path,
                "unit_count": parsed.units.len(),
                "sanitized": true,
                "scripts_and_external_content_stripped": true,
            });
            Ok(parsed)
        }
        "pdf" => parse_pdf(descriptor, primary, temp_dir),
        other => Err(content_error(
            "unsupported_format",
            format!("no document parser for format {other}"),
        )),
    }
}

// ---------------------------------------------------------------------------
// HTML and SVG static text extraction
// ---------------------------------------------------------------------------

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if ch != '&' {
            out.push(ch);
            continue;
        }
        let rest = &text[index + 1..];
        if let Some(end) = rest.find(';') {
            let entity = &rest[..end];
            let replacement = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = replacement {
                out.push(ch);
                let skip = end + 1;
                for _ in 0..skip {
                    chars.next();
                }
                continue;
            }
        }
        out.push(ch);
    }
    out
}

fn normalize_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out.trim().to_string()
}

struct Capture {
    tag: String,
    text: String,
    depth: usize,
    attrs: Map<String, Value>,
}

fn extract_html_blocks(primary: &PackageFile, text: &str) -> Result<Vec<ParsedUnit>, ApiError> {
    if text.len() as u64 > MAX_STRUCTURED_INPUT_BYTES {
        return Err(limit_error(
            "html_input_bytes",
            "HTML document exceeds the structured input size limit",
            MAX_STRUCTURED_INPUT_BYTES,
        ));
    }
    let block_tags = [
        "p",
        "li",
        "td",
        "th",
        "title",
        "blockquote",
        "pre",
        "dt",
        "dd",
        "figcaption",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
    ];
    let skip_tags = [
        "script", "style", "noscript", "template", "iframe", "object", "embed",
    ];
    let void_tags = [
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr",
    ];
    let mut units = Vec::new();
    let mut captures: Vec<Capture> = Vec::new();
    let mut root_text = String::new();
    let mut skip_stack: Vec<String> = Vec::new();
    let mut depth = 0usize;
    let mut nodes = 0usize;
    let mut element_index = 0usize;
    let bytes = text.as_bytes();
    let mut position = 0usize;
    while position < bytes.len() {
        if bytes[position] != b'<' {
            let next = text[position..]
                .find('<')
                .map(|offset| position + offset)
                .unwrap_or(text.len());
            let chunk = decode_entities(&text[position..next]);
            if skip_stack.is_empty() {
                if let Some(capture) = captures.last_mut() {
                    capture.text.push_str(&chunk);
                } else {
                    root_text.push_str(&chunk);
                }
            }
            position = next;
            continue;
        }
        if text[position..].starts_with("<!--") {
            position = text[position + 4..]
                .find("-->")
                .map(|offset| position + 4 + offset + 3)
                .unwrap_or(text.len());
            continue;
        }
        if text[position..].starts_with("<![CDATA[") {
            let end = text[position + 9..]
                .find("]]>")
                .map(|offset| position + 9 + offset)
                .unwrap_or(text.len());
            let chunk = &text[position + 9..end];
            if skip_stack.is_empty() {
                if let Some(capture) = captures.last_mut() {
                    capture.text.push_str(chunk);
                } else {
                    root_text.push_str(chunk);
                }
            }
            position = if end < text.len() {
                end + 3
            } else {
                text.len()
            };
            continue;
        }
        let Some(close) = find_tag_end(text, position) else {
            let chunk = text[position..].to_string();
            if skip_stack.is_empty() {
                if let Some(capture) = captures.last_mut() {
                    capture.text.push_str(&chunk);
                } else {
                    root_text.push_str(&chunk);
                }
            }
            break;
        };
        let inner = &text[position + 1..close];
        position = close + 1;
        if inner.starts_with('!') || inner.starts_with('?') {
            continue;
        }
        nodes += 1;
        if nodes > MAX_HTML_NODES {
            return Err(limit_error(
                "html_nodes",
                "HTML document exceeds the node limit",
                MAX_HTML_NODES,
            ));
        }
        let (is_closing, inner) = match inner.strip_prefix('/') {
            Some(rest) => (true, rest),
            None => (false, inner),
        };
        let self_closing = inner.trim_end().ends_with('/');
        let inner = inner.trim_end().trim_end_matches('/');
        let tag_end = inner
            .find(|c: char| c.is_whitespace())
            .unwrap_or(inner.len());
        let tag = inner[..tag_end].to_ascii_lowercase();
        if tag.is_empty() {
            continue;
        }
        if is_closing {
            if let Some(skip_tag) = skip_stack.last() {
                if *skip_tag == tag {
                    skip_stack.pop();
                }
                continue;
            }
            if let Some(capture) = captures.last_mut()
                && capture.tag == tag
            {
                let capture = captures.pop().expect("capture exists");
                let normalized = normalize_ws(&capture.text);
                if !normalized.is_empty() {
                    units.push(html_unit(
                        primary,
                        &capture.tag,
                        element_index,
                        capture.depth,
                        &capture.attrs,
                        normalized,
                    ));
                    element_index += 1;
                }
                if let Some(parent) = captures.last_mut() {
                    parent.text.push_str(&capture.text);
                }
                depth = depth.saturating_sub(1);
            } else {
                depth = depth.saturating_sub(1);
            }
            continue;
        }
        if skip_tags.contains(&tag.as_str()) && !self_closing {
            skip_stack.push(tag);
            continue;
        }
        if !self_closing && !void_tags.contains(&tag.as_str()) {
            depth += 1;
            if depth > MAX_XML_DEPTH {
                return Err(limit_error(
                    "html_depth",
                    "HTML document exceeds the element depth limit",
                    MAX_XML_DEPTH,
                ));
            }
        }
        if block_tags.contains(&tag.as_str()) {
            let attrs = parse_attributes(inner[tag_end..].trim());
            captures.push(Capture {
                tag: tag.clone(),
                text: String::new(),
                depth,
                attrs,
            });
        }
    }
    for capture in captures.into_iter().rev() {
        let normalized = normalize_ws(&capture.text);
        if !normalized.is_empty() {
            units.push(html_unit(
                primary,
                &capture.tag,
                element_index,
                capture.depth,
                &capture.attrs,
                normalized,
            ));
            element_index += 1;
        }
    }
    let root = normalize_ws(&root_text);
    if !root.is_empty() {
        units.push(unit(
            primary,
            "paragraph",
            json!({"kind": "element", "tag": "text", "index": element_index}),
            Some(root),
            json!({"tag": "text"}),
        ));
    }
    if units.len() > MAX_CONTENT_UNITS {
        return Err(limit_error(
            "content_units",
            "HTML document contains too many content units",
            MAX_CONTENT_UNITS,
        ));
    }
    Ok(units)
}

fn html_unit(
    primary: &PackageFile,
    tag: &str,
    index: usize,
    depth: usize,
    attrs: &Map<String, Value>,
    text: String,
) -> ParsedUnit {
    let heading_level = match tag {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    };
    let kind = if heading_level.is_some() {
        "heading"
    } else if tag == "td" || tag == "th" {
        "cell"
    } else {
        "paragraph"
    };
    let mut locator = json!({
        "kind": "element",
        "tag": tag,
        "index": index,
        "depth": depth,
    });
    if let Some(level) = heading_level {
        locator["heading_level"] = json!(level);
    }
    if let Some(id) = attrs.get("id") {
        locator["id"] = id.clone();
    }
    let mut metadata = json!({"tag": tag});
    if let Some(level) = heading_level {
        metadata["heading_level"] = json!(level);
    }
    // Event attributes and external references are intentionally never
    // copied into locator/metadata/preview.
    unit(primary, kind, locator, Some(text), metadata)
}

fn parse_attributes(raw: &str) -> Map<String, Value> {
    let mut map = Map::new();
    let chars: Vec<char> = raw.chars().collect();
    let mut index = 0usize;
    while index < chars.len() {
        while index < chars.len() && (chars[index].is_whitespace() || chars[index] == '/') {
            index += 1;
        }
        if index >= chars.len() {
            break;
        }
        let mut name = String::new();
        while index < chars.len() && !chars[index].is_whitespace() && chars[index] != '=' {
            name.push(chars[index]);
            index += 1;
        }
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
        if index < chars.len() && chars[index] == '=' {
            index += 1;
            while index < chars.len() && chars[index].is_whitespace() {
                index += 1;
            }
            let mut value = String::new();
            if index < chars.len() && (chars[index] == '"' || chars[index] == '\'') {
                let quote = chars[index];
                index += 1;
                while index < chars.len() && chars[index] != quote {
                    value.push(chars[index]);
                    index += 1;
                }
                if index < chars.len() {
                    index += 1;
                }
            } else {
                while index < chars.len() && !chars[index].is_whitespace() {
                    value.push(chars[index]);
                    index += 1;
                }
            }
            let lower = name.to_ascii_lowercase();
            if !lower.starts_with("on") && !lower.contains("href") && !lower.contains("src") {
                map.insert(lower, Value::String(decode_entities(&value)));
            }
        }
    }
    map
}

fn find_tag_end(text: &str, start: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    let chars = text[start + 1..].char_indices();
    for (offset, ch) in chars {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '>' {
            return Some(start + 1 + offset);
        }
    }
    None
}

fn extract_svg_blocks(primary: &PackageFile, text: &str) -> Result<Vec<ParsedUnit>, ApiError> {
    if text.len() as u64 > MAX_STRUCTURED_INPUT_BYTES {
        return Err(limit_error(
            "svg_input_bytes",
            "SVG document exceeds the structured input size limit",
            MAX_STRUCTURED_INPUT_BYTES,
        ));
    }
    let trimmed_start = text.trim_start_matches(|c: char| c.is_whitespace());
    if !(trimmed_start.starts_with("<svg")
        || trimmed_start.starts_with("<?xml")
        || trimmed_start.contains("<svg"))
    {
        return Err(content_error(
            "invalid_svg",
            "SVG document does not contain an <svg> root element",
        ));
    }
    let skip_tags = [
        "script",
        "style",
        "foreignobject",
        "iframe",
        "object",
        "embed",
    ];
    let capture_tags = ["text", "tspan", "title", "desc"];
    let mut units = Vec::new();
    let mut capture: Option<Capture> = None;
    let mut skip_stack: Vec<String> = Vec::new();
    let mut depth = 0usize;
    let mut nodes = 0usize;
    let mut element_index = 0usize;
    let bytes = text.as_bytes();
    let mut position = 0usize;
    while position < bytes.len() {
        if bytes[position] != b'<' {
            let next = text[position..]
                .find('<')
                .map(|offset| position + offset)
                .unwrap_or(text.len());
            let chunk = decode_entities(&text[position..next]);
            if skip_stack.is_empty()
                && let Some(active) = capture.as_mut()
            {
                active.text.push_str(&chunk);
            }
            position = next;
            continue;
        }
        if text[position..].starts_with("<!--") {
            position = text[position + 4..]
                .find("-->")
                .map(|offset| position + 4 + offset + 3)
                .unwrap_or(text.len());
            continue;
        }
        if text[position..].starts_with("<![CDATA[") {
            let end = text[position + 9..]
                .find("]]>")
                .map(|offset| position + 9 + offset)
                .unwrap_or(text.len());
            if skip_stack.is_empty()
                && let Some(active) = capture.as_mut()
            {
                active.text.push_str(&text[position + 9..end]);
            }
            position = if end < text.len() {
                end + 3
            } else {
                text.len()
            };
            continue;
        }
        let Some(close) = find_tag_end(text, position) else {
            break;
        };
        let inner = &text[position + 1..close];
        position = close + 1;
        if inner.starts_with('!') || inner.starts_with('?') {
            continue;
        }
        nodes += 1;
        if nodes > MAX_HTML_NODES {
            return Err(limit_error(
                "svg_nodes",
                "SVG document exceeds the node limit",
                MAX_HTML_NODES,
            ));
        }
        let (is_closing, inner) = match inner.strip_prefix('/') {
            Some(rest) => (true, rest),
            None => (false, inner),
        };
        let self_closing = inner.trim_end().ends_with('/');
        let inner = inner.trim_end().trim_end_matches('/');
        let tag_end = inner
            .find(|c: char| c.is_whitespace())
            .unwrap_or(inner.len());
        let tag = inner[..tag_end].to_ascii_lowercase();
        if tag.is_empty() {
            continue;
        }
        if is_closing {
            if let Some(skip_tag) = skip_stack.last() {
                if *skip_tag == tag {
                    skip_stack.pop();
                }
                continue;
            }
            if let Some(active) = capture.as_ref()
                && active.tag == tag
            {
                let capture = capture.take().expect("capture exists");
                let normalized = normalize_ws(&capture.text);
                if !normalized.is_empty() {
                    let mut locator = json!({
                        "kind": "text_element",
                        "tag": capture.tag,
                        "index": element_index,
                    });
                    if let Some(Value::Number(x)) = capture.attrs.get("x") {
                        locator["x"] = json!(x);
                    }
                    if let Some(Value::Number(y)) = capture.attrs.get("y") {
                        locator["y"] = json!(y);
                    }
                    let kind = match capture.tag.as_str() {
                        "title" => "title",
                        "desc" => "description",
                        _ => "text",
                    };
                    units.push(unit(
                        primary,
                        kind,
                        locator,
                        Some(normalized),
                        json!({"tag": capture.tag}),
                    ));
                    element_index += 1;
                }
            }
            depth = depth.saturating_sub(1);
            continue;
        }
        if skip_tags.contains(&tag.as_str()) && !self_closing {
            skip_stack.push(tag);
            continue;
        }
        if !self_closing {
            depth += 1;
            if depth > MAX_XML_DEPTH {
                return Err(limit_error(
                    "svg_depth",
                    "SVG document exceeds the element depth limit",
                    MAX_XML_DEPTH,
                ));
            }
        }
        if capture_tags.contains(&tag.as_str()) && capture.is_none() && skip_stack.is_empty() {
            let attrs = parse_svg_text_attributes(inner[tag_end..].trim());
            capture = Some(Capture {
                tag,
                text: String::new(),
                depth,
                attrs,
            });
        }
    }
    if let Some(capture) = capture.take() {
        let normalized = normalize_ws(&capture.text);
        if !normalized.is_empty() {
            let kind = match capture.tag.as_str() {
                "title" => "title",
                "desc" => "description",
                _ => "text",
            };
            units.push(unit(
                primary,
                kind,
                json!({"kind": "text_element", "tag": capture.tag, "index": element_index}),
                Some(normalized),
                json!({"tag": capture.tag}),
            ));
        }
    }
    if units.len() > MAX_CONTENT_UNITS {
        return Err(limit_error(
            "content_units",
            "SVG document contains too many content units",
            MAX_CONTENT_UNITS,
        ));
    }
    Ok(units)
}

fn parse_svg_text_attributes(raw: &str) -> Map<String, Value> {
    let mut map = Map::new();
    let attrs = parse_attributes(raw);
    for key in ["x", "y"] {
        if let Some(Value::String(value)) = attrs.get(key)
            && let Ok(number) = value.trim().parse::<f64>()
            && number.is_finite()
        {
            map.insert(key.to_string(), json!(number));
        }
    }
    map
}

// ---------------------------------------------------------------------------
// CSV / TSV
// ---------------------------------------------------------------------------

fn column_letters(mut index: u32) -> String {
    let mut letters = String::new();
    index += 1;
    while index > 0 {
        let remainder = (index - 1) % 26;
        letters.insert(0, (b'A' + remainder as u8) as char);
        index = (index - 1) / 26;
    }
    letters
}

fn push_table_cell(
    row: &mut Vec<String>,
    field: &mut String,
    cell_count: &mut usize,
) -> Result<(), ApiError> {
    row.push(std::mem::take(field));
    *cell_count += 1;
    if *cell_count > MAX_TABLE_CELLS {
        return Err(limit_error(
            "table_cells",
            "table exceeds the cell limit",
            MAX_TABLE_CELLS,
        ));
    }
    if row.len() > MAX_TABLE_COLUMNS {
        return Err(limit_error(
            "table_columns",
            "table exceeds the column limit",
            MAX_TABLE_COLUMNS,
        ));
    }
    Ok(())
}

pub fn parse_delimited(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
) -> Result<ParsedContent, ApiError> {
    let reason = format!("invalid_{}", descriptor.format_id);
    let text = decode_text(&primary.bytes, &reason)?;
    let delimiter = if descriptor.format_id == "tsv" {
        '\t'
    } else {
        ','
    };
    let mut parsed = ParsedContent::new(
        AssetClass::Document,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut cell_count = 0usize;
    let mut in_quotes = false;
    let mut at_field_start = true;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }
        if ch == '"' && at_field_start {
            in_quotes = true;
            at_field_start = false;
            continue;
        }
        if ch == delimiter {
            push_table_cell(&mut row, &mut field, &mut cell_count)?;
            at_field_start = true;
            continue;
        }
        if ch == '\n' || ch == '\r' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if !field.is_empty() || !row.is_empty() || !at_field_start {
                push_table_cell(&mut row, &mut field, &mut cell_count)?;
                rows.push(std::mem::take(&mut row));
            }
            at_field_start = true;
            continue;
        }
        field.push(ch);
        at_field_start = false;
    }
    if in_quotes {
        return Err(content_error(&reason, "CSV quoted field is not terminated"));
    }
    if !field.is_empty() || !row.is_empty() || !at_field_start {
        push_table_cell(&mut row, &mut field, &mut cell_count)?;
        rows.push(row);
    }
    let mut max_columns = 0u32;
    for (row_index, row) in rows.iter().enumerate() {
        max_columns = max_columns.max(row.len() as u32);
        for (column_index, cell) in row.iter().enumerate() {
            if cell.trim().is_empty() {
                continue;
            }
            let column_number = column_index + 1;
            let row_number = row_index + 1;
            let cell_ref = format!("{}{}", column_letters(column_index as u32), row_number);
            if parsed.units.len() >= MAX_CONTENT_UNITS {
                return Err(limit_error(
                    "content_units",
                    "table contains too many content units",
                    MAX_CONTENT_UNITS,
                ));
            }
            parsed.units.push(unit(
                primary,
                "table_cell",
                json!({
                    "kind": "cell",
                    "sheet": "default",
                    "row": row_index,
                    "column": column_index,
                    "row_number": row_number,
                    "column_number": column_number,
                    "cell": cell_ref,
                }),
                Some(cell.clone()),
                json!({
                    "sheet": "default",
                    "row": row_index,
                    "column": column_index,
                }),
            ));
        }
    }
    parsed.statistics = json!({
        "description_file": primary.relative_path,
        "sheets": [{"name": "default", "rows": rows.len(), "columns": max_columns, "cells": cell_count}],
        "row_count": rows.len(),
        "column_count": max_columns,
        "cell_count": cell_count,
        "delimiter": if delimiter == ',' { "comma" } else { "tab" },
    });
    Ok(parsed)
}

// ---------------------------------------------------------------------------
// SRT / WebVTT / ASS subtitles
// ---------------------------------------------------------------------------

fn parse_srt_time(raw: &str) -> Option<u32> {
    let token = raw.split_whitespace().next()?;
    let normalized = token.replace(',', ".");
    let parts: Vec<&str> = normalized.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let last = parts[2].replace('.', "");
    let (sec, ms) = if let Some((sec, frac)) = parts[2].split_once('.') {
        (
            sec,
            format!("{frac:0<3}").chars().take(3).collect::<String>(),
        )
    } else {
        (last.as_str(), "000".to_string())
    };
    let hours = parts[0].parse::<u64>().ok()?;
    let minutes = parts[1].parse::<u64>().ok()?;
    let seconds = sec.parse::<u64>().ok()?;
    let millis = ms.parse::<u64>().ok()?;
    if minutes >= 60 || seconds >= 60 || millis > 999 {
        return None;
    }
    u32::try_from((hours * 3600 + minutes * 60 + seconds) * 1000 + millis).ok()
}

fn parse_vtt_time(raw: &str) -> Option<u32> {
    let token = raw.split_whitespace().next()?;
    let parts: Vec<&str> = token.split(':').collect();
    match parts.len() {
        2 => {
            let minutes = parts[0].parse::<u64>().ok()?;
            let (sec, frac) = parts[1].split_once('.')?;
            let seconds = sec.parse::<u64>().ok()?;
            let millis = format!("{frac:0<3}")
                .chars()
                .take(3)
                .collect::<String>()
                .parse::<u64>()
                .ok()?;
            if minutes >= 60 || seconds >= 60 || millis > 999 {
                return None;
            }
            u32::try_from((minutes * 60 + seconds) * 1000 + millis).ok()
        }
        3 => {
            let hours = parts[0].parse::<u64>().ok()?;
            let minutes = parts[1].parse::<u64>().ok()?;
            let (sec, frac) = parts[2].split_once('.')?;
            let seconds = sec.parse::<u64>().ok()?;
            let millis = format!("{frac:0<3}")
                .chars()
                .take(3)
                .collect::<String>()
                .parse::<u64>()
                .ok()?;
            if minutes >= 60 || seconds >= 60 || millis > 999 {
                return None;
            }
            u32::try_from((hours * 3600 + minutes * 60 + seconds) * 1000 + millis).ok()
        }
        _ => None,
    }
}

fn parse_ass_time(raw: &str) -> Option<u32> {
    let parts: Vec<&str> = raw.trim().split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let hours = parts[0].parse::<u64>().ok()?;
    let minutes = parts[1].parse::<u64>().ok()?;
    let (sec, centis) = match parts[2].split_once('.') {
        Some((sec, frac)) => (
            sec,
            format!("{frac:0<2}").chars().take(2).collect::<String>(),
        ),
        None => (parts[2], "00".to_string()),
    };
    let seconds = sec.parse::<u64>().ok()?;
    let cs = centis.parse::<u64>().ok()?;
    u32::try_from((hours * 3600 + minutes * 60 + seconds) * 1000 + cs * 10).ok()
}

struct NormalizedLines<'a> {
    rest: &'a str,
}

impl<'a> NormalizedLines<'a> {
    fn new(text: &'a str) -> Self {
        Self { rest: text }
    }
}

impl<'a> Iterator for NormalizedLines<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        if self.rest.is_empty() {
            return None;
        }
        let rest = self.rest;
        let bytes = rest.as_bytes();
        let mut index = 0usize;
        while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
            index += 1;
        }
        let line = &rest[..index];
        if index < bytes.len() {
            let skip = if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
            self.rest = &rest[index + skip..];
        } else {
            self.rest = "";
        }
        Some(line)
    }
}

struct BlockIter<'a> {
    lines: NormalizedLines<'a>,
    done: bool,
}

impl<'a> BlockIter<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            lines: NormalizedLines::new(text),
            done: false,
        }
    }
}

impl<'a> Iterator for BlockIter<'a> {
    type Item = Vec<String>;

    fn next(&mut self) -> Option<Vec<String>> {
        if self.done {
            return None;
        }
        let mut block = Vec::new();
        for line in self.lines.by_ref() {
            if line.trim().is_empty() {
                if !block.is_empty() {
                    return Some(block);
                }
            } else {
                block.push(line.to_string());
            }
        }
        self.done = true;
        if block.is_empty() { None } else { Some(block) }
    }
}

pub fn parse_subtitles(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
) -> Result<ParsedContent, ApiError> {
    let reason = format!("invalid_{}", descriptor.format_id);
    let text = decode_text(&primary.bytes, &reason)?;
    let mut parsed = ParsedContent::new(
        AssetClass::Document,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    match descriptor.format_id {
        "srt" => {
            let mut cue_counter = 0u32;
            for (block_index, block) in BlockIter::new(&text).enumerate() {
                if block.is_empty() {
                    continue;
                }
                let mut timing_line = Some(block[0].as_str());
                let mut index_value = None;
                if !block[0].contains("-->")
                    && let Ok(number) = block[0].trim().parse::<u32>()
                {
                    index_value = Some(number);
                    timing_line = block.get(1).map(String::as_str);
                }
                let Some(timing) = timing_line.filter(|line| line.contains("-->")) else {
                    return Err(content_error(&reason, "SRT block is missing a timing line"));
                };
                let (start_raw, end_raw) = timing
                    .split_once("-->")
                    .ok_or_else(|| content_error(&reason, "SRT timing line is malformed"))?;
                let start_ms = parse_srt_time(start_raw)
                    .ok_or_else(|| content_error(&reason, "SRT start timestamp is invalid"))?;
                let end_ms = parse_srt_time(end_raw)
                    .ok_or_else(|| content_error(&reason, "SRT end timestamp is invalid"))?;
                let text_start = if block[0].contains("-->") {
                    1
                } else if block.len() > 1 && !block[0].contains("-->") {
                    2
                } else {
                    1
                };
                let body = block
                    .get(text_start..)
                    .unwrap_or(&[])
                    .join("\n")
                    .trim()
                    .to_string();
                cue_counter += 1;
                let cue_index = index_value.unwrap_or(cue_counter);
                if parsed.units.len() >= MAX_CONTENT_UNITS {
                    return Err(limit_error(
                        "content_units",
                        "subtitle document contains too many cues",
                        MAX_CONTENT_UNITS,
                    ));
                }
                parsed.units.push(unit(
                    primary,
                    "subtitle_cue",
                    json!({
                        "kind": "cue",
                        "index": cue_index,
                        "block_index": block_index,
                        "start_ms": start_ms,
                        "end_ms": end_ms,
                        "timecode_start": start_raw.trim(),
                        "timecode_end": end_raw.trim(),
                    }),
                    Some(body),
                    json!({"format": "srt"}),
                ));
            }
            if parsed.units.is_empty() {
                return Err(content_error(
                    &reason,
                    "SRT document contains no subtitle cues",
                ));
            }
        }
        "webvtt" => {
            let trimmed = text.trim_start();
            if !trimmed.starts_with("WEBVTT") {
                return Err(content_error(
                    &reason,
                    "WebVTT document must start with WEBVTT",
                ));
            }
            let mut cue_counter = 0u32;
            for (block_index, block) in BlockIter::new(&text).enumerate() {
                let first = block[0].trim();
                if block_index == 0 && first.starts_with("WEBVTT") {
                    continue;
                }
                if first.starts_with("NOTE")
                    || first.starts_with("STYLE")
                    || first.starts_with("REGION")
                {
                    continue;
                }
                let (identifier, timing_index) = if block[0].contains("-->") {
                    (None, 0usize)
                } else {
                    (Some(block[0].trim().to_string()), 1usize)
                };
                let Some(timing) = block.get(timing_index).map(String::as_str) else {
                    continue;
                };
                let (start_raw, end_raw) = timing
                    .split_once("-->")
                    .ok_or_else(|| content_error(&reason, "WebVTT cue timing line is malformed"))?;
                let start_ms = parse_vtt_time(start_raw)
                    .ok_or_else(|| content_error(&reason, "WebVTT start timestamp is invalid"))?;
                let end_ms = parse_vtt_time(end_raw)
                    .ok_or_else(|| content_error(&reason, "WebVTT end timestamp is invalid"))?;
                let body = block
                    .get(timing_index + 1..)
                    .unwrap_or(&[])
                    .join("\n")
                    .trim()
                    .to_string();
                cue_counter += 1;
                let mut locator = json!({
                    "kind": "cue",
                    "index": cue_counter,
                    "block_index": block_index,
                    "start_ms": start_ms,
                    "end_ms": end_ms,
                    "timecode_start": start_raw.trim(),
                    "timecode_end": end_raw.trim(),
                });
                if let Some(identifier) = identifier {
                    locator["identifier"] = json!(identifier);
                }
                if parsed.units.len() >= MAX_CONTENT_UNITS {
                    return Err(limit_error(
                        "content_units",
                        "subtitle document contains too many cues",
                        MAX_CONTENT_UNITS,
                    ));
                }
                parsed.units.push(unit(
                    primary,
                    "subtitle_cue",
                    locator,
                    Some(body),
                    json!({"format": "webvtt"}),
                ));
            }
        }
        "ass" => {
            let mut in_events = false;
            let mut fields: Vec<String> = Vec::new();
            let mut event_index = 0u32;
            let mut saw_events = false;
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with(';') {
                    continue;
                }
                if trimmed.starts_with('[') && trimmed.ends_with(']') {
                    in_events = trimmed.eq_ignore_ascii_case("[Events]");
                    if in_events {
                        saw_events = true;
                    }
                    continue;
                }
                if !in_events {
                    continue;
                }
                if let Some(rest) = trimmed.strip_prefix("Format:") {
                    fields = rest
                        .split(',')
                        .map(|field| field.trim().to_ascii_lowercase())
                        .collect();
                    continue;
                }
                if let Some(rest) = trimmed.strip_prefix("Dialogue:") {
                    if fields.is_empty() {
                        return Err(content_error(&reason, "ASS Dialogue appears before Format"));
                    }
                    let values: Vec<&str> = rest.splitn(fields.len(), ',').collect();
                    let get = |name: &str| -> Option<&str> {
                        let index = fields.iter().position(|field| field == name)?;
                        values.get(index).copied()
                    };
                    let start_raw = get("start")
                        .ok_or_else(|| content_error(&reason, "ASS Start field is missing"))?;
                    let end_raw = get("end")
                        .ok_or_else(|| content_error(&reason, "ASS End field is missing"))?;
                    let start_ms = parse_ass_time(start_raw)
                        .ok_or_else(|| content_error(&reason, "ASS start timestamp is invalid"))?;
                    let end_ms = parse_ass_time(end_raw)
                        .ok_or_else(|| content_error(&reason, "ASS end timestamp is invalid"))?;
                    let raw_text = get("text").unwrap_or("").trim();
                    let text_out = strip_ass_tags(raw_text);
                    event_index += 1;
                    let style = get("style").unwrap_or("Default").trim().to_string();
                    let actor = get("actor")
                        .or_else(|| get("name"))
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let layer = get("layer").unwrap_or("0").trim().to_string();
                    if parsed.units.len() >= MAX_CONTENT_UNITS {
                        return Err(limit_error(
                            "content_units",
                            "subtitle document contains too many cues",
                            MAX_CONTENT_UNITS,
                        ));
                    }
                    parsed.units.push(unit(
                        primary,
                        "subtitle_cue",
                        json!({
                            "kind": "cue",
                            "index": event_index,
                            "start_ms": start_ms,
                            "end_ms": end_ms,
                            "timecode_start": start_raw.trim(),
                            "timecode_end": end_raw.trim(),
                            "style": style,
                            "actor": actor,
                            "layer": layer,
                        }),
                        Some(text_out),
                        json!({"format": "ass", "style": style}),
                    ));
                }
            }
            if !saw_events {
                return Err(content_error(
                    &reason,
                    "ASS document has no [Events] section",
                ));
            }
        }
        _ => unreachable!("subtitle descriptor"),
    }
    parsed.statistics = json!({
        "description_file": primary.relative_path,
        "cue_count": parsed.units.len(),
        "format": descriptor.format_id,
    });
    Ok(parsed)
}

fn strip_ass_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '{' {
            for inner in chars.by_ref() {
                if inner == '}' {
                    break;
                }
            }
            continue;
        }
        if ch == '\\' {
            match chars.next() {
                Some('N') | Some('n') => out.push('\n'),
                Some('h') => out.push(' '),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
            continue;
        }
        out.push(ch);
    }
    out
}

// ---------------------------------------------------------------------------
// PDF (pdftotext)
// ---------------------------------------------------------------------------

fn tool_failure_error(tool: &str, failure: ToolFailure) -> ApiError {
    let reason = if failure.timed_out {
        "tool_timeout"
    } else if failure.output_too_large {
        "tool_output_limit_exceeded"
    } else {
        "tool_failed"
    };
    let mut error = ApiError::new(
        ErrorCode::InvalidRequest,
        format!("{tool} failed: {}", failure.message),
    )
    .with_detail("reason", reason)
    .with_detail("tool", tool.to_string());
    if failure.status.is_some() || !failure.stderr.trim().is_empty() {
        error = error.with_detail(
            "tool_stderr",
            failure.stderr.chars().take(512).collect::<String>(),
        );
    }
    error
}

fn temp_path(temp_dir: &Path, suffix: &str) -> PathBuf {
    let _ = std::fs::create_dir_all(temp_dir);
    temp_dir.join(format!("shiori-content-{}{}", uuid::Uuid::new_v4(), suffix))
}

fn cleanup_file(path: &Path) {
    let _ = std::fs::remove_file(path);
}

struct TempPathGuard {
    path: Option<PathBuf>,
}

impl TempPathGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().expect("temp path guard is active")
    }
}

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            cleanup_file(&path);
        }
    }
}

fn parse_pdf(
    descriptor: &FormatDescriptor,
    primary: &PackageFile,
    temp_dir: &Path,
) -> Result<ParsedContent, ApiError> {
    let mut parsed = ParsedContent::new(
        AssetClass::Document,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let header_window = &primary.bytes[..primary.bytes.len().min(1024)];
    let header_text = String::from_utf8_lossy(header_window);
    let Some(position) = header_text.find("%PDF-") else {
        return Err(content_error(
            "invalid_pdf",
            "file does not start with a %PDF header",
        ));
    };
    let version_text = &header_text[position + 5..];
    let version: String = version_text
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if version.is_empty() {
        return Err(content_error(
            "invalid_pdf",
            "PDF header version is missing",
        ));
    }
    if !matches!(version.as_str(), "1.4" | "1.5" | "1.6" | "1.7" | "2.0") {
        return Err(ApiError::new(
            ErrorCode::UnsupportedType,
            format!("PDF version {version} is not supported"),
        )
        .with_detail("reason", "unsupported_format_version")
        .with_detail("format_version", version)
        .with_detail(
            "supported_versions",
            json!(["1.4", "1.5", "1.6", "1.7", "2.0"]),
        ));
    }
    parsed.format_version = Some(version.clone());
    if primary
        .bytes
        .windows(b"/Encrypt".len())
        .any(|window| window == b"/Encrypt")
    {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "encrypted PDF files are rejected",
        )
        .with_detail("reason", "encrypted_pdf")
        .with_detail("field", "source"));
    }
    let probe = tools::probe_pdftotext();
    parsed.tools.push(probe.view(true));
    if !probe.available() {
        parsed.parse_state = ContentParseState::ToolMissing;
        parsed.preview_state = ContentPreviewState::ToolMissing;
        parsed.warnings.push(warning(
            "tool_missing",
            "pdftotext is required to extract PDF text; source bytes remain readable",
        ));
        parsed.statistics = json!({
            "description_file": primary.relative_path,
            "pdf_version": version,
            "page_count": 0,
            "tool_missing": true,
        });
        return Ok(parsed);
    }
    let input_path = temp_path(temp_dir, ".pdf");
    let output_path = temp_path(temp_dir, ".txt");
    if let Err(error) = std::fs::write(&input_path, &primary.bytes) {
        cleanup_file(&input_path);
        return Err(ApiError::new(
            ErrorCode::Internal,
            format!("failed to stage PDF for extraction: {error}"),
        ));
    }
    let args = vec![
        std::ffi::OsString::from("-enc"),
        std::ffi::OsString::from("UTF-8"),
        std::ffi::OsString::from("-q"),
        input_path.as_os_str().to_os_string(),
        output_path.as_os_str().to_os_string(),
    ];
    let output = tools::run_tool_monitored(
        probe.path.as_ref().expect("probe available"),
        &args,
        temp_dir,
        tools::DEFAULT_TOOL_TIMEOUT_MS,
        MAX_PDF_OUTPUT_BYTES,
        &[(&output_path, MAX_PDF_OUTPUT_BYTES)],
    );
    cleanup_file(&input_path);
    let output = match output {
        Ok(output) => output,
        Err(failure) => {
            cleanup_file(&output_path);
            return Err(tool_failure_error("pdftotext", failure));
        }
    };
    if output.status != 0 {
        cleanup_file(&output_path);
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "pdftotext failed to extract PDF text",
        )
        .with_detail("reason", "invalid_pdf")
        .with_detail("field", "source")
        .with_detail(
            "tool_stderr",
            output.stderr.chars().take(512).collect::<String>(),
        ));
    }
    let extracted_metadata = match std::fs::metadata(&output_path) {
        Ok(metadata) => metadata,
        Err(error) => {
            cleanup_file(&output_path);
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("pdftotext produced no output: {error}"),
            )
            .with_detail("reason", "invalid_pdf"));
        }
    };
    if extracted_metadata.len() > MAX_PDF_OUTPUT_BYTES {
        cleanup_file(&output_path);
        return Err(tool_failure_error(
            "pdftotext",
            ToolFailure {
                timed_out: false,
                output_too_large: true,
                status: None,
                stderr: String::new(),
                message: "tool output exceeds the configured limit".to_string(),
            },
        ));
    }
    let extracted_bytes = match std::fs::read(&output_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            cleanup_file(&output_path);
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("pdftotext produced no output: {error}"),
            )
            .with_detail("reason", "invalid_pdf"));
        }
    };
    cleanup_file(&output_path);
    if extracted_bytes.len() as u64 > MAX_PDF_OUTPUT_BYTES {
        return Err(limit_error(
            "pdf_extracted_text_bytes",
            "PDF extracted text exceeds the output limit",
            MAX_PDF_OUTPUT_BYTES,
        ));
    }
    let extracted = String::from_utf8_lossy(&extracted_bytes).to_string();
    let mut page_texts: Vec<&str> = extracted.split('\x0c').collect();
    while page_texts.last().is_some_and(|page| page.trim().is_empty()) {
        page_texts.pop();
    }
    if page_texts.len() > MAX_PDF_PAGES {
        return Err(limit_error(
            "pdf_pages",
            "PDF page count exceeds the extraction limit",
            MAX_PDF_PAGES,
        ));
    }
    let page_count = page_texts.len();
    let mut paragraph_count = 0usize;
    let mut text_chars = 0usize;
    for (page_index, page) in page_texts.iter().enumerate() {
        let normalized = page.replace("\r\n", "\n").replace('\r', "\n");
        let mut paragraphs = Vec::new();
        let mut current = Vec::new();
        for line in normalized.lines() {
            if line.trim().is_empty() {
                if !current.is_empty() {
                    paragraphs.push(current.join("\n"));
                    current.clear();
                }
            } else {
                current.push(line);
            }
        }
        if !current.is_empty() {
            paragraphs.push(current.join("\n"));
        }
        for (paragraph_index, paragraph) in paragraphs.into_iter().enumerate() {
            let trimmed = paragraph.trim();
            if trimmed.is_empty() {
                continue;
            }
            if paragraph_count >= MAX_PDF_PARAGRAPHS {
                return Err(limit_error(
                    "pdf_paragraphs",
                    "PDF paragraph count exceeds the extraction limit",
                    MAX_PDF_PARAGRAPHS,
                ));
            }
            text_chars += trimmed.chars().count();
            parsed.units.push(unit(
                primary,
                "paragraph",
                json!({
                    "kind": "page",
                    "page": page_index + 1,
                    "paragraph": paragraph_index,
                    "extractor": "pdftotext",
                    "extractor_version": probe.version,
                }),
                Some(trimmed.to_string()),
                json!({"page": page_index + 1, "paragraph": paragraph_index}),
            ));
            paragraph_count += 1;
        }
    }
    parsed.statistics = json!({
        "description_file": primary.relative_path,
        "pdf_version": version,
        "page_count": page_count,
        "paragraph_count": paragraph_count,
        "text_chars": text_chars,
        "extractor": "pdftotext",
        "extractor_version": probe.version,
        "locators": "derived from extracted page text (not source byte slices)",
    });
    Ok(parsed)
}

// ---------------------------------------------------------------------------
// ZIP / ZIP64 archive
// ---------------------------------------------------------------------------

struct ZipEntryInfo {
    path: String,
    directory: bool,
    method: u16,
    flags: u16,
    compressed_size: u64,
    uncompressed_size: u64,
    version_made_by: u16,
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn find_eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let search_start = bytes.len().saturating_sub(65_557);
    let mut position = bytes.len() - 22;
    loop {
        if position >= search_start && bytes.get(position..position + 4) == Some(b"PK\x05\x06") {
            let comment_len = read_u16(bytes, position + 20)? as usize;
            if position + 22 + comment_len == bytes.len() {
                return Some(position);
            }
        }
        if position == search_start {
            break;
        }
        position -= 1;
    }
    None
}

fn parse_zip_central(bytes: &[u8]) -> Result<Vec<ZipEntryInfo>, ApiError> {
    let Some(eocd) = find_eocd(bytes) else {
        return Err(content_error(
            "invalid_zip",
            "ZIP end-of-central-directory record is missing",
        ));
    };
    let disk = read_u16(bytes, eocd + 4).unwrap_or(0);
    let cd_disk = read_u16(bytes, eocd + 6).unwrap_or(0);
    let entries_on_disk = read_u16(bytes, eocd + 8).unwrap_or(0);
    let total_entries_16 = read_u16(bytes, eocd + 10).unwrap_or(0);
    let cd_size_32 = read_u32(bytes, eocd + 12).unwrap_or(0);
    let cd_offset_32 = read_u32(bytes, eocd + 16).unwrap_or(0);
    if disk != 0 || cd_disk != 0 {
        return Err(content_error(
            "unsupported_zip",
            "multi-disk ZIP archives are not supported",
        ));
    }
    let mut total_entries = total_entries_16 as u64;
    let mut cd_size = cd_size_32 as u64;
    let mut cd_offset = cd_offset_32 as u64;
    if (total_entries_16 == 0xFFFF || cd_size_32 == 0xFFFF_FFFF || cd_offset_32 == 0xFFFF_FFFF)
        && eocd >= 20
        && bytes.get(eocd - 20..eocd - 16) == Some(b"PK\x06\x07")
    {
        let zip64_offset = read_u64(bytes, eocd - 12)
            .ok_or_else(|| content_error("invalid_zip", "ZIP64 locator is truncated"))?;
        let zip64_offset = usize::try_from(zip64_offset)
            .map_err(|_| content_error("invalid_zip", "ZIP64 offset is invalid"))?;
        if bytes.get(zip64_offset..zip64_offset + 4) != Some(b"PK\x06\x06") {
            return Err(content_error(
                "invalid_zip",
                "ZIP64 end record signature is missing",
            ));
        }
        total_entries = read_u64(bytes, zip64_offset + 32).unwrap_or(0);
        cd_size = read_u64(bytes, zip64_offset + 40).unwrap_or(0);
        cd_offset = read_u64(bytes, zip64_offset + 48).unwrap_or(0);
    }
    if entries_on_disk != total_entries_16 && total_entries_16 != 0xFFFF {
        return Err(content_error(
            "invalid_zip",
            "ZIP entry counts are inconsistent",
        ));
    }
    if total_entries as usize > MAX_ZIP_ENTRIES {
        return Err(limit_error(
            "zip_entries",
            "ZIP archive exceeds the entry count limit",
            MAX_ZIP_ENTRIES,
        ));
    }
    let cd_offset = usize::try_from(cd_offset)
        .map_err(|_| content_error("invalid_zip", "ZIP central directory offset is invalid"))?;
    let cd_size = usize::try_from(cd_size)
        .map_err(|_| content_error("invalid_zip", "ZIP central directory size is invalid"))?;
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(|| content_error("invalid_zip", "ZIP central directory is out of bounds"))?;
    let mut position = cd_offset;
    let mut entries = Vec::with_capacity(total_entries as usize);
    let mut total_uncompressed = 0u64;
    for _ in 0..total_entries {
        if position + 46 > cd_end {
            return Err(content_error(
                "invalid_zip",
                "ZIP central directory is truncated",
            ));
        }
        if bytes.get(position..position + 4) != Some(b"PK\x01\x02") {
            return Err(content_error(
                "invalid_zip",
                "ZIP central directory entry signature is invalid",
            ));
        }
        let version_made_by = read_u16(bytes, position + 4).unwrap_or(0);
        let flags = read_u16(bytes, position + 8).unwrap_or(0);
        let method = read_u16(bytes, position + 10).unwrap_or(0);
        let compressed_32 = read_u32(bytes, position + 20).unwrap_or(0);
        let uncompressed_32 = read_u32(bytes, position + 24).unwrap_or(0);
        let name_len = read_u16(bytes, position + 28).unwrap_or(0) as usize;
        let extra_len = read_u16(bytes, position + 30).unwrap_or(0) as usize;
        let comment_len = read_u16(bytes, position + 32).unwrap_or(0) as usize;
        let external_attrs = read_u32(bytes, position + 38).unwrap_or(0);
        let local_offset_32 = read_u32(bytes, position + 42).unwrap_or(0);
        let name_end = position + 46 + name_len;
        if position + 46 + name_len + extra_len + comment_len > cd_end {
            return Err(content_error(
                "invalid_zip",
                "ZIP central directory entry is truncated",
            ));
        }
        let name_bytes = &bytes[position + 46..name_end];
        let name = String::from_utf8_lossy(name_bytes).to_string();
        let extra = &bytes[name_end..name_end + extra_len];
        let mut compressed_size = compressed_32 as u64;
        let mut uncompressed_size = uncompressed_32 as u64;
        let mut local_header_offset = local_offset_32 as u64;
        let mut extra_pos = 0usize;
        while extra_pos + 4 <= extra.len() {
            let header_id = read_u16(extra, extra_pos).unwrap_or(0);
            let size = read_u16(extra, extra_pos + 2).unwrap_or(0) as usize;
            let data_start = extra_pos + 4;
            if data_start + size > extra.len() {
                break;
            }
            if header_id == 0x0001 {
                let mut cursor = data_start;
                if uncompressed_size == 0xFFFF_FFFF && cursor + 8 <= data_start + size {
                    uncompressed_size = read_u64(extra, cursor).unwrap_or(uncompressed_size);
                    cursor += 8;
                }
                if compressed_size == 0xFFFF_FFFF && cursor + 8 <= data_start + size {
                    compressed_size = read_u64(extra, cursor).unwrap_or(compressed_size);
                    cursor += 8;
                }
                if local_header_offset == 0xFFFF_FFFF && cursor + 8 <= data_start + size {
                    local_header_offset = read_u64(extra, cursor).unwrap_or(local_header_offset);
                }
            }
            extra_pos = data_start + size;
        }
        let directory = name.ends_with('/')
            || (version_made_by >> 8 == 3 && ((external_attrs >> 16) & 0o170000) == 0o040000);
        let unix_mode = (external_attrs >> 16) & 0o170000;
        if version_made_by >> 8 == 3 && unix_mode == 0o120000 {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "ZIP archives containing symbolic links are rejected",
            )
            .with_detail("reason", "zip_unsafe_entry")
            .with_detail("entry", name)
            .with_detail("entry_kind", "symlink"));
        }
        if flags & 0x0001 != 0 || flags & 0x0040 != 0 {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "encrypted ZIP archives are rejected",
            )
            .with_detail("reason", "encrypted_zip")
            .with_detail("entry", name));
        }
        if method != 0 && method != 8 {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                format!("ZIP compression method {method} is not supported"),
            )
            .with_detail("reason", "unsupported_zip_compression")
            .with_detail("entry", name));
        }
        validate_zip_entry_path(&name)?;
        let lower = name.to_ascii_lowercase();
        if !directory
            && [".zip", ".jar", ".apk", ".war", ".ear"]
                .iter()
                .any(|ext| lower.ends_with(ext))
        {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "nested ZIP archives are rejected",
            )
            .with_detail("reason", "nested_archive")
            .with_detail("entry", name));
        }
        if !directory {
            if uncompressed_size > MAX_ZIP_ENTRY_BYTES {
                return Err(limit_error(
                    "zip_entry_bytes",
                    "ZIP entry exceeds the uncompressed size limit",
                    MAX_ZIP_ENTRY_BYTES,
                ));
            }
            total_uncompressed = total_uncompressed
                .checked_add(uncompressed_size)
                .filter(|total| *total <= MAX_ZIP_UNCOMPRESSED_TOTAL)
                .ok_or_else(|| {
                    limit_error(
                        "zip_uncompressed_total",
                        "ZIP archive exceeds the total uncompressed size limit",
                        MAX_ZIP_UNCOMPRESSED_TOTAL,
                    )
                })?;
            if uncompressed_size > 0 {
                if compressed_size == 0 {
                    return Err(limit_error(
                        "zip_compression_ratio",
                        "ZIP entry compressed size is invalid",
                        MAX_ZIP_COMPRESSION_RATIO,
                    ));
                }
                if compressed_size > 0
                    && uncompressed_size / compressed_size > MAX_ZIP_COMPRESSION_RATIO
                    && uncompressed_size > 4096
                {
                    return Err(limit_error(
                        "zip_compression_ratio",
                        "ZIP entry exceeds the compression ratio limit",
                        MAX_ZIP_COMPRESSION_RATIO,
                    ));
                }
            }
        }
        if !directory && method == 0 && (local_header_offset as usize) + 30 <= bytes.len() {
            let local = local_header_offset as usize;
            if bytes.get(local..local + 4) == Some(b"PK\x03\x04") {
                let local_name = read_u16(bytes, local + 26).unwrap_or(0) as usize;
                let local_extra = read_u16(bytes, local + 28).unwrap_or(0) as usize;
                let data_start = local + 30 + local_name + local_extra;
                if data_start + 4 <= bytes.len() {
                    let magic = &bytes[data_start..data_start + 4];
                    if magic == b"PK\x03\x04" || magic == b"PK\x05\x06" || magic == b"PK\x06\x06" {
                        return Err(ApiError::new(
                            ErrorCode::InvalidRequest,
                            "nested ZIP archives are rejected",
                        )
                        .with_detail("reason", "nested_archive")
                        .with_detail("entry", name));
                    }
                }
            }
        }
        entries.push(ZipEntryInfo {
            path: name,
            directory,
            method,
            flags,
            compressed_size,
            uncompressed_size,
            version_made_by,
        });
        position = name_end + extra_len + comment_len;
    }
    Ok(entries)
}

fn validate_zip_entry_path(path: &str) -> Result<(), ApiError> {
    let invalid = || {
        ApiError::new(
            ErrorCode::InvalidRequest,
            "ZIP entry path escapes the archive root",
        )
        .with_detail("reason", "zip_path_traversal")
        .with_detail("entry", path.to_string())
    };
    let unsafe_entry = |kind: &str, message: &str| {
        ApiError::new(ErrorCode::InvalidRequest, message)
            .with_detail("reason", "zip_unsafe_entry")
            .with_detail("entry", path.to_string())
            .with_detail("entry_kind", kind.to_string())
    };
    if path.is_empty()
        || path.contains('\0')
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
    {
        return Err(invalid());
    }
    let first = path.split('/').next().unwrap_or("");
    if first.contains(':') {
        return Err(invalid());
    }
    for segment in path.split('/') {
        if segment == ".." {
            return Err(invalid());
        }
    }
    if path.starts_with('-') {
        return Err(unsafe_entry(
            "leading_dash",
            "ZIP entry path must not start with '-'",
        ));
    }
    if path.chars().any(char::is_control) {
        return Err(unsafe_entry(
            "control_character",
            "ZIP entry path must not contain control characters",
        ));
    }
    if path
        .chars()
        .any(|ch| matches!(ch, '*' | '?' | '[' | ']' | '{' | '}'))
    {
        return Err(unsafe_entry(
            "glob_pattern",
            "ZIP entry path contains unsupported pattern characters",
        ));
    }
    Ok(())
}

fn is_text_archive_entry(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let extension = lower.rsplit('.').next().unwrap_or("");
    matches!(
        extension,
        "txt"
            | "text"
            | "log"
            | "md"
            | "markdown"
            | "csv"
            | "tsv"
            | "json"
            | "html"
            | "htm"
            | "svg"
            | "xml"
            | "srt"
            | "vtt"
            | "ass"
            | "ssa"
            | "yaml"
            | "yml"
            | "atlas"
            | "tres"
            | "meta"
    )
}

pub fn parse_zip(primary: &PackageFile, temp_dir: &Path) -> Result<ParsedContent, ApiError> {
    let descriptor = format_descriptor("zip").expect("zip descriptor");
    let mut parsed = ParsedContent::new(
        AssetClass::Bundle,
        descriptor.format_id,
        descriptor.subtype,
        descriptor.parser_id,
        descriptor.parser_version,
    );
    let entries = parse_zip_central(&primary.bytes)?;
    let probe = tools::probe_unzip();
    parsed.tools.push(probe.view(true));
    let text_entry_count = entries
        .iter()
        .filter(|entry| !entry.directory && is_text_archive_entry(&entry.path))
        .count();
    let tool_missing = !probe.available();
    if tool_missing && text_entry_count > 0 {
        parsed.parse_state = ContentParseState::ToolMissing;
        parsed.preview_state = ContentPreviewState::Ready;
        parsed.warnings.push(warning(
            "tool_missing",
            "unzip is required to extract archive text entries; entry listing remains available",
        ));
    }
    let archive_path = if !tool_missing && text_entry_count > 0 {
        let path = temp_path(temp_dir, ".zip");
        std::fs::write(&path, &primary.bytes).map_err(|error| {
            ApiError::new(
                ErrorCode::Internal,
                format!("failed to stage ZIP for extraction: {error}"),
            )
        })?;
        Some(path)
    } else {
        None
    };
    let archive_guard = archive_path.map(TempPathGuard::new);
    let mut extracted_total = 0u64;
    let mut extracted_entries = 0usize;
    let mut statistics_entries = Vec::with_capacity(entries.len());
    for (entry_index, entry) in entries.iter().enumerate() {
        let is_text = !entry.directory && is_text_archive_entry(&entry.path);
        let mut text = None;
        let mut text_extracted = false;
        if is_text && !tool_missing {
            if extracted_entries >= MAX_ZIP_TEXT_ENTRIES {
                return Err(limit_error(
                    "zip_text_entries",
                    "ZIP archive contains too many text entries",
                    MAX_ZIP_TEXT_ENTRIES,
                ));
            }
            if entry.uncompressed_size > MAX_ZIP_TEXT_ENTRY_BYTES {
                return Err(limit_error(
                    "zip_text_entry_bytes",
                    "ZIP text entry exceeds the text extraction size limit",
                    MAX_ZIP_TEXT_ENTRY_BYTES,
                ));
            }
            if extracted_total + entry.uncompressed_size > MAX_ZIP_TEXT_TOTAL_BYTES {
                return Err(limit_error(
                    "zip_text_total_bytes",
                    "ZIP archive exceeds the total text extraction limit",
                    MAX_ZIP_TEXT_TOTAL_BYTES,
                ));
            }
            let archive = archive_guard.as_ref().expect("archive staged").path();
            let args = vec![
                std::ffi::OsString::from("-p"),
                archive.as_os_str().to_os_string(),
                std::ffi::OsString::from(&entry.path),
            ];
            let output = tools::run_tool(
                probe.path.as_ref().expect("probe available"),
                &args,
                temp_dir,
                tools::DEFAULT_TOOL_TIMEOUT_MS,
                MAX_ZIP_TEXT_ENTRY_BYTES,
            )
            .map_err(|failure| tool_failure_error("unzip", failure))?;
            if output.status != 0 {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "unzip failed to extract an archive entry",
                )
                .with_detail("reason", "invalid_zip")
                .with_detail("entry", entry.path.clone())
                .with_detail(
                    "tool_stderr",
                    output.stderr.chars().take(512).collect::<String>(),
                ));
            }
            if output.stdout.len() as u64 > MAX_ZIP_TEXT_ENTRY_BYTES
                || output.stdout.len() as u64 != entry.uncompressed_size
            {
                if output.stdout.len() as u64 > MAX_ZIP_TEXT_ENTRY_BYTES {
                    return Err(limit_error(
                        "zip_text_entry_bytes",
                        "ZIP text entry exceeds the text extraction size limit",
                        MAX_ZIP_TEXT_ENTRY_BYTES,
                    ));
                }
                return Err(content_error(
                    "invalid_zip",
                    format!(
                        "extracted entry `{}` size does not match the central directory",
                        entry.path
                    ),
                ));
            }
            if output.stdout.starts_with(b"PK\x03\x04") || output.stdout.starts_with(b"PK\x05\x06")
            {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "nested ZIP archives are rejected",
                )
                .with_detail("reason", "nested_archive")
                .with_detail("entry", entry.path.clone()));
            }
            let decoded = decode_text(&output.stdout, "invalid_zip")?;
            extracted_total += output.stdout.len() as u64;
            extracted_entries += 1;
            text_extracted = true;
            text = Some(decoded);
        }
        let compression = match entry.method {
            0 => "stored",
            8 => "deflate",
            _ => "unknown",
        };
        statistics_entries.push(json!({
            "path": entry.path,
            "directory": entry.directory,
            "size_bytes": entry.uncompressed_size,
            "compressed_size": entry.compressed_size,
            "compression": compression,
            "is_text": is_text,
            "text_extracted": text_extracted,
        }));
        parsed.units.push(unit(
            primary,
            "archive_entry",
            json!({
                "kind": "entry",
                "entry_index": entry_index,
                "path": entry.path,
                "directory": entry.directory,
            }),
            text,
            json!({
                "path": entry.path,
                "directory": entry.directory,
                "is_text": is_text,
                "compression": compression,
            }),
        ));
        if parsed.units.len() > MAX_CONTENT_UNITS {
            return Err(limit_error(
                "content_units",
                "ZIP archive contains too many entries for content units",
                MAX_CONTENT_UNITS,
            ));
        }
    }
    let total_uncompressed: u64 = entries.iter().map(|entry| entry.uncompressed_size).sum();
    parsed.statistics = json!({
        "description_file": primary.relative_path,
        "entry_count": entries.len(),
        "text_entry_count": text_entry_count,
        "total_uncompressed_bytes": total_uncompressed,
        "entries": statistics_entries,
        "tool_missing": tool_missing,
        "flags": entries.first().map(|entry| entry.flags).unwrap_or(0),
        "version_made_by": entries.first().map(|entry| entry.version_made_by).unwrap_or(0),
    });
    parsed.limitations = vec![
        format!("max_entries={MAX_ZIP_ENTRIES}"),
        format!("max_uncompressed_total={MAX_ZIP_UNCOMPRESSED_TOTAL}"),
        format!("max_compression_ratio={MAX_ZIP_COMPRESSION_RATIO}"),
    ];
    // Remove helper fields that are internal details.
    if let Value::Object(map) = &mut parsed.statistics {
        let _ = map;
    }
    Ok(parsed)
}

#[allow(dead_code)]
fn _text_placeholder(
    _: ContentWarning,
    _: ContentToolView,
    _: HashSet<String>,
    _: PathBuf,
    _: &[u8],
    _: &[&str],
) {
}

//! Deterministic query tokenizer (`QueryParser`): terms, phrases and dimension keywords.

use shiori_api::{AssetClass, FrameStructureMode, SearchFilters};

use super::lexical::is_query_delimiter;

pub(super) struct QueryParser {
    chars: Vec<char>,
    masked: Vec<bool>,
    pub(super) constraints: SearchFilters,
}

fn char_slice(chars: &[char], start: usize, end: usize) -> String {
    chars[start..end].iter().collect()
}

pub(super) fn is_ascii_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

pub(super) fn phrase_chars(phrase: &str) -> Vec<char> {
    phrase.chars().flat_map(|ch| ch.to_lowercase()).collect()
}

const DIMENSION_CELL_KEYWORDS: &[&str] = &[
    "单帧尺寸",
    "单帧大小",
    "每帧尺寸",
    "每帧大小",
    "单格尺寸",
    "单格大小",
    "帧尺寸",
    "帧大小",
    "frame_size",
    "cell size",
    "frame size",
    "单帧",
    "单格",
    "单元",
    "每帧",
    "cell",
    "格子",
    "帧宽",
    "帧高",
];

const DIMENSION_SOURCE_KEYWORDS: &[&str] = &[
    "source dimensions",
    "source dimension",
    "source resolution",
    "source size",
    "image dimensions",
    "image dimension",
    "image size",
    "原图分辨率",
    "原图尺寸",
    "原图大小",
    "源图尺寸",
    "源图大小",
    "画布尺寸",
    "原分辨率",
    "源分辨率",
    "图片尺寸",
    "图片大小",
    "source",
    "原图",
    "源图",
    "原尺寸",
    "源尺寸",
    "分辨率",
];

impl QueryParser {
    pub(super) fn new(query: &str) -> Self {
        let chars: Vec<char> = query.chars().flat_map(|ch| ch.to_lowercase()).collect();
        let len = chars.len();
        Self {
            chars,
            masked: vec![false; len],
            constraints: SearchFilters::default(),
        }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    fn match_at(&self, start: usize, phrase: &str) -> Option<usize> {
        let p = phrase_chars(phrase);
        if p.is_empty() || start + p.len() > self.len() {
            return None;
        }
        for (offset, ch) in p.iter().enumerate() {
            if self.chars[start + offset] != *ch {
                return None;
            }
        }
        Some(start + p.len())
    }

    fn range_unmasked(&self, start: usize, end: usize) -> bool {
        start < end && end <= self.len() && !self.masked[start..end].iter().any(|flag| *flag)
    }

    /// ASCII constraint keywords must stand on word boundaries so words like
    /// `profiles`, `grids` or `explicitly` are not partially consumed. Numeric
    /// unit keywords (e.g. `12fps`) may attach to a preceding ASCII digit.
    fn phrase_boundary_ok(
        &self,
        phrase: &str,
        start: usize,
        end: usize,
        allow_digit_before: bool,
    ) -> bool {
        if !phrase.is_ascii() {
            return true;
        }
        let before_ok = if start == 0 {
            true
        } else {
            let previous = self.chars[start - 1];
            !is_ascii_word_char(previous) || (allow_digit_before && previous.is_ascii_digit())
        };
        let after_ok = end >= self.len() || !is_ascii_word_char(self.chars[end]);
        before_ok && after_ok
    }

    fn collect_phrase_spans(&self, phrases: &[&str]) -> Vec<(usize, usize)> {
        let mut phrases = phrases.to_vec();
        phrases.sort_by(|left, right| {
            right
                .chars()
                .count()
                .cmp(&left.chars().count())
                .then_with(|| left.cmp(right))
        });
        let mut spans = Vec::new();
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched_end = None;
            for phrase in &phrases {
                if let Some(end) = self.match_at(i, phrase)
                    && self.range_unmasked(i, end)
                    && self.phrase_boundary_ok(phrase, i, end, false)
                {
                    matched_end = Some(end);
                    break;
                }
            }
            if let Some(end) = matched_end {
                spans.push((i, end));
                i = end;
            } else {
                i += 1;
            }
        }
        spans
    }

    fn mark(&mut self, start: usize, end: usize) {
        if start < end && end <= self.masked.len() {
            for slot in &mut self.masked[start..end] {
                *slot = true;
            }
        }
    }

    fn number_backward(&self, mut pos: usize) -> Option<(f64, usize, usize)> {
        while pos > 0
            && matches!(
                self.chars[pos - 1],
                ' ' | '\t' | '-' | '_' | ':' | '：' | '=' | '/'
            )
            && !self.masked[pos - 1]
        {
            pos -= 1;
        }
        let end = pos;
        while pos > 0
            && (self.chars[pos - 1].is_ascii_digit() || self.chars[pos - 1] == '.')
            && !self.masked[pos - 1]
        {
            pos -= 1;
        }
        if pos == end {
            return None;
        }
        let text: String = self.chars[pos..end].iter().collect();
        let value = text.parse::<f64>().ok()?;
        if !value.is_finite() {
            return None;
        }
        Some((value, pos, end))
    }

    fn number_forward(&self, mut pos: usize) -> Option<(f64, usize, usize)> {
        while pos < self.len()
            && matches!(self.chars[pos], ' ' | '\t' | ':' | '：' | '=' | '/')
            && !self.masked[pos]
        {
            pos += 1;
        }
        let start = pos;
        while pos < self.len()
            && (self.chars[pos].is_ascii_digit() || self.chars[pos] == '.')
            && !self.masked[pos]
        {
            pos += 1;
        }
        if start == pos {
            return None;
        }
        let text: String = self.chars[start..pos].iter().collect();
        let value = text.parse::<f64>().ok()?;
        if !value.is_finite() {
            return None;
        }
        Some((value, start, pos))
    }

    pub(super) fn integral(value: f64) -> Option<u32> {
        if value.is_finite() && value.fract() == 0.0 && value >= 1.0 && value <= u32::MAX as f64 {
            Some(value as u32)
        } else {
            None
        }
    }

    pub(super) fn parse_number_keyword(
        &mut self,
        phrases: &[&str],
        forward_first: bool,
        handler: impl Fn(&mut Self, f64, usize, usize) -> bool,
    ) {
        let mut phrases = phrases.to_vec();
        phrases.sort_by(|left, right| {
            right
                .chars()
                .count()
                .cmp(&left.chars().count())
                .then_with(|| left.cmp(right))
        });
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched: Option<(usize, &str)> = None;
            for phrase in &phrases {
                if let Some(end) = self.match_at(i, phrase)
                    && self.range_unmasked(i, end)
                    && self.phrase_boundary_ok(phrase, i, end, true)
                {
                    matched = Some((end, *phrase));
                    break;
                }
            }
            if let Some((end, _phrase)) = matched {
                let mut candidate = None;
                if let Some((value, start, num_end)) = self.number_backward(i) {
                    candidate = Some((value, start, num_end));
                }
                if candidate.is_none()
                    && let Some((value, start, num_end)) = self.number_forward(end)
                {
                    candidate = Some((value, start, num_end));
                }
                if candidate.is_none()
                    && forward_first
                    && let Some((value, start, num_end)) = self.number_forward(i)
                {
                    candidate = Some((value, start, num_end));
                }
                if let Some((value, start, num_end)) = candidate
                    && handler(self, value, start, num_end)
                {
                    self.mark(i, end);
                    self.mark(start, num_end);
                }
                i = end;
            } else {
                i += 1;
            }
        }
    }

    fn dimension_pair_end(&self, start: usize) -> Option<usize> {
        if start >= self.len() || self.masked[start] || !self.chars[start].is_ascii_digit() {
            return None;
        }
        let mut cursor = start;
        while cursor < self.len() && self.chars[cursor].is_ascii_digit() {
            cursor += 1;
        }
        let first: u32 = char_slice(&self.chars, start, cursor).parse().ok()?;
        let mut probe = cursor;
        while probe < self.len() && matches!(self.chars[probe], ' ' | '\t') {
            probe += 1;
        }
        if probe >= self.len() || !matches!(self.chars[probe], 'x' | '×') {
            return None;
        }
        probe += 1;
        while probe < self.len() && matches!(self.chars[probe], ' ' | '\t') {
            probe += 1;
        }
        let second_start = probe;
        while probe < self.len() && self.chars[probe].is_ascii_digit() {
            probe += 1;
        }
        if probe == second_start {
            return None;
        }
        let second: u32 = char_slice(&self.chars, second_start, probe).parse().ok()?;
        if first == 0 || second == 0 {
            return None;
        }
        Some(probe)
    }

    pub(super) fn parse_tags(&mut self) {
        let prefixes = ["标签：", "标签:", "标签=", "tag:", "tag="];
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched = None;
            for prefix in prefixes {
                if prefix.is_ascii() && i > 0 && is_ascii_word_char(self.chars[i - 1]) {
                    continue;
                }
                if let Some(end) = self.match_at(i, prefix)
                    && self.range_unmasked(i, end)
                {
                    matched = Some(end);
                    break;
                }
            }
            if let Some(mut value_start) = matched {
                while value_start < self.len() && matches!(self.chars[value_start], ' ' | '\t') {
                    value_start += 1;
                }
                let mut value_end = value_start;
                while value_end < self.len() && !is_query_delimiter(self.chars[value_end]) {
                    value_end += 1;
                }
                if value_end > value_start {
                    let tag = char_slice(&self.chars, value_start, value_end);
                    let tag = tag.trim().to_string();
                    let is_dimension_keyword = DIMENSION_CELL_KEYWORDS.contains(&tag.as_str())
                        || DIMENSION_SOURCE_KEYWORDS.contains(&tag.as_str());
                    if !tag.is_empty() {
                        let tags = self.constraints.tags.get_or_insert_with(Vec::new);
                        if !tags.iter().any(|existing| existing == &tag) {
                            tags.push(tag);
                        }
                    }
                    let mut mask_end = value_end;
                    // A dimension-keyword tag followed by a WxH pair is a
                    // single opaque tag phrase after CJK/Latin spacing; keep
                    // the pair masked so the tag cannot leak a constraint.
                    if is_dimension_keyword {
                        let mut cursor = mask_end;
                        while cursor < self.len() && matches!(self.chars[cursor], ' ' | '\t') {
                            cursor += 1;
                        }
                        if let Some(pair_end) = self.dimension_pair_end(cursor) {
                            mask_end = pair_end;
                        }
                    }
                    self.mark(i, mask_end);
                    i = mask_end;
                } else {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
    }

    pub(super) fn parse_dimensions(&mut self) {
        #[derive(Clone, Copy)]
        enum DimensionKeywordKind {
            Cell,
            Source,
        }

        let mut pairs: Vec<(usize, usize, u32, u32)> = Vec::new();
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] || !self.chars[i].is_ascii_digit() {
                i += 1;
                continue;
            }
            let mut first_end = i;
            while first_end < self.len() && self.chars[first_end].is_ascii_digit() {
                first_end += 1;
            }
            let first_text = char_slice(&self.chars, i, first_end);
            let Ok(first_value) = first_text.parse::<u32>() else {
                i = first_end;
                continue;
            };
            let mut cursor = first_end;
            while cursor < self.len() && matches!(self.chars[cursor], ' ' | '\t') {
                cursor += 1;
            }
            if cursor >= self.len() || !matches!(self.chars[cursor], 'x' | '×') {
                i = first_end;
                continue;
            }
            cursor += 1;
            while cursor < self.len() && matches!(self.chars[cursor], ' ' | '\t') {
                cursor += 1;
            }
            let second_start = cursor;
            while cursor < self.len() && self.chars[cursor].is_ascii_digit() {
                cursor += 1;
            }
            if cursor == second_start {
                i = first_end;
                continue;
            }
            let second_text = char_slice(&self.chars, second_start, cursor);
            let Ok(second_value) = second_text.parse::<u32>() else {
                i = cursor;
                continue;
            };
            if first_value == 0 || second_value == 0 {
                i = cursor;
                continue;
            }
            pairs.push((i, cursor, first_value, second_value));
            i = cursor;
        }
        if pairs.is_empty() {
            return;
        }

        let mut keywords: Vec<(usize, usize, DimensionKeywordKind)> = Vec::new();
        for (start, end) in self.collect_phrase_spans(DIMENSION_CELL_KEYWORDS) {
            keywords.push((start, end, DimensionKeywordKind::Cell));
        }
        for (start, end) in self.collect_phrase_spans(DIMENSION_SOURCE_KEYWORDS) {
            keywords.push((start, end, DimensionKeywordKind::Source));
        }

        // Every recognized keyword names a dimension role, so mask all of them
        // even when a pair already took another role.
        for &(keyword_start, keyword_end, _) in &keywords {
            self.mark(keyword_start, keyword_end);
        }

        // Match roles to pairs one-to-one globally: cover as many roles as
        // possible, then minimize the total keyword-to-pair gap, and prefer
        // prefix labels on ties so `64x64 单帧尺寸 128x128` does not swap roles.
        #[derive(Clone, Copy)]
        struct Edge {
            gap: usize,
            prefix: bool,
            keyword_start: usize,
        }

        let mut cell_edges: Vec<Option<Edge>> = vec![None; pairs.len()];
        let mut source_edges: Vec<Option<Edge>> = vec![None; pairs.len()];
        for &(keyword_start, keyword_end, kind) in &keywords {
            let edges = if matches!(kind, DimensionKeywordKind::Cell) {
                &mut cell_edges
            } else {
                &mut source_edges
            };
            for (pair_index, &(pair_start, pair_end, _, _)) in pairs.iter().enumerate() {
                let (gap, prefix) = if keyword_end <= pair_start {
                    (pair_start - keyword_end, true)
                } else if pair_end <= keyword_start {
                    (keyword_start - pair_end, false)
                } else {
                    (0, false)
                };
                let edge = Edge {
                    gap,
                    prefix,
                    keyword_start,
                };
                let replace = match edges[pair_index] {
                    None => true,
                    Some(best) => {
                        (gap, !prefix, keyword_start) < (best.gap, !best.prefix, best.keyword_start)
                    }
                };
                if replace {
                    edges[pair_index] = Some(edge);
                }
            }
        }

        // Only the best few pairs per role are needed: the two roles must
        // differ, so at most one of a role's candidates can be blocked.
        let ranked_choices = |edges: &[Option<Edge>]| -> Vec<Option<usize>> {
            let mut ranked: Vec<(usize, Edge)> = edges
                .iter()
                .enumerate()
                .filter_map(|(index, edge)| edge.map(|edge| (index, edge)))
                .collect();
            ranked
                .sort_by_key(|&(index, edge)| (edge.gap, !edge.prefix, edge.keyword_start, index));
            ranked.truncate(3);
            let mut choices = vec![None];
            choices.extend(ranked.into_iter().map(|(index, _)| Some(index)));
            choices
        };
        let cell_choices = ranked_choices(&cell_edges);
        let source_choices = ranked_choices(&source_edges);

        #[derive(Clone, Copy)]
        struct ChoiceScore {
            assigned: usize,
            total_gap: usize,
            suffix_count: usize,
            keyword_start_sum: usize,
            pair_sum: usize,
            cell_pair: Option<usize>,
            source_pair: Option<usize>,
        }

        impl ChoiceScore {
            fn better_than(&self, other: &Self) -> bool {
                if self.assigned != other.assigned {
                    return self.assigned > other.assigned;
                }
                if self.total_gap != other.total_gap {
                    return self.total_gap < other.total_gap;
                }
                if self.suffix_count != other.suffix_count {
                    return self.suffix_count < other.suffix_count;
                }
                if self.keyword_start_sum != other.keyword_start_sum {
                    return self.keyword_start_sum < other.keyword_start_sum;
                }
                if self.pair_sum != other.pair_sum {
                    return self.pair_sum < other.pair_sum;
                }
                if self.cell_pair != other.cell_pair {
                    return self.cell_pair < other.cell_pair;
                }
                self.source_pair < other.source_pair
            }
        }

        let mut best_score: Option<ChoiceScore> = None;
        let mut best_choice: (Option<usize>, Option<usize>) = (None, None);
        for &cell_pair in &cell_choices {
            for &source_pair in &source_choices {
                if cell_pair.is_some() && cell_pair == source_pair {
                    continue;
                }
                let mut score = ChoiceScore {
                    assigned: 0,
                    total_gap: 0,
                    suffix_count: 0,
                    keyword_start_sum: 0,
                    pair_sum: 0,
                    cell_pair,
                    source_pair,
                };
                for (choice, edges) in [(cell_pair, &cell_edges), (source_pair, &source_edges)] {
                    let Some(pair_index) = choice else {
                        continue;
                    };
                    let Some(edge) = edges[pair_index] else {
                        continue;
                    };
                    score.assigned += 1;
                    score.total_gap += edge.gap;
                    if !edge.prefix {
                        score.suffix_count += 1;
                    }
                    score.keyword_start_sum += edge.keyword_start;
                    score.pair_sum += pair_index;
                }
                let better = match best_score {
                    None => true,
                    Some(current) => score.better_than(&current),
                };
                if better {
                    best_score = Some(score);
                    best_choice = (cell_pair, source_pair);
                }
            }
        }

        let cell_pair = best_choice.0;
        // Unassigned pairs only supply the default source when no source role
        // was selected; they must never race an explicit source pair.
        let source_pair = best_choice
            .1
            .or_else(|| (0..pairs.len()).find(|&index| Some(index) != cell_pair));
        if let Some(index) = source_pair {
            let (_, _, width, height) = pairs[index];
            if self.constraints.width.is_none() && self.constraints.height.is_none() {
                self.constraints.width = Some(width);
                self.constraints.height = Some(height);
            }
        }
        if let Some(index) = cell_pair {
            let (_, _, width, height) = pairs[index];
            if self.constraints.cell_size.is_none() {
                self.constraints.cell_size = Some(shiori_api::Size { width, height });
            }
        }
        for &(start, end, _, _) in &pairs {
            self.mark(start, end);
        }
    }

    pub(super) fn parse_width_height_keywords(&mut self) {
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched: Option<(usize, bool)> = None;
            for (phrase, is_width) in [
                ("source width", true),
                ("source height", false),
                ("width", true),
                ("height", false),
                ("宽", true),
                ("高", false),
            ] {
                if let Some(end) = self.match_at(i, phrase)
                    && self.range_unmasked(i, end)
                    && self.phrase_boundary_ok(phrase, i, end, false)
                {
                    matched = Some((end, is_width));
                    break;
                }
            }
            if let Some((end, is_width)) = matched {
                let number = self.number_forward(end).or_else(|| self.number_backward(i));
                if let Some((value, start, num_end)) = number
                    && let Some(value) = Self::integral(value)
                {
                    if is_width && self.constraints.width.is_none() {
                        self.constraints.width = Some(value);
                    } else if !is_width && self.constraints.height.is_none() {
                        self.constraints.height = Some(value);
                    }
                    self.mark(i, end);
                    self.mark(start, num_end);
                }
                i = end;
            } else {
                i += 1;
            }
        }
    }

    pub(super) fn parse_phrases_with_flag(
        &mut self,
        table: &[(&str, bool)],
        setter: impl Fn(&mut Self, bool),
    ) {
        let mut table = table.to_vec();
        table.sort_by(|left, right| {
            right
                .0
                .chars()
                .count()
                .cmp(&left.0.chars().count())
                .then_with(|| left.0.cmp(right.0))
        });
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched = None;
            for (phrase, flag) in &table {
                if let Some(end) = self.match_at(i, phrase)
                    && self.range_unmasked(i, end)
                    && self.phrase_boundary_ok(phrase, i, end, false)
                {
                    matched = Some((end, *flag));
                    break;
                }
            }
            if let Some((end, flag)) = matched {
                setter(self, flag);
                self.mark(i, end);
                i = end;
            } else {
                i += 1;
            }
        }
    }

    pub(super) fn parse_mode_and_class(&mut self) {
        let table: &[(&str, Option<FrameStructureMode>, Option<AssetClass>)] = &[
            ("frame sequence", None, Some(AssetClass::FrameSequence)),
            (
                "single image",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            (
                "static image",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            (
                "static_image",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            ("sprite sheet", Some(FrameStructureMode::Grid), None),
            ("spritesheet", Some(FrameStructureMode::Grid), None),
            ("file sequence", Some(FrameStructureMode::Files), None),
            ("atlas", Some(FrameStructureMode::Grid), None),
            ("grid", Some(FrameStructureMode::Grid), None),
            (
                "single",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            ("explicit", Some(FrameStructureMode::Explicit), None),
            ("files", Some(FrameStructureMode::Files), None),
            ("帧序列", None, Some(AssetClass::FrameSequence)),
            ("动画序列", None, Some(AssetClass::FrameSequence)),
            (
                "静态图片",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            (
                "静态图",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            (
                "单图",
                Some(FrameStructureMode::Single),
                Some(AssetClass::StaticImage),
            ),
            ("显式帧", Some(FrameStructureMode::Explicit), None),
            ("显式", Some(FrameStructureMode::Explicit), None),
            ("多文件", Some(FrameStructureMode::Files), None),
            ("文件序列", Some(FrameStructureMode::Files), None),
            ("序列文件", Some(FrameStructureMode::Files), None),
            ("网格", Some(FrameStructureMode::Grid), None),
            ("图集", Some(FrameStructureMode::Grid), None),
        ];
        let mut table = table.to_vec();
        table.sort_by(|left, right| {
            right
                .0
                .chars()
                .count()
                .cmp(&left.0.chars().count())
                .then_with(|| left.0.cmp(right.0))
        });
        let mut i = 0;
        while i < self.len() {
            if self.masked[i] {
                i += 1;
                continue;
            }
            let mut matched = None;
            for (phrase, mode, class) in &table {
                if let Some(end) = self.match_at(i, phrase)
                    && self.range_unmasked(i, end)
                    && self.phrase_boundary_ok(phrase, i, end, false)
                {
                    matched = Some((end, *mode, *class));
                    break;
                }
            }
            if let Some((end, mode, class)) = matched {
                if let Some(mode) = mode
                    && self.constraints.frame_structure_mode.is_none()
                {
                    self.constraints.frame_structure_mode = Some(mode);
                }
                if let Some(class) = class
                    && self.constraints.asset_class.is_none()
                {
                    self.constraints.asset_class = Some(class);
                }
                self.mark(i, end);
                i = end;
            } else {
                i += 1;
            }
        }
    }

    pub(super) fn residual(&self) -> String {
        let mut out = String::with_capacity(self.chars.len());
        for (index, ch) in self.chars.iter().enumerate() {
            if self.masked[index] {
                out.push(' ');
            } else {
                out.push(*ch);
            }
        }
        out
    }
}

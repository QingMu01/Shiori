//! Media frame timing index used to map times to frames.

use shiori_api::TimedTrackView;

use super::StoredMediaFrame;

// ---------------------------------------------------------------------------
// Audio extraction, audition, embedded subtitles and media frame timing
// ---------------------------------------------------------------------------
/// Pre-sorted media frames with display intervals precomputed once. Callers
/// that inspect many frames (timed analysis, search snapshots, similarity
/// references, storyboard sampling) build this index once instead of sorting
/// and rescanning all frames for every lookup.
pub struct TimedFrameIndex<'a> {
    ordered: Vec<&'a StoredMediaFrame>,
    ranges: Vec<(u64, u64)>,
}

fn ticks_to_ms(track: &TimedTrackView, ticks: i64) -> u64 {
    let tb = track.time_base;
    let rel = i128::from(ticks) - i128::from(track.start_pts);
    let ms = rel * i128::from(tb.num) * 1000 / i128::from(tb.den.max(1));
    ms.max(0).min(i128::from(u64::MAX)) as u64
}

fn frame_range_at(
    track: &TimedTrackView,
    frame: &StoredMediaFrame,
    start_ms: u64,
    next_start_ms: Option<u64>,
) -> (u64, u64) {
    let tb = track.time_base;
    let mut end_ms = match next_start_ms {
        Some(value) if value > start_ms => value,
        _ => match frame.duration_ticks {
            Some(duration) if duration > 0 => {
                let ms =
                    i128::from(duration) * i128::from(tb.num) * 1000 / i128::from(tb.den.max(1));
                start_ms.saturating_add(ms.max(1).min(i128::from(u64::MAX)) as u64)
            }
            _ => start_ms.saturating_add(1),
        },
    };
    if let Some(duration_ms) = track.duration_ms {
        end_ms = end_ms.min(duration_ms);
    }
    if let Some(next_start) = next_start_ms {
        end_ms = end_ms.max(next_start.min(start_ms.saturating_add(1)));
    }
    if end_ms <= start_ms {
        end_ms = start_ms.saturating_add(1);
    }
    (start_ms, end_ms)
}

/// Computes display intervals for already-sorted frames in one pass.
pub fn media_frame_ranges_sorted(
    track: &TimedTrackView,
    ordered: &[&StoredMediaFrame],
) -> Vec<(u64, u64)> {
    let mut next_starts: Vec<Option<u64>> = vec![None; ordered.len()];
    let mut next_pts_ms: Option<u64> = None;
    let mut index = ordered.len();
    while index > 0 {
        index -= 1;
        let pts = ordered[index].source_pts_ticks;
        let mut group_start = index;
        while group_start > 0 && ordered[group_start - 1].source_pts_ticks == pts {
            group_start -= 1;
        }
        for slot in &mut next_starts[group_start..=index] {
            *slot = next_pts_ms;
        }
        next_pts_ms = Some(ticks_to_ms(track, pts));
        index = group_start;
    }
    ordered
        .iter()
        .enumerate()
        .map(|(position, frame)| {
            let start_ms = ticks_to_ms(track, frame.source_pts_ticks);
            frame_range_at(track, frame, start_ms, next_starts[position])
        })
        .collect()
}

/// Sorts frames by `(source_pts_ticks, decode_index)` once.
pub fn sort_media_frames(frames: &[StoredMediaFrame]) -> Vec<&StoredMediaFrame> {
    let mut ordered: Vec<&StoredMediaFrame> = frames.iter().collect();
    ordered.sort_by_key(|frame| (frame.source_pts_ticks, frame.decode_index));
    ordered
}

impl<'a> TimedFrameIndex<'a> {
    pub fn new(track: &TimedTrackView, frames: &'a [StoredMediaFrame]) -> Self {
        let ordered = sort_media_frames(frames);
        let ranges = media_frame_ranges_sorted(track, &ordered);
        Self { ordered, ranges }
    }

    pub fn ordered(&self) -> &[&'a StoredMediaFrame] {
        &self.ordered
    }

    pub fn ranges(&self) -> &[(u64, u64)] {
        &self.ranges
    }

    /// Returns the display interval of a frame in this index.
    pub fn range_for(&self, frame: &StoredMediaFrame) -> Option<(u64, u64)> {
        let position = self
            .ordered
            .binary_search_by_key(&(frame.source_pts_ticks, frame.decode_index), |candidate| {
                (candidate.source_pts_ticks, candidate.decode_index)
            })
            .ok()?;
        self.ranges.get(position).copied()
    }

    /// Selects the frame displayed at `time_ms` using binary search over the
    /// precomputed display intervals (clamped to the first frame).
    pub fn at_time(&self, time_ms: u64) -> Option<&'a StoredMediaFrame> {
        if self.ordered.is_empty() {
            return None;
        }
        let position = self
            .ranges
            .partition_point(|(start_ms, _)| *start_ms <= time_ms);
        let selected = position.saturating_sub(1);
        Some(self.ordered[selected])
    }

    /// Effective track duration in milliseconds: probe duration when known,
    /// else the end of the last frame's display interval.
    pub fn effective_duration_ms(&self, track: &TimedTrackView) -> Option<u64> {
        track
            .duration_ms
            .or_else(|| self.ranges.last().map(|(_, end_ms)| *end_ms))
    }
}

/// Frame timing in milliseconds: starts at `pts - track.start_pts` and ends at
/// the next frame's presentation time, the frame duration, or the track end.
pub fn media_frame_time_range(
    track: &TimedTrackView,
    frames: &[StoredMediaFrame],
    frame: &StoredMediaFrame,
) -> (u64, u64) {
    let index = TimedFrameIndex::new(track, frames);
    index.range_for(frame).unwrap_or_else(|| {
        (
            ticks_to_ms(track, frame.source_pts_ticks),
            ticks_to_ms(track, frame.source_pts_ticks).saturating_add(1),
        )
    })
}

/// Selects the frame displayed at `time_ms` (display intervals, clamped to the
/// first/last frame like the sampling plan).
pub fn media_frame_at_time<'a>(
    track: &TimedTrackView,
    frames: &'a [StoredMediaFrame],
    time_ms: u64,
) -> Option<&'a StoredMediaFrame> {
    TimedFrameIndex::new(track, frames).at_time(time_ms)
}

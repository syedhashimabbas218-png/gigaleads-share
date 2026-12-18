//! Edits before sharing: parts of the uncut recording that are left out of the shared video.
//!
//! Times are milliseconds. "Uncut" times are on the original recording; "edited" times are on the
//! video people watch, which is the uncut recording with the cuts removed.

use serde::{Deserialize, Serialize};

use crate::ai::Segment;

/// Shortest part worth removing.
pub const MIN_CUT_MS: i64 = 100;

/// Removed parts of a recording: sorted, non-overlapping, each at least `MIN_CUT_MS` long.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cuts(Vec<(i64, i64)>);

impl Cuts {
    /// Cleans up ranges from the editor: clamps them to the recording, merges overlaps, drops tiny
    /// ones, and refuses to remove everything (at least one second is kept).
    pub fn normalized(ranges: impl IntoIterator<Item = (i64, i64)>, duration_ms: i64) -> Self {
        let mut v: Vec<(i64, i64)> = ranges
            .into_iter()
            .map(|(a, b)| (a.min(b).clamp(0, duration_ms), a.max(b).clamp(0, duration_ms)))
            .filter(|(a, b)| b - a >= MIN_CUT_MS)
            .collect();
        v.sort();
        let mut merged: Vec<(i64, i64)> = Vec::with_capacity(v.len());
        for (a, b) in v {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        let cuts = Cuts(merged);
        if duration_ms > 0 && duration_ms - cuts.removed_ms() < 1000 {
            return Cuts::default();
        }
        cuts
    }

    pub fn parse(json: &str) -> Self {
        serde_json::from_str::<Vec<(i64, i64)>>(json).map(Cuts).unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.0).unwrap_or_else(|_| "[]".into())
    }

    pub fn ranges(&self) -> &[(i64, i64)] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn removed_ms(&self) -> i64 {
        self.0.iter().map(|(a, b)| b - a).sum()
    }

    /// The parts that stay, in order.
    pub fn kept(&self, duration_ms: i64) -> Vec<(i64, i64)> {
        let mut out = Vec::new();
        let mut at = 0;
        for &(a, b) in &self.0 {
            if a > at {
                out.push((at, a));
            }
            at = at.max(b);
        }
        if duration_ms > at {
            out.push((at, duration_ms));
        }
        out
    }

    /// Uncut time → edited time. A time inside a removed part lands where that part was.
    pub fn to_edited(&self, t: i64) -> i64 {
        let mut removed = 0;
        for &(a, b) in &self.0 {
            if t >= b {
                removed += b - a;
            } else if t > a {
                return a - removed;
            } else {
                break;
            }
        }
        t - removed
    }

    /// Edited time → uncut time.
    pub fn to_uncut(&self, t: i64) -> i64 {
        let mut out = t;
        for &(a, b) in &self.0 {
            if out >= a {
                out += b - a;
            } else {
                break;
            }
        }
        out
    }

    /// Whether an uncut time falls in a removed part.
    pub fn contains(&self, t: i64) -> bool {
        self.0.iter().any(|&(a, b)| t >= a && t < b)
    }

    /// The transcript as it plays in the edited video: lines inside removed parts are dropped,
    /// the rest moved to edited times.
    pub fn map_segments(&self, segments: Vec<Segment>) -> Vec<Segment> {
        if self.is_empty() {
            return segments;
        }
        segments
            .into_iter()
            .filter(|s| !self.0.iter().any(|&(a, b)| s.start_ms >= a && s.end_ms.max(s.start_ms) <= b))
            .map(|s| Segment { start_ms: self.to_edited(s.start_ms), end_ms: self.to_edited(s.end_ms), text: s.text })
            .collect()
    }
}

/// A time on the video as it was cut by `old` → the same moment on the video cut by `new`.
pub fn remap(old: &Cuts, new: &Cuts, t: i64) -> i64 {
    new.to_edited(old.to_uncut(t))
}

/// Long silences between transcript lines, as parts the editor can offer to remove. A little
/// space is kept on both sides so speech doesn't sound clipped.
pub fn suggest_pauses(segments: &[Segment], duration_ms: i64, min_gap_ms: i64, keep_ms: i64) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let mut prev_end: Option<i64> = None;
    for s in segments {
        if let Some(end) = prev_end {
            let (a, b) = (end + keep_ms, s.start_ms - keep_ms);
            if s.start_ms - end >= min_gap_ms && b - a >= MIN_CUT_MS {
                out.push((a, b));
            }
        }
        prev_end = Some(prev_end.map_or(s.end_ms, |e| e.max(s.end_ms)));
    }
    // Trailing silence after the last line (not leading: people often start by showing something).
    if let Some(end) = prev_end {
        if duration_ms - end >= min_gap_ms + keep_ms {
            out.push((end + keep_ms, duration_ms));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(s: i64, e: i64) -> Segment {
        Segment { start_ms: s, end_ms: e, text: "x".into() }
    }

    #[test]
    fn normalizes() {
        let c = Cuts::normalized([(5000, 3000), (4000, 6000), (9000, 9050), (-10, 500), (9500, 20_000)], 10_000);
        assert_eq!(c.ranges(), &[(0, 500), (3000, 6000), (9500, 10_000)]);
        assert_eq!(c.removed_ms(), 4000);
        assert_eq!(c.kept(10_000), vec![(500, 3000), (6000, 9500)]);
        // Removing (almost) everything is refused.
        assert!(Cuts::normalized([(0, 9500)], 10_000).is_empty());
    }

    #[test]
    fn maps_times_both_ways() {
        let c = Cuts::normalized([(1000, 2000), (5000, 8000)], 10_000);
        assert_eq!(c.to_edited(500), 500);
        assert_eq!(c.to_edited(1500), 1000); // inside a cut: snaps to where it was
        assert_eq!(c.to_edited(2000), 1000);
        assert_eq!(c.to_edited(4000), 3000);
        assert_eq!(c.to_edited(9000), 5000);
        for t in [0, 999, 2000, 3000, 4999, 8000, 9999] {
            assert_eq!(c.to_uncut(c.to_edited(t)), t, "round trip {t}");
        }
        assert_eq!(c.to_uncut(1000), 2000);
        assert_eq!(c.to_uncut(3999), 4999);
        assert_eq!(c.to_uncut(4000), 8000);
        assert!(c.contains(1500) && !c.contains(2000));
    }

    #[test]
    fn remaps_between_edits() {
        let old = Cuts::normalized([(0, 2000)], 10_000);
        let new = Cuts::normalized([(5000, 6000)], 10_000);
        // 1 s into the old edit is 3 s into the recording, which the new edit leaves alone.
        assert_eq!(remap(&old, &new, 1000), 3000);
        // 6 s into the old edit is 8 s into the recording, 1 s later than the new cut.
        assert_eq!(remap(&old, &new, 6000), 7000);
        assert_eq!(remap(&Cuts::default(), &Cuts::default(), 1234), 1234);
    }

    #[test]
    fn maps_transcript() {
        let c = Cuts::normalized([(2000, 4000)], 10_000);
        let out = c.map_segments(vec![seg(0, 1500), seg(2200, 3800), seg(4500, 6000)]);
        assert_eq!(out.iter().map(|s| (s.start_ms, s.end_ms)).collect::<Vec<_>>(), vec![(0, 1500), (2500, 4000)]);
    }

    #[test]
    fn finds_pauses() {
        let segs = [seg(500, 3000), seg(3500, 6000), seg(9000, 12_000), seg(12_100, 14_000)];
        assert_eq!(suggest_pauses(&segs, 20_000, 2000, 250), vec![(6250, 8750), (14_250, 20_000)]);
        assert!(suggest_pauses(&[], 20_000, 2000, 250).is_empty());
    }
}

//! Beat Sync timing: the beat grid of a sequence (default tempo, offset, tempo regions) and the
//! layout that packs a track's clips onto it. Pure integer tick math; see `plan/beat-sync.md`.
//!
//! Every beat is computed from its absolute index on its grid (`anchor + k * beat`) in `i128`,
//! rounded to the nearest tick, then snapped to the nearest frame. Nothing accumulates, so a beat
//! ten thousand beats in is as exact as the first.
//!
//! The boundary set is, after frame snapping:
//! - default-grid beats (`offset + k * beat(bpm)`, every integer `k`) outside every region,
//! - region beats (`start + k * beat(region.bpm)`, `k >= 0`) inside their region `[start, end)`,
//! - every region start and end.
//!
//! Region membership is decided on snapped times: a default beat that snaps strictly inside a
//! snapped region is not a boundary. All times are clamped to the frame-aligned span inside
//! [`Tick::MIN`]..=[`Tick::MAX`], so no input overflows.

use filmcraft_project::{BeatSync, Bpm};
use filmcraft_time::{FrameRate, TICKS_PER_SECOND, Tick};

/// Ticks in a minute times 1000: one beat at `m` milli-BPM lasts `MINUTE_MILLI / m` ticks.
const MINUTE_MILLI: i128 = 60 * 1000 * TICKS_PER_SECOND as i128;

/// One grid of beats: `anchor + k * MINUTE_MILLI / milli_bpm` for `k >= first` (all `k` if `None`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Grid {
    anchor: i128,
    milli_bpm: i128,
    first: Option<i128>,
}

/// A tempo region with frame-snapped bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    start: Tick,
    end: Tick,
    grid: Grid,
}

/// The beat grid of one sequence: every beat boundary, frame-snapped.
#[derive(Clone, Debug)]
pub struct TempoMap {
    rate: FrameRate,
    frame: Tick,
    /// First frame boundary at or after [`Tick::MIN`].
    lo: i128,
    /// Last frame boundary at or before [`Tick::MAX`].
    hi: i128,
    default: Grid,
    /// Sorted by start, non-overlapping (snapped `end <= next start`).
    regions: Vec<Region>,
}

fn milli_bpm(bpm: Bpm) -> i128 {
    i128::from(bpm.0.clamp(Bpm::MIN.0, Bpm::MAX.0))
}

fn to_i64(v: i128) -> i64 {
    i64::try_from(v).unwrap_or(if v < 0 { i64::MIN } else { i64::MAX })
}

/// `ceil(n / d)` for `d > 0`.
fn ceil_div(n: i128, d: i128) -> i128 {
    n.saturating_neg().div_euclid(d).saturating_neg()
}

impl TempoMap {
    /// The grid of `sync` at `rate`. Invalid input is tolerated: tempos are clamped to
    /// [`Bpm::MIN`]..=[`Bpm::MAX`], regions are sorted, and empty or overlapping regions are skipped.
    pub fn new(sync: &BeatSync, rate: FrameRate) -> TempoMap {
        let rate = rate.sane();
        let hi = i128::from(rate.snap(Tick::MAX).0);
        let lo_floor = rate.snap(Tick::MIN);
        let lo = if lo_floor < Tick::MIN { rate.tick_of(rate.frame_at(Tick::MIN).saturating_add(1)) } else { lo_floor };
        let mut map = TempoMap {
            rate,
            frame: rate.frame_duration(),
            lo: i128::from(lo.0),
            hi,
            default: Grid { anchor: i128::from(sync.offset.0), milli_bpm: milli_bpm(sync.bpm), first: None },
            regions: Vec::with_capacity(sync.regions.len()),
        };
        let mut raw: Vec<_> = sync.regions.iter().filter(|r| r.start < r.end).collect();
        raw.sort_by_key(|r| (r.start, r.end));
        let mut prev_end: Option<Tick> = None;
        for r in raw {
            if prev_end.is_some_and(|e| r.start < e) {
                continue;
            }
            prev_end = Some(r.end);
            let start = map.snap(i128::from(r.start.0));
            let end = map.snap(i128::from(r.end.0));
            map.regions.push(Region { start, end, grid: Grid { anchor: i128::from(r.start.0), milli_bpm: milli_bpm(r.bpm), first: Some(0) } });
        }
        map
    }

    /// The frame rate the boundaries are snapped to.
    pub fn rate(&self) -> FrameRate {
        self.rate
    }

    /// `x` clamped to the frame-aligned bounds, then snapped to the nearest frame. Beats are first
    /// rounded to the nearest tick, so a beat within half a tick of a frame midpoint may snap to the
    /// other frame (an error of picoseconds, never cumulative).
    fn snap(&self, x: i128) -> Tick {
        self.rate.snap_nearest(Tick(to_i64(x.clamp(self.lo, self.hi))))
    }

    /// Beat `k` of `g`, exact and rounded to the nearest tick (halves up).
    fn exact(g: Grid, k: i128) -> i128 {
        let n = g.anchor.saturating_mul(g.milli_bpm).saturating_add(k.saturating_mul(MINUTE_MILLI));
        n.saturating_mul(2).saturating_add(g.milli_bpm).div_euclid(2 * g.milli_bpm)
    }

    /// The smallest snapped beat of `g` strictly after `t`, ignoring regions; `None` past the
    /// last representable frame.
    fn grid_next(&self, g: Grid, t: Tick) -> Option<Tick> {
        // A snapped value exceeds `t` exactly when the unsnapped value exceeds `thr`, the midpoint
        // between the frame boundary at or before `t` and the one after it.
        let floor = i128::from(self.rate.snap(t).0);
        let next = i128::from(self.rate.tick_of(self.rate.frame_at(t).saturating_add(1)).0);
        let thr = (floor + next).div_euclid(2);
        if thr >= self.hi {
            return None;
        }
        let k = if thr < self.lo {
            // Every beat clamps above `thr`.
            match g.first {
                Some(first) => first,
                None => return Some(Tick(to_i64(self.lo))),
            }
        } else {
            // Smallest k with round((anchor*m + k*MINUTE_MILLI) / m) > thr.
            let m = g.milli_bpm;
            let num = (2 * m).saturating_mul(thr + 1 - g.anchor).saturating_sub(m);
            let k = ceil_div(num, 2 * MINUTE_MILLI);
            g.first.map_or(k, |first| k.max(first))
        };
        Some(self.snap(Self::exact(g, k)))
    }

    /// The smallest boundary strictly after `t`, or `None` when it would lie past [`Tick::MAX`].
    pub fn checked_next_boundary(&self, t: Tick) -> Option<Tick> {
        let i = self.regions.partition_point(|r| r.start <= t);
        if let Some(r) = i.checked_sub(1).and_then(|j| self.regions.get(j)).filter(|r| t < r.end) {
            return Some(self.grid_next(r.grid, t).map_or(r.end, |b| b.min(r.end)));
        }
        let next_start = self.regions.get(i).map(|r| r.start);
        match (self.grid_next(self.default, t), next_start) {
            (Some(b), Some(s)) => Some(b.min(s)),
            (b, s) => b.or(s),
        }
    }

    /// The smallest boundary strictly after `t`. Past the last boundary inside [`Tick::MAX`]
    /// (outside any valid sequence) this falls back to `t` plus one frame, saturating.
    pub fn next_boundary(&self, t: Tick) -> Tick {
        self.checked_next_boundary(t).unwrap_or(t + self.frame)
    }

    /// Whether `t` is a boundary.
    pub fn is_boundary(&self, t: Tick) -> bool {
        t.0.checked_sub(1).is_some_and(|before| self.checked_next_boundary(Tick(before)) == Some(t))
    }

    /// Boundaries in `[from, to)`, at most `limit` of them (for drawing and snapping).
    pub fn boundaries_in(&self, from: Tick, to: Tick, limit: usize) -> Vec<Tick> {
        let mut out = Vec::new();
        if from >= to || limit == 0 {
            return out;
        }
        if self.is_boundary(from) {
            out.push(from);
        }
        let mut cur = from;
        while out.len() < limit {
            match self.checked_next_boundary(cur) {
                Some(b) if b < to => {
                    out.push(b);
                    cur = b;
                }
                _ => break,
            }
        }
        out
    }

    /// The end of an auto-sized photo starting at `start`: the next boundary when `start` is a
    /// boundary, else the second boundary after `start`; then further boundaries until the photo
    /// lasts at least one frame.
    pub fn auto_photo_end(&self, start: Tick) -> Tick {
        let first = self.next_boundary(start);
        let mut end = if self.is_boundary(start) { first } else { self.next_boundary(first) };
        while end.0.saturating_sub(start.0) < self.frame.0 {
            let next = self.next_boundary(end);
            if next <= end {
                break;
            }
            end = next;
        }
        end
    }
}

/// One clip of the laid-out track: a fixed duration (videos, other clips, photos with an
/// override) or an auto-sized photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Fixed(Tick),
    Auto,
}

/// Pack `slots` end to end from `origin`: `(start, duration)` per slot. A fixed slot keeps its
/// duration; an auto slot ends at [`TempoMap::auto_photo_end`] of its start.
pub fn layout(map: &TempoMap, origin: Tick, slots: &[Slot]) -> Vec<(Tick, Tick)> {
    let mut t = origin;
    slots
        .iter()
        .map(|s| {
            let d = match *s {
                Slot::Fixed(d) => d,
                Slot::Auto => map.auto_photo_end(t) - t,
            };
            let r = (t, d);
            t += d;
            r
        })
        .collect()
}

#[cfg(test)]
#[path = "beat_tests.rs"]
mod tests;

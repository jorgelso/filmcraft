//! Beat Sync: per-sequence settings that lay a track's clips out on a musical beat grid.
//!
//! This module holds only the saved data and its validation. The layout rules live in
//! `filmcraft_edit::beat`, and the engine applies them after every edit of a sequence whose Beat
//! Sync is enabled.

use std::collections::BTreeMap;

use super::{ClipId, Deserialize, Serialize, Tick, TrackId, bounded_time_range};

/// A tempo in thousandths of a beat per minute (`Bpm(120_000)` = 120 BPM), so fractional tempos
/// stay exact integers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Bpm(pub u32);

impl Bpm {
    /// The slowest tempo accepted (1 BPM).
    pub const MIN: Bpm = Bpm(1_000);
    /// The fastest tempo accepted (2000 BPM). A beat shorter than a frame still lays out: each
    /// photo is held for at least one frame.
    pub const MAX: Bpm = Bpm(2_000_000);
    /// The tempo a new Beat Sync starts with.
    pub const DEFAULT: Bpm = Bpm(120_000);

    /// `bpm` beats per minute, rounded to the nearest thousandth; `None` outside [`Bpm::MIN`]..=[`Bpm::MAX`]
    /// or not finite.
    pub fn from_f64(bpm: f64) -> Option<Bpm> {
        if !bpm.is_finite() {
            return None;
        }
        let milli = (bpm * 1000.0).round();
        if milli < f64::from(Self::MIN.0) || milli > f64::from(Self::MAX.0) {
            return None;
        }
        Some(Bpm(milli as u32))
    }
    pub fn as_f64(self) -> f64 {
        f64::from(self.0) / 1000.0
    }
    pub fn is_valid(self) -> bool {
        (Self::MIN..=Self::MAX).contains(&self)
    }
}

impl Default for Bpm {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Identifies a tempo region within its sequence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TempoRegionId(pub u64);

/// A stretch of the timeline, `[start, end)` in sequence ticks, with its own tempo. Regions are
/// anchored to absolute times (moments in the music), not to clips: edits never move them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempoRegion {
    pub id: TempoRegionId,
    pub start: Tick,
    pub end: Tick,
    pub bpm: Bpm,
}

/// Beat Sync settings of one sequence. `enabled == false` keeps the settings (and the current
/// arrangement) without relaying anything out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BeatSync {
    pub enabled: bool,
    /// The default tempo, used outside every tempo region.
    pub bpm: Bpm,
    /// Time of a beat of the default grid (the first beat of the music). The laid-out clips start
    /// here.
    pub offset: Tick,
    /// The track whose clips Beat Sync lays out. `None` = the first video track.
    pub track: Option<TrackId>,
    /// Tempo regions, sorted by start and never overlapping.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<TempoRegion>,
    /// Photos the user gave an explicit duration: kept as they are through every relayout.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<ClipId, Tick>,
}

impl Default for BeatSync {
    fn default() -> Self {
        Self { enabled: false, bpm: Bpm::DEFAULT, offset: Tick::ZERO, track: None, regions: Vec::new(), overrides: BTreeMap::new() }
    }
}

impl BeatSync {
    /// The bounds a loaded or edited Beat Sync must respect: valid tempos, bounded times, positive
    /// durations, and regions sorted without overlaps.
    pub fn check(&self) -> Result<(), String> {
        if !self.bpm.is_valid() {
            return Err("Beat Sync tempo is outside 1 to 2000 BPM".into());
        }
        if !bounded_time_range(self.offset, Tick::ZERO) {
            return Err("Beat Sync offset is outside supported time bounds".into());
        }
        let mut prev_end: Option<Tick> = None;
        for r in &self.regions {
            if !r.bpm.is_valid() {
                return Err("a tempo region's tempo is outside 1 to 2000 BPM".into());
            }
            if r.end <= r.start || !bounded_time_range(r.start, r.end - r.start) {
                return Err("a tempo region has no length or is outside supported time bounds".into());
            }
            if prev_end.is_some_and(|e| r.start < e) {
                return Err("tempo regions overlap or are out of order".into());
            }
            prev_end = Some(r.end);
        }
        if self.overrides.values().any(|d| d.0 <= 0 || !bounded_time_range(Tick::ZERO, *d)) {
            return Err("a Beat Sync photo duration is not positive or is out of bounds".into());
        }
        Ok(())
    }

    /// The region covering `t`, if any.
    pub fn region_at(&self, t: Tick) -> Option<&TempoRegion> {
        let i = self.regions.partition_point(|r| r.start <= t);
        i.checked_sub(1).map(|i| &self.regions[i]).filter(|r| t < r.end)
    }

    pub fn region(&self, id: TempoRegionId) -> Option<&TempoRegion> {
        self.regions.iter().find(|r| r.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Project, SequenceSettings};

    fn region(id: u64, start: i64, end: i64) -> TempoRegion {
        TempoRegion { id: TempoRegionId(id), start: Tick(start), end: Tick(end), bpm: Bpm(240_000) }
    }

    #[test]
    fn beat_sync_survives_a_save_and_old_files_load_without_it() {
        let mut p = Project::new("x");
        let id = p.new_sequence("s", SequenceSettings::default(), 1, 1, None);
        let track = p.sequence(id).and_then(|s| s.video_tracks.first()).map(|t| t.id);
        let plain = serde_json::to_string(&p).unwrap();
        assert!(!plain.contains("beatSync") && !plain.contains("beat_sync"), "an unused Beat Sync adds nothing to the file");

        let mut sync = BeatSync { enabled: true, bpm: Bpm(153_500), offset: Tick(1234), track, ..BeatSync::default() };
        sync.regions.push(region(900, 10, 20));
        sync.overrides.insert(ClipId(42), Tick(777));
        p.sequence_mut(id).unwrap().beat_sync = Some(sync.clone());
        let back: Project = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.sequence(id).unwrap().beat_sync.as_ref(), Some(&sync));

        let old: Project = serde_json::from_str(&plain).unwrap();
        assert!(old.sequence(id).unwrap().beat_sync.is_none());
    }

    #[test]
    fn overlapping_or_empty_regions_and_bad_tempos_are_rejected() {
        let ok = BeatSync { regions: vec![region(1, 0, 10), region(2, 10, 20)], ..BeatSync::default() };
        assert!(ok.check().is_ok(), "regions may touch");
        let overlap = BeatSync { regions: vec![region(1, 0, 11), region(2, 10, 20)], ..BeatSync::default() };
        assert!(overlap.check().is_err());
        let empty = BeatSync { regions: vec![region(1, 5, 5)], ..BeatSync::default() };
        assert!(empty.check().is_err());
        let slow = BeatSync { bpm: Bpm(999), ..BeatSync::default() };
        assert!(slow.check().is_err());
        assert!(Bpm::from_f64(f64::NAN).is_none() && Bpm::from_f64(2000.5).is_none());
        assert_eq!(Bpm::from_f64(127.5), Some(Bpm(127_500)));
    }

    #[test]
    fn copied_sequences_get_fresh_region_ids_and_overrides_follow_their_clips() {
        let mut p = Project::new("x");
        let id = p.new_sequence("s", SequenceSettings::default(), 1, 0, None);
        let seq = p.sequence_mut(id).unwrap();
        let track = seq.video_tracks[0].id;
        let clip = ClipId(5000);
        let item = serde_json::json!({
            "id": clip.0, "item": 1, "name": "photo", "label": crate::Label::Violet, "start": 0, "duration": 100,
            "source_in": 0, "speed": 1.0, "enabled": true, "effects": []
        });
        seq.video_tracks[0].items.push(serde_json::from_value(item).unwrap());
        let mut sync = BeatSync { track: Some(track), regions: vec![region(4000, 0, 10)], ..BeatSync::default() };
        sync.overrides.insert(clip, Tick(100));
        seq.beat_sync = Some(sync);
        let mut copy = seq.clone();
        let mut n = 10_000;
        copy.reassign_ids(&mut || {
            n += 1;
            n
        });
        let b = copy.beat_sync.as_ref().unwrap();
        let new_clip = copy.video_tracks[0].items[0].id;
        assert_ne!(new_clip, clip);
        assert_eq!(b.track, Some(copy.video_tracks[0].id));
        assert_ne!(b.regions[0].id, TempoRegionId(4000));
        assert_eq!(b.overrides.keys().copied().collect::<Vec<_>>(), vec![new_clip]);
    }
}

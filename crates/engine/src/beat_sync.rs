//! Beat Sync: lay the clips of one video track out on a musical beat grid (`plan/beat-sync.md`).
//!
//! | Id | Menu | Notes |
//! |---|---|---|
//! | `beatSync.enable` | Sequence ▸ Beat Sync ▸ Beat Sync | toggle (`on` sets it); turning it on lays the track out at once |
//! | `beatSync.setBpm` | Sequence ▸ Beat Sync ▸ Tempo… | the default tempo |
//! | `beatSync.setOffset` | Sequence ▸ Beat Sync ▸ Set First Beat at Playhead | where the laid-out clips start |
//! | `beatSync.setTrack` | | which video track is laid out |
//! | `beatSync.populate` | Sequence ▸ Beat Sync ▸ Add Selected Items to Beat Sync Track | project items (or the Project panel selection) onto the Beat Sync track, one undo step |
//! | `beatSync.addRegion` / `editRegion` / `deleteRegion` | Sequence ▸ Beat Sync ▸ Add Tempo Region… | stretches with their own tempo |
//! | `beatSync.setPhotoDuration` / `resetPhotoDuration` | Sequence ▸ Beat Sync | a photo's own duration, kept through relayouts |
//! | `beatSync.inspect` | | settings, regions, overrides and beat boundaries |
//!
//! The commands only change the settings (and, for `populate`, add clips). Every edit of a
//! sequence whose Beat Sync is on passes through [`relayout`] (from [`Session::edit`]): the clips of
//! the Beat Sync track are packed end to end from the offset, photos sized to the beat grid by
//! `filmcraft_edit::beat`. While Beat Sync is on, edits ripple only the Beat Sync track
//! (`Sequence::ripple_rule`): no other track ripples through its sync lock, and the linked
//! partners of its clips follow them, so music on other tracks never moves. Edits that cut a time
//! range across tracks (Lift, Extract) are refused ([`refuse_range_cut`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use filmcraft_edit::beat::{Slot, TempoMap, layout};
use filmcraft_project::{BeatSync, Bpm, ClipId, ItemId, ItemKind, Project, Sequence, TempoRegion, TempoRegionId, TrackId, TrackItem, TrackKind};
use filmcraft_time::{Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, f64_p, has_seq, sequence_time_p, target_clips_p, tick_or_time_p, u64_p};
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

const MENU: &[&str] = &["Sequence", "Beat Sync"];
/// Most items one `beatSync.populate` takes: a larger list is refused, not cut.
const MAX_POPULATE: usize = 50_000;
/// Most boundaries one `beatSync.inspect` lists.
const MAX_BOUNDARIES: usize = 10_000;

fn spec(id: &'static str, label: &'static str, menu: &'static [&'static str], params: &'static str, enabled: Enabled, run: Run) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut: None, params, enabled, run, journal: true, named: crate::commands::NamedKeys::NONE }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        spec("beatSync.enable", "Beat Sync", MENU, r#"{"on":bool?}"#, has_seq, enable),
        spec("beatSync.setBpm", "Tempo…", MENU, r#"{"bpm":f64 (1 to 2000)}"#, has_seq, set_bpm),
        spec(
            "beatSync.setOffset",
            "Set First Beat at Playhead",
            MENU,
            r#"{"time":ticks|"frame":n|"seconds":f|"timecode":str? (default: playhead)}"#,
            has_seq,
            set_offset,
        ),
        spec("beatSync.setTrack", "Beat Sync Track", &[], r#"{"track":n (0-based video track index)}"#, has_seq, set_track),
        spec(
            "beatSync.populate",
            "Add Selected Items to Beat Sync Track",
            MENU,
            r#"{"items":[id]? (default: the Project panel selection, in selection order),"at":n? (clip index; default: the end),"audio":bool=true}"#,
            can_populate,
            populate,
        ),
        spec(
            "beatSync.addRegion",
            "Add Tempo Region…",
            MENU,
            r#"{"start":ticks|{"seconds":f}|{"frame":n}|{"timecode":str},"end":ticks|{…},"bpm":f64}"#,
            has_seq,
            add_region,
        ),
        spec("beatSync.editRegion", "Edit Tempo Region", &[], r#"{"id":n,"start":ticks|{…}?,"end":ticks|{…}?,"bpm":f64?}"#, has_seq, edit_region),
        spec("beatSync.deleteRegion", "Delete Tempo Region", &[], r#"{"id":n}"#, has_seq, delete_region),
        spec(
            "beatSync.setPhotoDuration",
            "Photo Beat Duration…",
            MENU,
            r#"{"clips":[id]? (default: selection),"duration":ticks|{"seconds":f}|{"frame":n}}"#,
            has_targets,
            set_photo_duration,
        ),
        spec("beatSync.resetPhotoDuration", "Reset Beat Duration", MENU, r#"{"clips":[id]? (default: selection)}"#, has_targets, reset_photo_duration),
        CommandSpec {
            id: "beatSync.inspect",
            label: "Inspect Beat Sync",
            menu: &[],
            shortcut: None,
            params: r#"{"item":id? (sequence; default: active),"from":ticks|{…}?,"to":ticks|{…}?,"limit":n=1000}"#,
            enabled: crate::commands::always,
            run: inspect,
            journal: false,
            named: crate::commands::NamedKeys::NONE,
        },
    ]
}

/// Project items with a picture, which `populate` can put on the Beat Sync track.
fn has_picture(s: &Session, id: ItemId) -> bool {
    s.project.item(id).is_some_and(|it| it.has_video() && !matches!(it.kind, ItemKind::Script(_)))
}

fn can_populate(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if !settings(s).is_some_and(|b| b.enabled) {
        return Err("Beat Sync is off in this sequence".into());
    }
    if !s.state.project_selection.iter().any(|i| has_picture(s, *i)) {
        return Err("select photos or videos in the Project panel".into());
    }
    Ok(())
}

/// The clip `c` is on the Beat Sync track of `q`, and Beat Sync is on.
pub(crate) fn on_beat_track(q: &Sequence, c: ClipId) -> bool {
    q.beat_sync_track().and_then(|b| q.track(b)).is_some_and(|t| t.item(c).is_some())
}

fn has_targets(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if s.state.selection.is_empty() { Err("no clips selected".into()) } else { Ok(()) }
}

// ---------- the layout ----------

/// The video track `sync` lays out in `seq`: its index among the video tracks. `None` when the
/// sequence has no video track, or the track it names is gone.
pub(crate) fn beat_track(seq: &Sequence, sync: &BeatSync) -> Option<usize> {
    match sync.track {
        Some(id) => seq.video_tracks.iter().position(|t| t.id == id),
        None => (!seq.video_tracks.is_empty()).then_some(0),
    }
}

/// Beat Sync is on in `seq` and it has a track to lay out.
fn active(seq: &Sequence) -> Option<(&BeatSync, usize)> {
    let sync = seq.beat_sync.as_ref().filter(|b| b.enabled)?;
    Some((sync, beat_track(seq, sync)?))
}

fn is_photo(p: &Project, item: ItemId) -> bool {
    matches!(p.item(item).map(|i| &i.kind), Some(ItemKind::Media(m)) if matches!(m.info.kind, filmcraft_media::MediaKind::Still))
}

/// Lift, Extract, Close Gap and the other edits that cut or close a time range across tracks are
/// refused while Beat Sync is on: they would cut or move the music on other tracks, or leave the
/// partners of the clips they cut behind.
pub(crate) fn refuse_range_cut(q: &Sequence, what: &str) -> Result<()> {
    if q.beat_sync_track().is_some() {
        return Err(EngineError::Other(format!(
            "{what} is not available while Beat Sync is on: it would cut or move the music on other tracks. Select the clips on the Beat Sync track and delete them instead"
        )));
    }
    Ok(())
}

/// Lay out every sequence of `new` with Beat Sync on that the edit from `old` changed (rules 5 to
/// 7): detect photo durations the edit changed (overrides), rejoin a photo an insert cut in two,
/// drop overrides of clips that left the track, pack the track from the offset, move linked clips
/// and transitions along, and check the result. Running it again on its own output changes
/// nothing.
pub(crate) fn relayout(old: &Project, new: &mut Project) -> Result<()> {
    let mut todo = Vec::new();
    for (id, it) in &new.items {
        let ItemKind::Sequence(q) = &it.kind else { continue };
        if !q.beat_sync.as_ref().is_some_and(|b| b.enabled) {
            continue;
        }
        if matches!(old.items.get(id).map(|o| &o.kind), Some(ItemKind::Sequence(o)) if Arc::ptr_eq(o, q)) {
            continue;
        }
        let Some((_, beat)) = active(q) else { continue };
        let photos: HashSet<ItemId> = q.video_tracks[beat].items.iter().map(|i| i.item).filter(|i| is_photo(new, *i)).collect();
        todo.push((*id, photos));
    }
    for (id, photos) in todo {
        let before = old.sequence(id);
        let Some(q) = new.sequence_mut(id) else { continue };
        lay_out(before, q, &photos)?;
        if q.check().is_err() && before.is_none_or(|b| b.check().is_ok()) {
            return Err(EngineError::Other(format!("Beat Sync could not lay out the sequence: {}", why_invalid(before, q))));
        }
    }
    Ok(())
}

/// What makes the laid-out `q` invalid, in words: the clips that would overlap, by name, and the
/// track they are on.
fn why_invalid(before: Option<&Sequence>, q: &Sequence) -> String {
    let is_new = |c: ClipId| before.is_none_or(|b| b.find_item(c).is_none());
    for t in q.all_tracks() {
        if let Some(w) = t.items.windows(2).find(|w| w[0].end() > w[1].start) {
            let label = filmcraft_edit::track_label(q, t.id);
            let mut msg = format!("“{}” would overlap “{}” on {label}", w[0].name, w[1].name);
            if t.kind == TrackKind::Audio && (is_new(w[0].id) || is_new(w[1].id)) {
                msg.push_str(": put the new sound on a free audio track, or leave it out");
            } else if t.kind == TrackKind::Audio {
                msg.push_str(": move the clip in the way to another track, or unlink the sound from its picture");
            }
            return msg;
        }
    }
    match q.check() {
        Err(e) => e,
        Ok(()) => "unknown".into(),
    }
}

/// Before/after positions of a clip that the layout moved or resized.
#[derive(Clone, Copy)]
struct Moved {
    start: Tick,
    end: Tick,
    new_start: Tick,
    new_end: Tick,
}

fn locked_error(q: &Sequence, track: TrackId) -> EngineError {
    EngineError::Other(format!("Beat Sync would move clips on the locked track {}: unlock it first", filmcraft_edit::track_label(q, track)))
}

/// Rule 7 for photos the edit cut in two: `(index of the photo, index of its new right piece,
/// the photo's duration before the edit)` per cut, indices into `track.items`. A cut whose
/// pieces stay side by side is a razor (both pieces keep their lengths); one with other clips put
/// between the pieces is an insert into the photo, which is rejoined (the right piece goes, the
/// photo gets its length back) with the inserted clips after it.
fn split_photos(track: &filmcraft_project::Track, was: &HashMap<ClipId, (Tick, Tick, Tick)>, photos: &HashSet<ItemId>) -> Vec<(usize, usize, Tick)> {
    let mut out = Vec::new();
    let mut taken: HashSet<usize> = HashSet::new();
    for (k, p) in track.items.iter().enumerate() {
        let Some(&(_, d, _)) = was.get(&p.id) else { continue };
        if !photos.contains(&p.item) || p.duration >= d {
            continue;
        }
        let candidates: Vec<(usize, &TrackItem)> = track
            .items
            .iter()
            .enumerate()
            .skip(k + 1)
            .filter(|(j, n)| !taken.contains(j) && !was.contains_key(&n.id) && n.item == p.item && n.duration + p.duration == d)
            .collect();
        // the photo's own item inserted into it is a candidate too: the right piece is the one whose
        // media continues the photo's
        let continues = p.source_in + Tick((p.duration.0 as f64 * p.speed.abs()).round() as i64);
        let piece = candidates.iter().find(|(_, n)| n.source_in == continues).or(candidates.first()).copied();
        if let Some((j, _)) = piece {
            taken.insert(j);
            out.push((k, j, d));
        }
    }
    out
}

fn lay_out(before: Option<&Sequence>, q: &mut Sequence, photos: &HashSet<ItemId>) -> Result<()> {
    let Some((sync, beat)) = active(q) else { return Ok(()) };
    let mut sync = sync.clone();
    let rate = q.settings.frame_rate;
    let beat_id = q.video_tracks[beat].id;
    let beat_locked = q.video_tracks[beat].locked;
    // (start, duration, source In) before the edit, of the clips that were on the Beat Sync track
    let was: HashMap<ClipId, (Tick, Tick, Tick)> =
        before.and_then(|b| b.track(beat_id)).map(|t| t.items.iter().map(|i| (i.id, (i.start, i.duration, i.source_in))).collect()).unwrap_or_default();
    let track = &mut q.video_tracks[beat];
    track.items.sort_by_key(|i| i.start);
    let mut settled: HashSet<ClipId> = HashSet::new();
    let mut dropped: HashSet<ClipId> = HashSet::new();
    for (k, j, d) in split_photos(track, &was, photos) {
        let (p, n) = (track.items[k].id, track.items[j].id);
        if j == k + 1 && track.items[k].end() == track.items[j].start {
            // a razor: both pieces keep their lengths
            sync.overrides.insert(p, track.items[k].duration);
            sync.overrides.insert(n, track.items[j].duration);
        } else {
            // an insert into the photo: rejoin it
            track.items[k].duration = d;
            dropped.insert(n);
        }
        settled.insert(p);
    }
    if !dropped.is_empty() {
        track.items.retain(|i| !dropped.contains(&i.id));
    }
    // rule 7: a photo the edit resized keeps its new duration
    for i in track.items.iter().filter(|i| photos.contains(&i.item) && !settled.contains(&i.id)) {
        if let Some(&(_, d, _)) = was.get(&i.id)
            && d != i.duration
        {
            sync.overrides.insert(i.id, i.duration);
        }
    }
    let on_track: HashSet<ClipId> = track.items.iter().filter(|i| photos.contains(&i.item)).map(|i| i.id).collect();
    sync.overrides.retain(|c, _| on_track.contains(c));
    let slots: Vec<Slot> = track
        .items
        .iter()
        .map(|i| match sync.overrides.get(&i.id) {
            Some(&d) => Slot::Fixed(d),
            None if photos.contains(&i.item) => Slot::Auto,
            None => Slot::Fixed(i.duration),
        })
        .collect();
    let map = TempoMap::new(&sync, rate);
    let placed = layout(&map, sync.offset, &slots);
    if placed.len() != track.items.len() {
        return Err(EngineError::Other("Beat Sync could not lay out the track".into()));
    }
    let mut moved: HashMap<ClipId, Moved> = HashMap::new();
    // per link group on the track: (start before the edit when the edit kept its media where it
    // was, start after the edit, laid-out start)
    let mut links: HashMap<u64, (Option<Tick>, Tick, Tick)> = HashMap::new();
    for (i, (start, dur)) in track.items.iter_mut().zip(placed) {
        if dur <= Tick::ZERO {
            return Err(EngineError::Other(format!("Beat Sync would give “{}” no duration", i.name)));
        }
        if let Some(l) = i.link {
            let same_media = |w: &&(Tick, Tick, Tick)| w.2 == i.source_in;
            links.entry(l).or_insert((was.get(&i.id).filter(same_media).map(|w| w.0), i.start, start));
        }
        if i.start == start && i.duration == dur {
            continue;
        }
        moved.insert(i.id, Moved { start: i.start, end: i.end(), new_start: start, new_end: start + dur });
        i.start = start;
        i.duration = dur;
    }
    if !moved.is_empty() || !dropped.is_empty() {
        follow(track, &moved);
    }
    if beat_locked && (!moved.is_empty() || !dropped.is_empty()) {
        return Err(locked_error(q, beat_id));
    }
    q.beat_sync = Some(sync);
    if links.is_empty() {
        return Ok(());
    }
    // where the linked clips on other tracks were before the edit
    let partners_were: HashMap<ClipId, Tick> = before
        .map(|b| {
            b.all_tracks()
                .filter(|t| t.id != beat_id)
                .flat_map(|t| &t.items)
                .filter(|i| i.link.is_some_and(|l| links.contains_key(&l)))
                .map(|i| (i.id, i.start))
                .collect()
        })
        .unwrap_or_default();
    // rule 6: linked clips on other tracks stay in step with their clip. One the edit left where it
    // was keeps its offset from the clip from before the edit, when the clip still starts on the
    // same media (it only moved); otherwise (the partner moved with its clip, or the edit moved the
    // clip's In point and so its media) it moves as far as the layout moved its clip.
    let mut locked: Option<TrackId> = None;
    for t in q.all_tracks_mut().filter(|t| t.id != beat_id) {
        let mut shifted: HashMap<ClipId, Moved> = HashMap::new();
        for i in &mut t.items {
            let Some(&(clip_was, clip_edited, clip_laid)) = i.link.and_then(|l| links.get(&l)) else { continue };
            let target = match (partners_were.get(&i.id), clip_was) {
                (Some(&w), Some(cw)) if w == i.start => clip_laid + (w - cw),
                _ => i.start + (clip_laid - clip_edited),
            };
            if target != i.start {
                if t.locked {
                    locked = Some(t.id);
                    break;
                }
                let d = target - i.start;
                shifted.insert(i.id, Moved { start: i.start, end: i.end(), new_start: target, new_end: i.end() + d });
                i.start = target;
            }
        }
        if locked.is_some() {
            break;
        }
        if !shifted.is_empty() {
            t.items.sort_by_key(|i| i.start);
            follow(t, &shifted);
        }
    }
    if let Some(t) = locked {
        return Err(locked_error(q, t));
    }
    Ok(())
}

/// Transitions follow the clips the layout moved: with the incoming clip, else with the end of the
/// outgoing one, kept within their clips. Transitions left without adjacent clips go away.
fn follow(track: &mut filmcraft_project::Track, moved: &HashMap<ClipId, Moved>) {
    let spans: HashMap<ClipId, (Tick, Tick)> = track.items.iter().map(|i| (i.id, (i.start, i.end()))).collect();
    for tr in &mut track.transitions {
        let d = match (tr.from.and_then(|c| moved.get(&c)), tr.to.and_then(|c| moved.get(&c))) {
            (_, Some(m)) => m.new_start - m.start,
            (Some(m), None) => m.new_end - m.end,
            (None, None) => continue,
        };
        tr.start += d;
        let lo = tr.from.or(tr.to).and_then(|c| spans.get(&c)).map(|s| s.0);
        let hi = tr.to.or(tr.from).and_then(|c| spans.get(&c)).map(|s| s.1);
        if let (Some(lo), Some(hi)) = (lo, hi)
            && lo < hi
        {
            tr.duration = tr.duration.min(hi - lo);
            tr.start = tr.start.clamp(lo, hi - tr.duration);
        }
    }
    filmcraft_edit::remove_orphan_transitions(track);
}

// ---------- commands ----------

/// Change the Beat Sync settings of the active sequence (created, off, on first use) as one undo
/// step. The settings are checked whether or not Beat Sync is on.
fn edit_settings<R>(s: &mut Session, cmd: &'static str, label: &str, f: impl FnOnce(&mut BeatSync, &Sequence) -> Result<R>) -> Result<R> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    s.edit(label, move |p, _| {
        let q = p.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        let mut sync = q.beat_sync.clone().unwrap_or_default();
        let r = f(&mut sync, q)?;
        sync.check().map_err(|e| bad(cmd, e))?;
        q.beat_sync = Some(sync);
        Ok(r)
    })
}

fn settings(s: &Session) -> Option<&BeatSync> {
    s.active_sequence().and_then(|q| q.beat_sync.as_ref())
}

fn require_on(s: &Session, cmd: &str) -> Result<()> {
    if settings(s).is_some_and(|b| b.enabled) { Ok(()) } else { Err(bad(cmd, "Beat Sync is off in this sequence: turn it on first (beatSync.enable)")) }
}

fn enable(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.enable";
    let on = match p.get("on") {
        None | Some(Value::Null) => !settings(s).is_some_and(|b| b.enabled),
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad(CMD, "`on` must be true or false")),
    };
    let label = if on { "Turn On Beat Sync" } else { "Turn Off Beat Sync" };
    edit_settings(s, CMD, label, |b, q| {
        if on && beat_track(q, b).is_none() {
            return Err(bad(CMD, "the sequence has no video track to lay out (add one, or pick one with beatSync.setTrack)"));
        }
        b.enabled = on;
        Ok(())
    })?;
    Ok(json!({"enabled": on}))
}

fn set_bpm(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.setBpm";
    let v = f64_p(p, "bpm").ok_or_else(|| bad(CMD, "need `bpm` (beats per minute, 1 to 2000)"))?;
    let bpm = Bpm::from_f64(v).ok_or_else(|| bad(CMD, format!("`bpm` must be between 1 and 2000, got {v}")))?;
    edit_settings(s, CMD, "Beat Sync Tempo", |b, _| {
        b.bpm = bpm;
        Ok(())
    })?;
    Ok(json!({"bpm": bpm.as_f64()}))
}

fn set_offset(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.setOffset";
    let t = sequence_time_p(s, p, "", CMD)?.unwrap_or(s.playhead());
    edit_settings(s, CMD, "Beat Sync First Beat", |b, _| {
        b.offset = t;
        Ok(())
    })?;
    Ok(json!({"offset": t.0}))
}

fn set_track(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.setTrack";
    let k = p.get("track").and_then(Value::as_u64).ok_or_else(|| bad(CMD, "need `track`: the 0-based index of a video track"))?;
    edit_settings(s, CMD, "Beat Sync Track", |b, q| {
        let t = usize::try_from(k)
            .ok()
            .and_then(|k| q.video_tracks.get(k))
            .ok_or_else(|| bad(CMD, format!("no video track {k} (the sequence has {})", q.video_tracks.len())))?;
        b.track = Some(t.id);
        Ok(())
    })?;
    Ok(json!({"track": k}))
}

/// `start` / `end` of a region command: ticks or a time object, never negative.
fn region_time(s: &Session, p: &Value, key: &str, cmd: &str) -> Result<Option<Tick>> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let t = tick_or_time_p(p, key, q.settings.frame_rate, q.settings.drop_frame, cmd)?;
    if t.is_some_and(|t| t < Tick::ZERO) {
        return Err(bad(cmd, format!("`{key}` must not be negative")));
    }
    Ok(t)
}

fn bpm_p(p: &Value, cmd: &str) -> Result<Option<Bpm>> {
    match p.get("bpm") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let f = v.as_f64().ok_or_else(|| bad(cmd, "`bpm` must be a number"))?;
            Bpm::from_f64(f).map(Some).ok_or_else(|| bad(cmd, format!("`bpm` must be between 1 and 2000, got {f}")))
        }
    }
}

/// Put `r` among `regions` (replacing the one with its id), refusing an empty or overlapping one.
fn place_region(regions: &mut Vec<TempoRegion>, r: TempoRegion, cmd: &str) -> Result<()> {
    if r.end <= r.start {
        return Err(bad(cmd, "a tempo region must end after it starts"));
    }
    if let Some(o) = regions.iter().find(|o| o.id != r.id && o.start < r.end && r.start < o.end) {
        return Err(bad(cmd, format!("the tempo region would overlap tempo region {} (regions may touch but not overlap)", o.id.0)));
    }
    regions.retain(|o| o.id != r.id);
    regions.push(r);
    regions.sort_by_key(|o| o.start);
    Ok(())
}

fn add_region(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.addRegion";
    let start = region_time(s, p, "start", CMD)?.ok_or_else(|| bad(CMD, "need `start`"))?;
    let end = region_time(s, p, "end", CMD)?.ok_or_else(|| bad(CMD, "need `end`"))?;
    let bpm = bpm_p(p, CMD)?.ok_or_else(|| bad(CMD, "need `bpm`"))?;
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let id = s.edit("Add Tempo Region", move |pr, _| {
        let id = TempoRegionId(pr.alloc_id());
        let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        let mut sync = q.beat_sync.clone().unwrap_or_default();
        place_region(&mut sync.regions, TempoRegion { id, start, end, bpm }, CMD)?;
        sync.check().map_err(|e| bad(CMD, e))?;
        q.beat_sync = Some(sync);
        Ok(id)
    })?;
    Ok(json!({"id": id.0}))
}

fn region_id_p(s: &Session, p: &Value, cmd: &str) -> Result<TempoRegionId> {
    let id = TempoRegionId(u64_p(p, "id").ok_or_else(|| bad(cmd, "need `id` (a tempo region id from beatSync.inspect)"))?);
    if settings(s).and_then(|b| b.region(id)).is_none() {
        return Err(bad(cmd, format!("no tempo region {} in the active sequence", id.0)));
    }
    Ok(id)
}

fn edit_region(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.editRegion";
    let id = region_id_p(s, p, CMD)?;
    let start = region_time(s, p, "start", CMD)?;
    let end = region_time(s, p, "end", CMD)?;
    let bpm = bpm_p(p, CMD)?;
    edit_settings(s, CMD, "Edit Tempo Region", |b, _| {
        let mut r = *b.region(id).ok_or_else(|| bad(CMD, format!("no tempo region {}", id.0)))?;
        r.start = start.unwrap_or(r.start);
        r.end = end.unwrap_or(r.end);
        r.bpm = bpm.unwrap_or(r.bpm);
        place_region(&mut b.regions, r, CMD)
    })?;
    Ok(Value::Null)
}

fn delete_region(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.deleteRegion";
    let id = region_id_p(s, p, CMD)?;
    edit_settings(s, CMD, "Delete Tempo Region", |b, _| {
        b.regions.retain(|r| r.id != id);
        Ok(())
    })?;
    Ok(Value::Null)
}

/// The photos `p` names (or the selection), all of them photos on the Beat Sync track.
fn photo_targets(s: &Session, p: &Value, cmd: &str) -> Result<Vec<ClipId>> {
    require_on(s, cmd)?;
    let clips = target_clips_p(s, p, cmd)?.unwrap_or_else(|| s.state.selection.clone());
    if clips.is_empty() {
        return Err(bad(cmd, "name the photos with `clips`, or select them"));
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let track = settings(s).and_then(|b| beat_track(q, b)).map(|k| &q.video_tracks[k]).ok_or_else(|| bad(cmd, "the Beat Sync track is gone"))?;
    for c in &clips {
        if !track.item(*c).is_some_and(|i| is_photo(&s.project, i.item)) {
            return Err(bad(cmd, format!("clip {} is not a photo on the Beat Sync track", c.0)));
        }
    }
    Ok(clips)
}

fn set_photo_duration(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.setPhotoDuration";
    let clips = photo_targets(s, p, CMD)?;
    let rate = s.sequence_rate();
    let df = s.active_sequence().is_some_and(|q| q.settings.drop_frame);
    let d = tick_or_time_p(p, "duration", rate, df, CMD)?.ok_or_else(|| bad(CMD, "need `duration`"))?;
    if d <= Tick::ZERO {
        return Err(bad(CMD, "`duration` must be positive"));
    }
    // whole frames, at least one
    let d = rate.snap_nearest(d).max(rate.frame_duration());
    edit_settings(s, CMD, "Photo Beat Duration", |b, _| {
        for c in &clips {
            b.overrides.insert(*c, d);
        }
        Ok(())
    })?;
    Ok(json!({"duration": d.0, "clips": clips.iter().map(|c| c.0).collect::<Vec<_>>()}))
}

fn reset_photo_duration(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.resetPhotoDuration";
    let clips = photo_targets(s, p, CMD)?;
    edit_settings(s, CMD, "Reset Beat Duration", |b, _| {
        for c in &clips {
            b.overrides.remove(c);
        }
        Ok(())
    })?;
    Ok(json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>()}))
}

/// One item's clips for `populate`: the picture and, linked to it, its sound.
struct NewClips {
    video: TrackItem,
    audio: Vec<(TrackId, TrackItem)>,
}

fn populate(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.populate";
    require_on(s, CMD)?;
    // the Project panel selection, without what has no picture (bins, sounds, scripts)
    let (ids, skipped) = match p.get("items") {
        None | Some(Value::Null) => {
            let (ids, rest): (Vec<ItemId>, Vec<ItemId>) = s.state.project_selection.iter().partition(|i| has_picture(s, **i));
            if ids.is_empty() {
                return Err(bad(CMD, "select photos or videos in the Project panel (or name them with `items`)"));
            }
            (ids, rest.len())
        }
        Some(v) => {
            let list = v.as_array().ok_or_else(|| bad(CMD, "`items` must be a list of project item ids"))?;
            let ids: Vec<ItemId> =
                list.iter().map(|v| v.as_u64().map(ItemId).ok_or_else(|| bad(CMD, "`items` must be a list of project item ids"))).collect::<Result<_>>()?;
            (ids, 0)
        }
    };
    if ids.is_empty() || ids.len() > MAX_POPULATE {
        return Err(bad(CMD, format!("`items` needs 1 to {MAX_POPULATE} item ids")));
    }
    let with_audio = match p.get("audio") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad(CMD, "`audio` must be true or false")),
    };
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let beat = settings(s).and_then(|b| beat_track(q, b)).ok_or_else(|| bad(CMD, "the Beat Sync track is gone: pick one with beatSync.setTrack"))?;
    let beat_id = q.video_tracks[beat].id;
    if q.video_tracks[beat].locked {
        return Err(bad(CMD, "the Beat Sync track is locked"));
    }
    let len = q.video_tracks[beat].items.len();
    let at = match p.get("at") {
        None | Some(Value::Null) => len,
        Some(v) => v
            .as_u64()
            .and_then(|k| usize::try_from(k).ok())
            .filter(|k| *k <= len)
            .ok_or_else(|| bad(CMD, format!("`at` must be a clip index from 0 to {len}")))?,
    };
    for id in &ids {
        let it = s.project.item(*id).ok_or_else(|| bad(CMD, format!("no project item {}", id.0)))?;
        if !it.has_video() || matches!(it.kind, ItemKind::Script(_)) {
            return Err(bad(CMD, format!("“{}” has no picture to put on the Beat Sync track", it.name)));
        }
    }
    let adest = s.targeting().audio_dest.filter(|_| with_audio);
    let rate = s.sequence_rate();
    let still = s.prefs.timeline.still_duration(rate);
    let scaling = s.prefs.media.default_media_scaling.clone();
    let label = if ids.len() == 1 { "Add Item to Beat Sync Track" } else { "Add Items to Beat Sync Track" };
    let added = s.edit(label, move |pr, st| {
        let q = pr.sequence(seq_id).ok_or(EngineError::NoSequence)?;
        let frame = (q.settings.width, q.settings.height);
        let seq_par = q.settings.par;
        let track = &q.video_tracks[beat];
        // the new clips start where clip `at` starts (or the track ends); the layout then packs
        // them and moves the later clips after them
        let t0 = match track.items.get(at) {
            Some(i) => i.start,
            None => track.items.last().map(|i| i.end()).unwrap_or(q.beat_sync.as_ref().map(|b| b.offset).unwrap_or_default()),
        };
        let first_audio = adest.and_then(|a| q.audio_tracks.iter().position(|t| t.id == a));
        let mut made: Vec<NewClips> = Vec::with_capacity(ids.len());
        let mut audio_tracks: Vec<TrackId> = Vec::new();
        for id in &ids {
            let range = crate::clip_ops::item_range(pr, *id, still).ok_or_else(|| bad(CMD, format!("no project item {}", id.0)))?;
            made.push(new_clips(pr, seq_id, *id, t0, range, NewTargets { frame, seq_par, scaling: &scaling, first_audio, audio_tracks: &mut audio_tracks })?);
        }
        let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        let mut clips = Vec::with_capacity(made.len());
        let mut audio: HashMap<TrackId, Vec<TrackItem>> = HashMap::new();
        let mut video = Vec::with_capacity(made.len());
        for m in made {
            clips.push(m.video.id);
            video.push(m.video);
            for (t, a) in m.audio {
                audio.entry(t).or_default().push(a);
            }
        }
        let track = q.track_mut(beat_id).ok_or(filmcraft_edit::EditError::NoTrack(beat_id))?;
        track.items.splice(at..at, video);
        for (t, items) in audio {
            let track = q.track_mut(t).ok_or(filmcraft_edit::EditError::NoTrack(t))?;
            if track.locked {
                return Err(bad(
                    CMD,
                    format!("the audio track “{}” that would take the items' sound is locked: unlock it or pass \"audio\": false", track.name),
                ));
            }
            track.items.extend(items);
            track.items.sort_by_key(|i| i.start);
        }
        st.selection = clips.clone();
        Ok(clips)
    });
    let added = added?;
    Ok(json!({"clips": added.iter().map(|c| c.0).collect::<Vec<_>>(), "skipped": skipped}))
}

struct NewTargets<'a> {
    frame: (u32, u32),
    seq_par: (u32, u32),
    scaling: &'a str,
    /// Index of the audio destination track, `None` = no sound.
    first_audio: Option<usize>,
    /// Audio tracks the sound goes to (grown as needed), shared by all the items.
    audio_tracks: &'a mut Vec<TrackId>,
}

/// The clips of `item` at `at`, as `timeline.place` makes them (`commands::place_item`): the
/// picture scaled per the media scaling preference, and its sound linked to it on the audio
/// destination (and the tracks below it for further channel clips and streams).
fn new_clips(pr: &mut Project, seq_id: ItemId, item: ItemId, at: Tick, range: TimeRange, t: NewTargets<'_>) -> Result<NewClips> {
    const CMD: &str = "beatSync.populate";
    let rate = pr.sequence(seq_id).map(|q| q.settings.frame_rate).ok_or(EngineError::NoSequence)?;
    let (kind, is_media) = {
        let it = pr.item(item).ok_or_else(|| bad(CMD, format!("no project item {}", item.0)))?;
        let size = match &it.kind {
            ItemKind::Sequence(q) => Some((q.settings.width, q.settings.height)),
            ItemKind::AdjustmentLayer { width, height, .. } => Some((*width, *height)),
            _ => pr.source_size(item),
        };
        (size.unwrap_or((1920, 1080)), matches!(it.kind, ItemKind::Media(_) | ItemKind::Subclip { .. }))
    };
    let (_, has_audio) = pr.source_streams(item);
    let has_a = has_audio && t.first_audio.is_some();
    let link = if has_a { Some(pr.alloc_id()) } else { None };
    let mut v = pr.make_track_item(item, TrackKind::Video, at, range, rate).ok_or_else(|| bad(CMD, format!("project item {} cannot go on a track", item.0)))?;
    v.link = link;
    for e in &mut v.effects {
        filmcraft_project::resolve_auto_points(e, t.frame, kind);
    }
    let shown = filmcraft_project::conformed_size(kind, pr.source_par(item).unwrap_or(t.seq_par), t.seq_par);
    if is_media && shown != (f64::from(t.frame.0), f64::from(t.frame.1)) {
        crate::settings::apply_media_scaling(&mut v, t.scaling, t.frame, shown);
    }
    let mut audio = Vec::new();
    if let (true, Some(first)) = (has_a, t.first_audio) {
        let a = pr.make_track_item(item, TrackKind::Audio, at, range, rate).ok_or_else(|| bad(CMD, format!("project item {} cannot go on a track", item.0)))?;
        let clips: Vec<Vec<u16>> =
            pr.resolve_media(item).and_then(|(_, m, _)| m.interpret.audio_channels.as_ref()).map(|m| m.clips.clone()).unwrap_or_default();
        let streams = pr.resolve_media(item).map_or(1, |(_, m, _)| m.info.audio_streams.len());
        let specs = crate::commands::audio_placement_specs(&clips, streams);
        if t.audio_tracks.len() < first + specs.len() {
            *t.audio_tracks = crate::commands::ensure_audio_tracks(pr, seq_id, first, specs.len(), CMD)?;
        }
        for spec in specs {
            let Some(tid) = first.checked_add(spec.track_offset).and_then(|k| t.audio_tracks.get(k)).copied() else { continue };
            let mut b = a.clone();
            b.link = link;
            b.audio_stream = spec.audio_stream;
            if spec.track_offset > 0 {
                b.id = ClipId(pr.alloc_id());
            }
            if spec.audio_stream > 0 {
                b.source_channels.clear();
            }
            if let Some(chans) = spec.source_channels {
                b.source_channels = chans;
            }
            audio.push((tid, b));
        }
    }
    Ok(NewClips { video: v, audio })
}

fn inspect(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "beatSync.inspect";
    let id = crate::commands::item_p(p, "item").or(s.state.active_sequence).ok_or(EngineError::NoSequence)?;
    let q = s.project.sequence(id).ok_or(EngineError::NoSequence)?;
    let Some(sync) = &q.beat_sync else {
        return Ok(json!({"enabled": false, "configured": false}));
    };
    let rate = q.settings.frame_rate;
    let track = beat_track(q, sync);
    let mut out = json!({
        "enabled": sync.enabled,
        "configured": true,
        "bpm": sync.bpm.as_f64(),
        "offset": sync.offset.0,
        "track": track,
        "trackId": track.map(|k| q.video_tracks[k].id.0),
        "regions": sync.regions.iter().map(|r| json!({"id": r.id.0, "start": r.start.0, "end": r.end.0, "bpm": r.bpm.as_f64()})).collect::<Vec<_>>(),
        "overrides": sync.overrides.iter().map(|(c, d)| json!({"clip": c.0, "duration": d.0})).collect::<Vec<_>>(),
    });
    let from = tick_or_time_p(p, "from", rate, q.settings.drop_frame, CMD)?;
    let to = tick_or_time_p(p, "to", rate, q.settings.drop_frame, CMD)?;
    if from.is_some() || to.is_some() {
        let from = from.unwrap_or(Tick::ZERO);
        let to = to.ok_or_else(|| bad(CMD, "give `to` with `from` to list beat boundaries"))?;
        if to < from {
            return Err(bad(CMD, "`to` must not be before `from`"));
        }
        let limit = match p.get("limit") {
            None | Some(Value::Null) => 1000,
            Some(v) => v
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (1..=MAX_BOUNDARIES).contains(n))
                .ok_or_else(|| bad(CMD, format!("`limit` must be 1 to {MAX_BOUNDARIES}")))?,
        };
        let map = TempoMap::new(sync, rate);
        let b = map.boundaries_in(from, to, limit);
        out["truncated"] = json!(b.len() >= limit);
        out["boundaries"] = json!(b.iter().map(|t| t.0).collect::<Vec<_>>());
    }
    Ok(out)
}

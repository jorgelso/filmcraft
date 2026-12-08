//! Source edits: trim and crop a media item once, in the project, and every timeline clip of it
//! follows.
//!
//! | Id | Menu | Notes |
//! |---|---|---|
//! | `sourceEdit.set` | Clip ▸ Edit Source Clip… | the item's In/Out and crop; one undo step |
//! | `sourceEdit.reset` | Clip ▸ Reset Source Clip Edit | the whole item, uncropped |
//! | `sourceEdit.inspect` | | the item's In/Out, crop and the timeline clips that follow it |
//!
//! The trim is the item's own In/Out (the marks the Source monitor sets), so clips edited in later
//! start out trimmed. `sourceEdit.set` also carries a new trim to the clips already in sequences: a
//! clip that showed the whole of the old range shows the whole of the new one; a clip that showed a
//! part of it is cut back where it reaches outside the new range. A clip keeps its start; on a
//! Beat Sync track the layout then packs the track, elsewhere a longer clip stops at the next clip.
//! Clips at another speed, reversed or frame-held keep their range and are counted in `skipped`.
//!
//! The crop is kept per item (`Project::source_crops`) and shown by each clip's Crop effect. Every
//! edit passes through [`sync_crops`] (from [`Session::edit`]), so clips edited in later carry it
//! too, and the Crop effect of such a clip always shows the item's crop.

use std::collections::HashSet;
use std::sync::Arc;

use filmcraft_project::{ItemId, ItemKind, Project, SourceCrop, TrackItem, find_effect};
use filmcraft_time::{Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, NamedKeys, always, bad, bool_p, item_p};
use crate::{Result, Session};

const MENU: &[&str] = &["Clip"];

pub(crate) fn commands() -> Vec<CommandSpec> {
    let spec = |id, label, menu, params, journal, run: fn(&mut Session, &Value) -> Result<Value>| CommandSpec {
        id,
        label,
        menu,
        shortcut: None,
        params,
        enabled: always,
        run,
        journal,
        named: NamedKeys::NONE,
    };
    vec![
        spec(
            "sourceEdit.set",
            "Edit Source Clip…",
            MENU,
            r#"{"item":id? (default: the item selected in the Project panel),"in":ticks|null?,"out":ticks|null? (the last frame kept),"crop":{"left":%,"top":%,"right":%,"bottom":%,"zoom":bool}|null?,"merge":bool? (join the previous sourceEdit.set of this item in one undo step)}"#,
            true,
            set_edit,
        ),
        spec("sourceEdit.reset", "Reset Source Clip Edit", MENU, r#"{"item":id?}"#, true, reset_edit),
        spec("sourceEdit.inspect", "Inspect Source Clip Edit", &[], r#"{"item":id?}"#, false, inspect),
    ]
}

/// The media item a command is about: `item`, else the one item selected in the Project panel.
fn target(s: &Session, p: &Value, cmd: &str) -> Result<ItemId> {
    let id = match item_p(p, "item") {
        Some(id) => id,
        None => match s.state.project_selection.as_slice() {
            [one] => *one,
            _ => return Err(bad(cmd, "select one photo or video in the Project panel (or name it with `item`)")),
        },
    };
    let it = s.project.item(id).ok_or_else(|| bad(cmd, format!("no project item {}", id.0)))?;
    if it.as_media().is_none() {
        return Err(bad(cmd, format!("“{}” is not a media file: only photos, videos and sounds have a source edit", it.name)));
    }
    Ok(id)
}

fn is_still(p: &Project, id: ItemId) -> bool {
    p.item(id).and_then(|i| i.as_media()).is_some_and(|m| matches!(m.info.kind, filmcraft_media::MediaKind::Still))
}

/// The media range the item's marks leave; `None` for a photo, which has no length of its own.
fn range(p: &Project, id: ItemId) -> Option<TimeRange> {
    if is_still(p, id) {
        return None;
    }
    crate::clip_ops::item_range(p, id, Tick::ZERO)
}

/// `key` as a mark: absent keeps `now`, `null` clears it, ticks set it (on the item's frame grid).
fn mark_p(p: &Value, key: &str, now: Option<Tick>, rate: filmcraft_time::FrameRate, cmd: &str) -> Result<Option<Tick>> {
    match p.get(key) {
        None => Ok(now),
        Some(Value::Null) => Ok(None),
        Some(v) => {
            let t = v.as_i64().filter(|t| *t >= 0).ok_or_else(|| bad(cmd, format!("`{key}` must be a media time in ticks (0 or more) or null")))?;
            Ok(Some(rate.tick_of(rate.frame_at(Tick(t)))))
        }
    }
}

fn crop_p(p: &Value, now: Option<SourceCrop>, cmd: &str) -> Result<Option<SourceCrop>> {
    let v = match p.get("crop") {
        None => return Ok(now),
        Some(Value::Null) => return Ok(None),
        Some(v) if v.is_object() => v,
        Some(_) => return Err(bad(cmd, "`crop` must be {left, top, right, bottom, zoom} or null")),
    };
    let side = |k: &str| match v.get(k) {
        None | Some(Value::Null) => Ok(0.0),
        Some(x) => x.as_f64().ok_or_else(|| bad(cmd, format!("`crop.{k}` must be a percentage"))),
    };
    let c = SourceCrop { left: side("left")?, top: side("top")?, right: side("right")?, bottom: side("bottom")?, zoom: bool_p(v, "zoom").unwrap_or(false) };
    if !c.is_valid() {
        return Err(bad(
            cmd,
            format!("each side of `crop` is a percentage from 0 to 100, and opposite sides may cut away at most {}% together", SourceCrop::MAX_PAIR),
        ));
    }
    Ok(if c.is_none() { None } else { Some(c) })
}

fn set_edit(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "sourceEdit.set";
    let id = target(s, p, CMD)?;
    let Some(m) = s.project.item(id).and_then(|i| i.as_media()) else { return Err(bad(CMD, "no such item")) };
    let still = is_still(&s.project, id);
    let rate = m.frame_rate();
    let (mark_in, mark_out) = (mark_p(p, "in", m.mark_in, rate, CMD)?, mark_p(p, "out", m.mark_out, rate, CMD)?);
    if still && (mark_in.is_some() || mark_out.is_some()) {
        return Err(bad(CMD, "a photo has no length to trim: its duration is set on the timeline"));
    }
    let last = m.info.duration - rate.frame_duration();
    if let Some(t) = mark_in.into_iter().chain(mark_out).find(|t| *t > last.max(Tick::ZERO)) {
        return Err(bad(CMD, format!("{} ticks is past the end of the media ({} ticks)", t.0, m.info.duration.0)));
    }
    if let (Some(a), Some(b)) = (mark_in, mark_out)
        && a > b
    {
        return Err(bad(CMD, "`in` must not be after `out`"));
    }
    let has_video = m.info.has_video();
    let crop = crop_p(p, s.project.source_crops.get(&id).copied(), CMD)?;
    if crop.is_some() && !has_video {
        return Err(bad(CMD, "this item has no picture to crop"));
    }
    let edit = move |pr: &mut Project, _: &mut crate::EditorState| {
        let old_range = range(pr, id);
        let old_crop = pr.source_crops.get(&id).copied();
        let it = pr.item_mut(id).ok_or_else(|| bad(CMD, "no such item"))?;
        if let Some(m) = it.as_media_mut() {
            let changed = (m.mark_in != mark_in, m.mark_out != mark_out);
            (m.mark_in, m.mark_out) = (mark_in, mark_out);
            // as `project.setMarks`: an ordinary In/Out replaces that side's split points
            if changed.0 {
                (it.split.video_in, it.split.audio_in) = (None, None);
            }
            if changed.1 {
                (it.split.video_out, it.split.audio_out) = (None, None);
            }
        }
        let (mut retimed, mut skipped) = (0, 0);
        if let (Some(old), Some(new)) = (old_range, range(pr, id))
            && old != new
        {
            (retimed, skipped) = retime(pr, id, old, new);
        }
        match crop {
            Some(c) => {
                pr.source_crops.insert(id, c);
            }
            None => {
                pr.source_crops.remove(&id);
                if let Some(old) = old_crop {
                    uncrop(pr, id, &old);
                }
            }
        }
        Ok((retimed, skipped))
    };
    let (retimed, skipped) = if bool_p(p, "merge").unwrap_or(false) {
        s.edit_merged("Edit Source Clip", &format!("sourceEdit.set:{}", id.0), edit)?
    } else {
        s.edit("Edit Source Clip", edit)?
    };
    let mut r = state(s, id);
    r["retimed"] = json!(retimed);
    r["skipped"] = json!(skipped);
    Ok(r)
}

fn reset_edit(s: &mut Session, p: &Value) -> Result<Value> {
    let id = target(s, p, "sourceEdit.reset")?;
    set_edit(s, &json!({"item": id.0, "in": null, "out": null, "crop": null}))
}

fn inspect(s: &mut Session, p: &Value) -> Result<Value> {
    let id = target(s, p, "sourceEdit.inspect")?;
    Ok(state(s, id))
}

fn state(s: &Session, id: ItemId) -> Value {
    let pr = &s.project;
    let Some(m) = pr.item(id).and_then(|i| i.as_media()) else { return Value::Null };
    let clips: Vec<Value> = pr
        .items
        .iter()
        .filter_map(|(sid, it)| it.as_sequence().map(|q| (sid, q)))
        .flat_map(|(sid, q)| q.all_tracks().flat_map(|t| &t.items).filter(|i| i.item == id).map(|i| json!({"sequence": sid.0, "clip": i.id.0})))
        .collect();
    json!({
        "item": id.0,
        "still": is_still(pr, id),
        "duration": m.info.duration.0,
        "frameDuration": m.frame_rate().frame_duration().0,
        "in": m.mark_in.map(|t| t.0),
        "out": m.mark_out.map(|t| t.0),
        "crop": pr.source_crops.get(&id).map(|c| json!({"left": c.left, "top": c.top, "right": c.right, "bottom": c.bottom, "zoom": c.zoom})),
        "clips": clips,
    })
}

/// Whether the clip plays its media forwards at normal speed, so its media range is plain.
fn plain(i: &TrackItem) -> bool {
    (i.speed - 1.0).abs() < 1e-9 && !i.reverse && i.frame_hold.is_none()
}

/// Carry the item's trim from `old` to `new` to its clips in every sequence (module docs).
/// Returns (clips changed, clips left alone for their speed, reverse or frame hold).
fn retime(pr: &mut Project, id: ItemId, old: TimeRange, new: TimeRange) -> (usize, usize) {
    let uses = |q: &filmcraft_project::Sequence| q.all_tracks().flat_map(|t| &t.items).any(|i| i.item == id);
    let seqs: Vec<ItemId> = pr.items.iter().filter(|(_, it)| it.as_sequence().is_some_and(uses)).map(|(sid, _)| *sid).collect();
    let (mut changed, mut skipped) = (0, 0);
    for sid in seqs {
        let Some(q) = pr.sequence_mut(sid) else { continue };
        let rate = q.settings.frame_rate;
        let frame = rate.frame_duration();
        // the Beat Sync track packs itself, and the sound linked to its clips moves with them: those
        // clips may grow into their neighbours, which the layout then moves along
        let beat = q.beat_sync.as_ref().filter(|b| b.enabled).and_then(|b| crate::beat_sync::beat_track(q, b)).map(|k| q.video_tracks[k].id);
        let packed: HashSet<u64> =
            beat.and_then(|b| q.track(b)).map(|t| t.items.iter().filter(|i| i.item == id).filter_map(|i| i.link).collect()).unwrap_or_default();
        for t in q.all_tracks_mut() {
            let on_beat = Some(t.id) == beat;
            for k in 0..t.items.len() {
                let i = &t.items[k];
                if i.item != id {
                    continue;
                }
                if !plain(i) {
                    skipped += 1;
                    continue;
                }
                let (si, so) = (i.source_in, i.source_out());
                // a clip is cut to whole sequence frames, so its end is within a frame of the range's
                let whole = si == old.start && (so - old.end()).0.abs() < frame.0;
                let (a, b) = if whole { (new.start, new.end()) } else { (si.max(new.start), so.min(new.end())) };
                if b <= a || (!whole && (a, b) == (si, so)) {
                    continue;
                }
                let mut dur = rate.snap_nearest(b - a).max(frame);
                if !on_beat && !i.link.is_some_and(|l| packed.contains(&l)) {
                    let start = i.start;
                    if let Some(next) = t.items.iter().filter(|n| n.start > start).map(|n| n.start).min() {
                        dur = dur.min(next - start);
                    }
                }
                let i = &mut t.items[k];
                if (i.source_in, i.duration) != (a, dur) {
                    (i.source_in, i.duration) = (a, dur);
                    changed += 1;
                }
            }
        }
    }
    (changed, skipped)
}

/// Take the Crop effect that showed the item's crop `old` off its clips, now the item has none.
fn uncrop(pr: &mut Project, id: ItemId, old: &SourceCrop) {
    let shows = |i: &TrackItem| i.item == id && i.effects.iter().find(|e| e.effect == "crop").is_some_and(|e| old.shown_by(e));
    let seqs: Vec<ItemId> = pr
        .items
        .iter()
        .filter(|(_, it)| it.as_sequence().is_some_and(|q| q.video_tracks.iter().flat_map(|t| &t.items).any(shows)))
        .map(|(sid, _)| *sid)
        .collect();
    for sid in seqs {
        let Some(q) = pr.sequence_mut(sid) else { continue };
        for i in q.video_tracks.iter_mut().flat_map(|t| &mut t.items).filter(|i| shows(i)) {
            if let Some(k) = i.effects.iter().position(|e| e.effect == "crop") {
                i.effects.remove(k);
            }
        }
    }
}

/// Every edit passes through here: each video clip of an item that has a source crop shows it with
/// its (first) Crop effect, added after the intrinsic effects when the clip has none. Sequences the
/// edit did not touch are left as they are unless the crops themselves changed.
pub(crate) fn sync_crops(old: &Project, new: &mut Project) {
    if new.source_crops.is_empty() {
        return;
    }
    let all = old.source_crops != new.source_crops;
    let crops = &new.source_crops;
    let stale = |i: &TrackItem| crops.get(&i.item).is_some_and(|c| !i.effects.iter().find(|e| e.effect == "crop").is_some_and(|e| c.shown_by(e)));
    let todo: Vec<ItemId> = new
        .items
        .iter()
        .filter(|(sid, it)| {
            let ItemKind::Sequence(q) = &it.kind else { return false };
            let untouched = matches!(old.items.get(sid).map(|o| &o.kind), Some(ItemKind::Sequence(o)) if Arc::ptr_eq(o, q));
            (all || !untouched) && q.video_tracks.iter().flat_map(|t| &t.items).any(stale)
        })
        .map(|(sid, _)| *sid)
        .collect();
    if todo.is_empty() {
        return;
    }
    let crops = new.source_crops.clone();
    let Some(def) = find_effect("crop") else { return };
    for sid in todo {
        let Some(q) = new.sequence_mut(sid) else { continue };
        for i in q.video_tracks.iter_mut().flat_map(|t| &mut t.items) {
            let Some(c) = crops.get(&i.item) else { continue };
            match i.effects.iter_mut().find(|e| e.effect == "crop") {
                Some(e) => c.apply_to(e),
                None => {
                    let mut e = def.instance();
                    c.apply_to(&mut e);
                    let at = i.effects.iter().rposition(|e| e.def().is_some_and(|d| d.intrinsic)).map_or(0, |k| k + 1);
                    i.effects.insert(at, e);
                }
            }
        }
    }
}

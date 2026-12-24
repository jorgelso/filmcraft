//! Beat Sync (`beat_sync`): photos land on the beat grid, every edit keeps the Beat Sync track
//! packed and leaves the music on other tracks alone, each command is one undo step.

use std::path::Path;
use std::sync::Arc;

use filmcraft_project::{ClipId, ItemId, ItemKind, Project};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::Session;
use crate::media_test_util::tmp_dir;

/// One beat at 120 BPM: half a second, exactly 15 frames at 30 fps.
const BEAT: i64 = TICKS_PER_SECOND / 2;

struct Fixture {
    s: Session,
    photos: Vec<ItemId>,
    movie: ItemId,
}

fn write_png(path: &Path) {
    image::RgbaImage::from_pixel(16, 16, image::Rgba([200, 40, 40, 255])).save(path).unwrap();
}

/// A 30 fps sequence (V1, V2, A1, A2) in the demo project, three imported photos and a movie
/// with picture and sound. With `music`, the movie's sound sits on A2 from 0 (sync lock on).
fn fixture(music: bool) -> Fixture {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    let movie = s.project.items.values().find(|i| i.has_video() && i.has_audio() && i.as_media().is_some()).map(|i| i.id).unwrap();
    s.execute("file.newSequence", json!({"name": "Beat", "fps": 30.0, "video": 2, "audio": 2})).unwrap();
    let dir = tmp_dir("beat-sync");
    let paths: Vec<String> = ["alpha", "bravo", "charlie"]
        .iter()
        .map(|n| {
            let p = dir.join(format!("{n}.png"));
            write_png(&p);
            p.to_string_lossy().into_owned()
        })
        .collect();
    let r = s.execute("file.import", json!({"paths": paths})).unwrap();
    let photos: Vec<ItemId> = r["items"].as_array().unwrap().iter().map(|v| ItemId(v.as_u64().unwrap())).collect();
    assert_eq!(photos.len(), 3, "{r}");
    assert!(photos.iter().all(|p| is_photo(&s.project, *p)), "PNGs import as stills");
    if music {
        s.execute("timeline.place", json!({"item": movie.0, "track": "A2", "time": 0})).unwrap();
        assert!(s.active_sequence().unwrap().audio_tracks[1].sync_lock, "new tracks are sync-locked");
    }
    Fixture { s, photos, movie }
}

fn is_photo(p: &Project, item: ItemId) -> bool {
    matches!(p.item(item).map(|i| &i.kind), Some(ItemKind::Media(m)) if matches!(m.info.kind, filmcraft_media::MediaKind::Still))
}

/// (clip, start, end, is photo) of V1, in order.
fn v1(s: &Session) -> Vec<(ClipId, Tick, Tick, bool)> {
    s.active_sequence().unwrap().video_tracks[0].items.iter().map(|i| (i.id, i.start, i.end(), is_photo(&s.project, i.item))).collect()
}

fn ids(s: &Session) -> Vec<ClipId> {
    v1(s).iter().map(|c| c.0).collect()
}

fn a2(s: &Session) -> String {
    serde_json::to_string(&s.active_sequence().unwrap().audio_tracks[1]).unwrap()
}

fn overrides(s: &Session) -> Vec<ClipId> {
    s.active_sequence().unwrap().beat_sync.as_ref().map(|b| b.overrides.keys().copied().collect()).unwrap_or_default()
}

fn list(items: &[ItemId]) -> Value {
    json!(items.iter().map(|i| i.0).collect::<Vec<_>>())
}

/// V1 is packed from the offset with no gaps or overlaps; every photo without its own duration
/// ends on a beat (120 BPM, offset 0, no regions) and lasts at most two beats; linked sound shows
/// the same media moment as its picture.
fn assert_laid_out(s: &Session) {
    let q = s.active_sequence().unwrap();
    q.check().unwrap();
    let sync = q.beat_sync.as_ref().unwrap();
    let clips = v1(s);
    let mut at = sync.offset;
    for (id, start, end, photo) in &clips {
        assert_eq!(*start, at, "clip {id:?} starts where the one before ends: {clips:?}");
        assert!(end > start);
        if *photo && !sync.overrides.contains_key(id) && sync.regions.is_empty() && sync.bpm.0 == 120_000 && sync.offset == Tick::ZERO {
            assert_eq!(end.0 % BEAT, 0, "auto photo {id:?} ends on a beat");
            assert!(end.0 - start.0 <= 2 * BEAT);
        }
        at = *end;
    }
    for v in &q.video_tracks[0].items {
        for a in q.audio_tracks.iter().flat_map(|t| &t.items).filter(|a| a.link.is_some() && a.link == v.link) {
            assert_eq!(a.start - v.start, a.source_in - v.source_in, "linked sound stays on its picture's media");
        }
    }
}

/// Run `cmd`: one undo step, still laid out, music untouched; undo restores the project exactly
/// and redo brings the edit back.
fn step(s: &mut Session, cmd: &str, params: Value) -> Value {
    let before = serde_json::to_string(&*s.project).unwrap();
    let music = a2(s);
    let steps = s.history.undo.len();
    let r = s.execute(cmd, params).unwrap_or_else(|e| panic!("{cmd}: {e}"));
    assert_eq!(s.history.undo.len(), steps + 1, "{cmd} is one undo step");
    assert_laid_out(s);
    assert_eq!(a2(s), music, "{cmd} leaves the music where it was");
    let after = serde_json::to_string(&*s.project).unwrap();
    s.undo();
    assert_eq!(serde_json::to_string(&*s.project).unwrap(), before, "undoing {cmd} restores the project");
    s.redo();
    assert_eq!(serde_json::to_string(&*s.project).unwrap(), after);
    r
}

fn enabled(music: bool) -> Fixture {
    let mut f = fixture(music);
    f.s.execute("beatSync.enable", json!({"on": true})).unwrap();
    f
}

#[test]
fn populated_photos_land_on_the_beat_back_to_back() {
    let mut f = enabled(true);
    let items: Vec<ItemId> = (0..12).map(|k| f.photos[k % 3]).collect();
    let r = step(&mut f.s, "beatSync.populate", json!({"items": list(&items)}));
    assert_eq!(r["clips"].as_array().unwrap().len(), items.len());
    let clips = v1(&f.s);
    assert_eq!(clips.len(), items.len());
    for (_, start, end, _) in &clips {
        assert_eq!(end.0 - start.0, BEAT, "from a beat, an auto photo lasts until the next beat");
    }
}

#[test]
fn thousands_of_items_are_one_edit() {
    let mut f = enabled(false);
    let n = 3000;
    let items = vec![f.photos[0]; n];
    let steps = f.s.history.undo.len();
    f.s.execute("beatSync.populate", json!({"items": list(&items)})).unwrap();
    assert_eq!(f.s.history.undo.len(), steps + 1);
    assert_laid_out(&f.s);
    assert_eq!(v1(&f.s).last().unwrap().2, Tick(BEAT * n as i64));
}

#[test]
fn videos_keep_their_length_and_bring_their_sound() {
    let mut f = enabled(true);
    let items = [f.photos[0], f.movie, f.photos[1], f.photos[2]];
    step(&mut f.s, "beatSync.populate", json!({"items": list(&items)}));
    let q = f.s.active_sequence().unwrap();
    let video = &q.video_tracks[0].items[1];
    assert_eq!(video.item, f.movie);
    assert!(video.link.is_some(), "the movie's picture and sound are linked");
    let sound = q.audio_tracks[0].items.iter().find(|a| a.link == video.link).expect("the movie's sound is on A1");
    assert_eq!((sound.start, sound.duration), (video.start, video.duration));
    let rate = q.settings.frame_rate;
    let full = f.s.project.item(f.movie).unwrap().duration();
    assert_eq!(video.duration, rate.snap_nearest(full).max(rate.frame_duration()), "a video keeps its whole length");
    // more photos in front: the movie and its sound move on together
    let order = ids(&f.s);
    let r = step(&mut f.s, "beatSync.populate", json!({"items": list(&[f.photos[2], f.photos[1]]), "at": 0}));
    let added: Vec<ClipId> = r["clips"].as_array().unwrap().iter().map(|c| ClipId(c.as_u64().unwrap())).collect();
    assert_eq!(ids(&f.s), [added, order].concat(), "inserted at the clip index, the rest after them in order");
}

#[test]
fn edits_keep_the_track_packed_and_never_move_the_music() {
    let mut f = enabled(true);
    let items = [f.photos[0], f.photos[1], f.movie, f.photos[2], f.photos[0], f.photos[1]];
    f.s.execute("beatSync.populate", json!({"items": list(&items)})).unwrap();
    assert_laid_out(&f.s);
    let rate = f.s.sequence_rate();

    // ripple delete a photo
    let order = ids(&f.s);
    step(&mut f.s, "edit.rippleDelete", json!({"clips": [order[1].0]}));
    let mut expect = order.clone();
    expect.remove(1);
    assert_eq!(ids(&f.s), expect);

    // insert-move the last clip before the second one
    let order = ids(&f.s);
    let last = *order.last().unwrap();
    let at = v1(&f.s)[1].1;
    step(&mut f.s, "timeline.move", json!({"moves": [{"clip": last.0, "track": "V1", "time": at.0}], "insert": true, "linked": false}));
    let got = ids(&f.s);
    assert_eq!(got[1], last, "the moved clip lands where it was inserted");
    assert_eq!(got.len(), order.len());

    // trim the video: the photos after it land on the beat again
    let movie_clip = v1(&f.s).iter().find(|c| !c.3).unwrap().0;
    step(&mut f.s, "timeline.trim", json!({"clip": movie_clip.0, "edge": "out", "mode": "ripple", "deltaFrames": -7}));

    // trim a photo: it keeps the length it was given
    let photo = v1(&f.s).iter().rfind(|c| c.3).unwrap().0;
    let before = v1(&f.s).iter().find(|c| c.0 == photo).map(|c| c.2 - c.1).unwrap();
    step(&mut f.s, "timeline.trim", json!({"clip": photo.0, "edge": "out", "mode": "ripple", "deltaFrames": 4}));
    let after = v1(&f.s).iter().find(|c| c.0 == photo).map(|c| c.2 - c.1).unwrap();
    assert_eq!(after, before + rate.tick_of(4), "a trimmed photo keeps its trimmed length");
    assert_eq!(overrides(&f.s), vec![photo]);

    // and gets back on the beat when reset
    step(&mut f.s, "beatSync.resetPhotoDuration", json!({"clips": [photo.0]}));
    assert!(overrides(&f.s).is_empty());

    // an explicit duration
    step(&mut f.s, "beatSync.setPhotoDuration", json!({"clips": [photo.0], "duration": {"seconds": 1.2}}));
    let d = v1(&f.s).iter().find(|c| c.0 == photo).map(|c| c.2 - c.1).unwrap();
    assert_eq!(d, Tick::from_seconds_f64(1.2));

    // a slower tempo: photos that start on a beat last longer
    let short: Vec<i64> = v1(&f.s).iter().filter(|c| c.3 && c.0 != photo).map(|c| (c.2 - c.1).0).collect();
    step(&mut f.s, "beatSync.setBpm", json!({"bpm": 60.0}));
    let long: Vec<i64> = v1(&f.s).iter().filter(|c| c.3 && c.0 != photo).map(|c| (c.2 - c.1).0).collect();
    assert!(long.iter().sum::<i64>() > short.iter().sum::<i64>(), "{short:?} → {long:?}");
    assert_eq!(v1(&f.s).iter().find(|c| c.0 == photo).map(|c| c.2 - c.1), Some(d), "a photo with its own duration keeps it");

    // tempo regions
    let end = v1(&f.s).last().unwrap().2;
    let r = step(&mut f.s, "beatSync.addRegion", json!({"start": 0, "end": end.0, "bpm": 240.0}));
    let id = r["id"].as_u64().unwrap();
    let faster: Vec<i64> = v1(&f.s).iter().filter(|c| c.3 && c.0 != photo).map(|c| (c.2 - c.1).0).collect();
    assert!(faster.iter().sum::<i64>() < long.iter().sum::<i64>(), "a faster region shortens the photos in it");
    step(&mut f.s, "beatSync.editRegion", json!({"id": id, "bpm": 120.0}));
    step(&mut f.s, "beatSync.deleteRegion", json!({"id": id}));
    let back: Vec<i64> = v1(&f.s).iter().filter(|c| c.3 && c.0 != photo).map(|c| (c.2 - c.1).0).collect();
    assert_eq!(back, long, "deleting the region brings the default tempo back");
}

#[test]
fn turning_it_on_lays_out_at_once_and_off_keeps_the_arrangement() {
    let mut f = fixture(true);
    // placed while off: the default still duration, starting off the grid
    f.s.execute("timeline.place", json!({"items": list(&f.photos), "frame": 7})).unwrap();
    let placed = v1(&f.s);
    let r = step(&mut f.s, "beatSync.enable", json!({}));
    assert_eq!(r["enabled"], json!(true), "without `on` it toggles");
    assert_ne!(v1(&f.s), placed);
    let laid = v1(&f.s);
    step(&mut f.s, "beatSync.enable", json!({}));
    assert!(!f.s.active_sequence().unwrap().beat_sync.as_ref().unwrap().enabled);
    assert_eq!(v1(&f.s), laid, "turning it off moves nothing");
}

#[test]
fn without_beat_sync_an_insert_still_ripples_sync_locked_tracks() {
    let mut f = fixture(true);
    f.s.execute("timeline.place", json!({"items": list(&f.photos), "time": 0})).unwrap();
    let music = a2(&f.s);
    let clips = v1(&f.s);
    let (last, at) = (clips[2].0, clips[1].1);
    f.s.execute("timeline.move", json!({"moves": [{"clip": last.0, "track": "V1", "time": at.0}], "insert": true, "linked": false})).unwrap();
    assert_ne!(a2(&f.s), music, "an insert ripples the sync-locked music when Beat Sync is off");
}

#[test]
fn relayout_of_its_own_output_changes_nothing() {
    let mut f = enabled(true);
    let items = [f.photos[0], f.movie, f.photos[1], f.photos[2]];
    f.s.execute("beatSync.populate", json!({"items": list(&items)})).unwrap();
    f.s.execute("beatSync.addRegion", json!({"start": {"seconds": 1.3}, "end": {"seconds": 3.1}, "bpm": 97.0})).unwrap();
    let laid = f.s.project.clone();
    let mut again = (*laid).clone();
    let seq = f.s.state.active_sequence.unwrap();
    // a fresh copy of the sequence, so it counts as edited
    if let Some(ItemKind::Sequence(q)) = again.items.get_mut(&seq).map(|i| &mut i.kind) {
        *q = Arc::new((**q).clone());
    }
    crate::beat_sync::relayout(&laid, &mut again).unwrap();
    assert!(again.items == laid.items, "laying out a laid-out sequence changes nothing");
}

#[test]
fn settings_survive_saving_and_loading() {
    let mut f = enabled(true);
    f.s.execute("beatSync.populate", json!({"items": list(&f.photos)})).unwrap();
    f.s.execute("beatSync.setBpm", json!({"bpm": 128.5})).unwrap();
    f.s.execute("beatSync.addRegion", json!({"start": {"seconds": 2.0}, "end": {"seconds": 4.0}, "bpm": 90.0})).unwrap();
    let photo = ids(&f.s)[0];
    f.s.execute("beatSync.setPhotoDuration", json!({"clips": [photo.0], "duration": {"frame": 20}})).unwrap();
    let json = serde_json::to_string(&*f.s.project).unwrap();
    let back: Project = serde_json::from_str(&json).unwrap();
    let seq = f.s.state.active_sequence.unwrap();
    assert_eq!(back.sequence(seq).unwrap().beat_sync, f.s.active_sequence().unwrap().beat_sync);
}

#[test]
fn bad_requests_change_nothing() {
    let mut f = enabled(true);
    f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.movie])})).unwrap();
    f.s.execute("beatSync.addRegion", json!({"start": {"seconds": 1.0}, "end": {"seconds": 3.0}, "bpm": 90.0})).unwrap();
    let before = serde_json::to_string(&*f.s.project).unwrap();
    let steps = f.s.history.undo.len();
    let movie_clip = v1(&f.s)[1].0;
    let bad = [
        ("beatSync.setBpm", json!({"bpm": 0.5})),
        ("beatSync.setBpm", json!({"bpm": 5000.0})),
        ("beatSync.addRegion", json!({"start": {"seconds": 2.0}, "end": {"seconds": 5.0}, "bpm": 100.0})),
        ("beatSync.addRegion", json!({"start": {"seconds": 5.0}, "end": {"seconds": 5.0}, "bpm": 100.0})),
        ("beatSync.editRegion", json!({"id": 999_999_999, "bpm": 100.0})),
        ("beatSync.setPhotoDuration", json!({"clips": [movie_clip.0], "duration": {"seconds": 1.0}})),
        ("beatSync.setTrack", json!({"track": 9})),
        ("beatSync.populate", json!({"items": [f.photos[0].0, 999_999_999u64]})),
        ("beatSync.populate", json!({"items": list(&[f.photos[0]]), "at": 99})),
    ];
    for (cmd, p) in bad {
        assert!(f.s.execute(cmd, p.clone()).is_err(), "{cmd} {p} is refused");
        assert_eq!(serde_json::to_string(&*f.s.project).unwrap(), before, "{cmd} {p} leaves the project as it was");
        assert_eq!(f.s.history.undo.len(), steps);
    }
    // touching regions are fine
    f.s.execute("beatSync.addRegion", json!({"start": {"seconds": 3.0}, "end": {"seconds": 4.0}, "bpm": 100.0})).unwrap();
}

#[test]
fn populate_needs_beat_sync_on() {
    let mut f = fixture(false);
    let err = f.s.execute("beatSync.populate", json!({"items": list(&f.photos)})).unwrap_err().to_string();
    assert!(err.contains("Beat Sync is off"), "{err}");
    assert!(v1(&f.s).is_empty());
}

#[test]
fn sound_that_would_cover_the_music_is_refused() {
    let mut f = enabled(true);
    // the music on A1 this time, where the movie's sound would go
    let music = f.s.active_sequence().unwrap().audio_tracks[1].items[0].id;
    f.s.execute("timeline.move", json!({"moves": [{"clip": music.0, "track": "A1", "time": 0}], "insert": false, "linked": false})).unwrap();
    let before = serde_json::to_string(&*f.s.project).unwrap();
    let err = f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.movie])})).unwrap_err().to_string();
    assert!(err.contains("overlap"), "{err}");
    assert_eq!(serde_json::to_string(&*f.s.project).unwrap(), before);
    f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.movie]), "audio": false})).unwrap();
    assert_laid_out(&f.s);
}

#[test]
fn a_razor_cut_photo_keeps_both_pieces() {
    let mut f = enabled(false);
    f.s.execute("beatSync.setBpm", json!({"bpm": 30.0})).unwrap();
    f.s.execute("beatSync.populate", json!({"items": list(&f.photos)})).unwrap();
    let (id, start, end, _) = v1(&f.s)[0];
    let mid = start + Tick((end - start).0 / 2);
    let mid = f.s.sequence_rate().snap(mid);
    f.s.execute("timeline.razor", json!({"time": mid.0, "track": "V1"})).unwrap();
    assert_laid_out(&f.s);
    let o = overrides(&f.s);
    assert_eq!(o.len(), 2, "both pieces of the cut photo keep their lengths: {o:?}");
    assert!(o.contains(&id));
    assert_eq!(v1(&f.s)[1].2, end, "the two pieces still fill the photo's old slot");
}

/// Each step of a dynamic trim is an edit, laid out against the project before the trim; the
/// commit keeps the last one. Only the trimmed photo gets its own length, not the photo after it
/// that the layout resized.
#[test]
fn a_dynamic_trim_of_a_photo_commits_laid_out_as_one_step() {
    let mut f = enabled(true);
    f.s.execute("beatSync.populate", json!({"items": list(&f.photos)})).unwrap();
    let (photo, start, end, _) = v1(&f.s)[0];
    let music = a2(&f.s);
    let steps = f.s.history.undo.len();
    f.s.execute("trim.selectEditPoint", json!({"clip": photo.0, "edge": "out", "kind": "ripple"})).unwrap();
    f.s.execute("trim.shuttle", json!({"direction": "reverse", "clock": 0.0})).unwrap();
    f.s.execute("trim.tick", json!({"clock": 0.2})).unwrap();
    let r = f.s.execute("trim.shuttleStop", json!({})).unwrap();
    assert_eq!(r["committed"], json!(true), "{r}");
    assert_eq!(f.s.history.undo.len(), steps + 1);
    assert_laid_out(&f.s);
    assert_eq!(a2(&f.s), music);
    let c = v1(&f.s)[0];
    assert!(c.2 - c.1 < end - start, "the photo got shorter");
    assert_ne!(v1(&f.s)[1].2 - v1(&f.s)[1].1, end - start, "the next photo starts off the beat and was resized to reach one");
    assert_eq!(overrides(&f.s), vec![photo], "and keeps the length it was trimmed to");
    f.s.undo();
    assert_eq!(v1(&f.s)[0], (photo, start, end, true));
    assert!(overrides(&f.s).is_empty());
}

fn snapshot(s: &Session) -> String {
    serde_json::to_string(&*s.project).unwrap()
}

fn a1(s: &Session) -> Vec<(ClipId, Tick)> {
    s.active_sequence().unwrap().audio_tracks[0].items.iter().map(|i| (i.id, i.start)).collect()
}

/// The photos, the movie (sound on A1), more photos; and an unlinked sound effect on A1 well after
/// all of it. Returns the effect's clip.
fn with_effect_on_a1(f: &mut Fixture) -> ClipId {
    f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.movie, f.photos[1], f.photos[2]])})).unwrap();
    let end = v1(&f.s).last().unwrap().2;
    let r = f.s.execute("timeline.place", json!({"item": f.movie.0, "track": "A1", "time": end.0 + TICKS_PER_SECOND})).unwrap();
    ClipId(r["clips"][0].as_u64().unwrap())
}

#[test]
fn ripple_deleting_a_video_moves_only_its_own_sound_on_its_track() {
    let mut f = enabled(true);
    let effect = with_effect_on_a1(&mut f);
    let at = a1(&f.s).into_iter().find(|c| c.0 == effect).unwrap();
    let movie = v1(&f.s).iter().find(|c| !c.3).unwrap().0;
    step(&mut f.s, "edit.rippleDelete", json!({"clips": [movie.0]}));
    assert_eq!(a1(&f.s), vec![at], "the movie's sound goes with it; the unlinked effect stays put");
}

#[test]
fn insert_moving_a_linked_video_leaves_other_sound_alone() {
    let mut f = enabled(true);
    let effect = with_effect_on_a1(&mut f);
    let at = a1(&f.s).into_iter().find(|c| c.0 == effect).unwrap();
    let movie = v1(&f.s).iter().find(|c| !c.3).unwrap().0;
    step(&mut f.s, "timeline.move", json!({"moves": [{"clip": movie.0, "track": "V1", "time": 0}], "insert": true}));
    assert_eq!(ids(&f.s)[0], movie);
    assert!(a1(&f.s).contains(&at), "the unlinked effect stays put");
}

#[test]
fn ripple_edits_off_the_beat_sync_track_are_refused() {
    let mut f = enabled(true);
    f.s.execute("beatSync.populate", json!({"items": list(&f.photos)})).unwrap();
    let music = f.s.active_sequence().unwrap().audio_tracks[1].items[0].id;
    let before = snapshot(&f.s);
    for (cmd, p) in [
        ("edit.rippleDelete", json!({"clips": [music.0]})),
        ("timeline.trim", json!({"clip": music.0, "edge": "out", "mode": "ripple", "deltaFrames": -5, "linked": false})),
    ] {
        let err = f.s.execute(cmd, p).unwrap_err().to_string();
        assert!(err.contains("only the Beat Sync track ripples"), "{cmd}: {err}");
        assert_eq!(snapshot(&f.s), before, "{cmd} changes nothing");
    }
}

#[test]
fn range_cuts_and_automate_are_refused() {
    let mut f = enabled(true);
    f.s.execute("beatSync.populate", json!({"items": list(&f.photos)})).unwrap();
    f.s.execute("markers.markIn", json!({"frame": 15})).unwrap();
    f.s.execute("markers.markOut", json!({"frame": 29})).unwrap();
    let before = snapshot(&f.s);
    for cmd in ["sequence.lift", "sequence.extract"] {
        let err = f.s.execute(cmd, json!({})).unwrap_err().to_string();
        assert!(err.contains("not available while Beat Sync is on"), "{cmd}: {err}");
        assert_eq!(snapshot(&f.s), before, "{cmd} leaves the music and the photos alone");
    }
    let err = f.s.execute("clip.automateToSequence", json!({"items": list(&f.photos[1..]), "ordering": "selection"})).unwrap_err().to_string();
    assert!(err.contains("Sequence ▸ Beat Sync ▸ Add Selected Items to Beat Sync Track"), "{err}");
    assert_eq!(snapshot(&f.s), before);
}

#[test]
fn sync_locks_are_kept_as_they_are() {
    let mut f = enabled(true);
    f.s.execute("beatSync.populate", json!({"items": list(&f.photos)})).unwrap();
    let lock = |s: &Session| s.active_sequence().unwrap().audio_tracks[1].sync_lock;
    f.s.execute("timeline.setTrack", json!({"track": "A2", "syncLock": false})).unwrap();
    assert!(!lock(&f.s), "turning a sync lock off sticks");
    f.s.execute("beatSync.setBpm", json!({"bpm": 100.0})).unwrap();
    assert!(!lock(&f.s));
    f.s.execute("timeline.setTrack", json!({"track": "A2", "syncLock": true})).unwrap();
    assert!(lock(&f.s));
    let seq = f.s.state.active_sequence.unwrap();
    f.s.state.project_selection = vec![seq];
    let r = f.s.execute("edit.duplicate", json!({})).unwrap();
    let copy = ItemId(r["items"][0].as_u64().unwrap());
    let locks = |q: &filmcraft_project::Sequence| q.all_tracks().map(|t| t.sync_lock).collect::<Vec<_>>();
    assert_eq!(locks(f.s.project.sequence(copy).unwrap()), locks(f.s.project.sequence(seq).unwrap()), "a duplicate keeps the sync locks");
}

#[test]
fn a_layout_that_would_move_a_locked_track_is_refused() {
    for track in ["V1", "A1"] {
        let mut f = enabled(true);
        f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.movie])})).unwrap();
        f.s.execute("timeline.setTrack", json!({"track": track, "locked": true})).unwrap();
        let before = snapshot(&f.s);
        let err = f.s.execute("beatSync.setBpm", json!({"bpm": 60.0})).unwrap_err().to_string();
        assert!(err.contains("unlock"), "{track}: {err}");
        assert_eq!(snapshot(&f.s), before, "{track}: nothing moves");
    }
}

#[test]
fn inserting_into_a_photo_puts_the_insert_after_it() {
    let mut f = enabled(true);
    f.s.execute("beatSync.setBpm", json!({"bpm": 30.0})).unwrap();
    f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.photos[1]])})).unwrap();
    let order = ids(&f.s);
    f.s.execute("source.open", json!({"item": f.photos[2].0})).unwrap();
    // the middle of the first photo (2 s long at 30 BPM)
    f.s.set_playhead(Tick(TICKS_PER_SECOND));
    step(&mut f.s, "source.insert", json!({}));
    let got = ids(&f.s);
    assert_eq!(got.len(), 3, "the photo is not cut in two: {got:?}");
    assert_eq!((got[0], got[2]), (order[0], order[1]), "the inserted photo lands right after the one it was dropped into");
    assert!(overrides(&f.s).is_empty(), "and nobody gets a length of their own");
}

#[test]
fn overlap_errors_name_the_clips() {
    let mut f = enabled(true);
    f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.movie])})).unwrap();
    // a sound effect on A1 right after the movie's sound: a photo in front pushes the sound into it
    let end = v1(&f.s).last().unwrap().2;
    f.s.execute("timeline.place", json!({"item": f.movie.0, "track": "A1", "time": end.0})).unwrap();
    let before = snapshot(&f.s);
    let err = f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[1]]), "at": 0, "audio": false})).unwrap_err().to_string();
    let name = &f.s.project.item(f.movie).unwrap().name;
    assert!(err.contains(&format!("“{name}”")) && err.contains("A1"), "{err}");
    assert!(!err.contains("ClipId") && !err.contains("new sound"), "no ids, and no advice about sound this call did not add: {err}");
    assert_eq!(snapshot(&f.s), before);
}

/// The movie's sound on A1 shows the same media moment as its picture: same start offset as
/// source offset, for every picture piece of the movie and the sound linked to it.
fn assert_movie_in_sync(s: &Session, movie: ItemId) {
    let q = s.active_sequence().unwrap();
    let pictures: Vec<_> = q.video_tracks[0].items.iter().filter(|i| i.item == movie).collect();
    assert!(!pictures.is_empty());
    for v in pictures {
        let sounds: Vec<_> = q.audio_tracks.iter().flat_map(|t| &t.items).filter(|a| a.link.is_some() && a.link == v.link).collect();
        assert!(!sounds.is_empty(), "every piece of the movie keeps its sound: {v:?}");
        for a in sounds {
            assert_eq!(a.start - v.start, a.source_in - v.source_in, "sound and picture show the same moment");
        }
    }
}

fn open_source_at(s: &mut Session, item: ItemId, at: Tick) {
    s.execute("source.open", json!({"item": item.0})).unwrap();
    s.set_playhead(at);
}

#[test]
fn inserting_into_a_linked_video_keeps_its_sound_in_sync() {
    let mut f = enabled(false);
    f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.movie])})).unwrap();
    let mv = v1(&f.s)[1];
    let mid = f.s.sequence_rate().snap(Tick((mv.1.0 + mv.2.0) / 2));
    open_source_at(&mut f.s, f.photos[1], mid);
    step(&mut f.s, "source.insert", json!({}));
    assert_eq!(v1(&f.s).len(), 4, "the movie is cut around the inserted photo");
    assert_movie_in_sync(&f.s, f.movie);
}

#[test]
fn paste_inserting_into_a_linked_video_keeps_its_sound_in_sync() {
    let mut f = enabled(false);
    f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.movie])})).unwrap();
    let (photo, _, _, _) = v1(&f.s)[0];
    let mv = v1(&f.s)[1];
    f.s.state.selection = vec![photo];
    f.s.execute("edit.copy", json!({})).unwrap();
    f.s.set_playhead(f.s.sequence_rate().snap(Tick((mv.1.0 + mv.2.0) / 2)));
    step(&mut f.s, "edit.pasteInsert", json!({}));
    assert_movie_in_sync(&f.s, f.movie);
}

#[test]
fn moving_a_videos_in_point_leaves_its_sound_on_its_media() {
    for cmd in ["roll", "trim"] {
        let mut f = enabled(false);
        f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.movie, f.photos[1]])})).unwrap();
        let c = ids(&f.s);
        let p = match cmd {
            "roll" => ("timeline.roll", json!({"left": c[0].0, "right": c[1].0, "deltaFrames": 3, "followLinks": true})),
            _ => ("timeline.trim", json!({"clip": c[1].0, "edge": "in", "mode": "regular", "deltaFrames": 3})),
        };
        step(&mut f.s, p.0, p.1);
        assert_movie_in_sync(&f.s, f.movie);
    }
}

#[test]
fn closing_sequence_gaps_is_refused() {
    let mut f = fixture(false);
    f.s.execute("timeline.place", json!({"item": f.movie.0, "track": "A2", "seconds": 2.0})).unwrap();
    f.s.execute("beatSync.setOffset", json!({"seconds": 2.0})).unwrap();
    f.s.execute("beatSync.enable", json!({"on": true})).unwrap();
    f.s.execute("beatSync.populate", json!({"items": list(&f.photos), "audio": false})).unwrap();
    let before = snapshot(&f.s);
    let err = f.s.execute("sequence.closeGap", json!({})).unwrap_err().to_string();
    assert!(err.contains("not available while Beat Sync is on"), "{err}");
    assert_eq!(snapshot(&f.s), before, "the music stays where it is");
    let err = f.s.execute("sequence.simplify", json!({"closeGaps": true})).unwrap_err().to_string();
    assert!(err.contains("not available while Beat Sync is on"), "{err}");
}

#[test]
fn inserting_a_photo_into_itself_is_an_insert_not_a_cut() {
    let mut f = enabled(false);
    f.s.execute("beatSync.setBpm", json!({"bpm": 6.0})).unwrap();
    f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.photos[1]])})).unwrap();
    let order = ids(&f.s);
    let p_end = v1(&f.s)[0].2;
    let still = f.s.prefs.timeline.still_duration(f.s.sequence_rate());
    open_source_at(&mut f.s, f.photos[0], p_end - still);
    step(&mut f.s, "source.insert", json!({}));
    let got = ids(&f.s);
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!((got[0], got[2]), (order[0], order[1]));
    assert!(overrides(&f.s).is_empty(), "{:?}", overrides(&f.s));
}

#[test]
fn ripple_deleting_captions_is_refused() {
    let mut f = enabled(false);
    f.s.execute("beatSync.populate", json!({"items": list(&f.photos)})).unwrap();
    f.s.execute("captions.newTrack", json!({})).unwrap();
    f.s.set_playhead(Tick(0));
    let r = f.s.execute("captions.add", json!({"text": "One"})).unwrap();
    let first = r["caption"].as_u64().unwrap();
    f.s.set_playhead(Tick(4 * TICKS_PER_SECOND));
    f.s.execute("captions.add", json!({"text": "Two"})).unwrap();
    let before = snapshot(&f.s);
    let err = f.s.execute("captions.delete", json!({"captions": [first], "ripple": true})).unwrap_err().to_string();
    assert!(err.contains("only the Beat Sync track ripples"), "{err}");
    assert_eq!(snapshot(&f.s), before);
}

fn len_of(s: &Session, c: ClipId) -> Tick {
    v1(s).iter().find(|x| x.0 == c).map(|x| x.2 - x.1).unwrap()
}

#[test]
fn a_regular_trim_on_the_beat_sync_track_changes_the_clip_length() {
    let mut f = enabled(true);
    f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.photos[1], f.movie, f.photos[2]])})).unwrap();
    let rate = f.s.sequence_rate();
    let c = ids(&f.s);
    for (edge, frames) in [("out", 20), ("out", -5), ("in", -10), ("in", 4)] {
        let before = len_of(&f.s, c[0]);
        step(&mut f.s, "timeline.trim", json!({"clip": c[0].0, "edge": edge, "mode": "regular", "deltaFrames": frames}));
        assert_eq!(
            len_of(&f.s, c[0]),
            before - rate.tick_of(if edge == "in" { frames } else { -frames }),
            "{edge} {frames}: the photo gets the length it was dragged to"
        );
        assert!(overrides(&f.s).contains(&c[0]));
    }
    // a video: shortened, then lengthened back up to its media
    let full = len_of(&f.s, c[2]);
    step(&mut f.s, "timeline.trim", json!({"clip": c[2].0, "edge": "out", "mode": "regular", "deltaFrames": -30}));
    assert_eq!(len_of(&f.s, c[2]), full - rate.tick_of(30));
    step(&mut f.s, "timeline.trim", json!({"clip": c[2].0, "edge": "out", "mode": "regular", "deltaFrames": 60}));
    assert_eq!(len_of(&f.s, c[2]), full, "lengthened as far as its media goes");
}

#[test]
fn the_trim_drag_preview_lets_a_photo_grow_past_its_neighbour() {
    let mut f = enabled(true);
    f.s.execute("beatSync.populate", json!({"items": list(&f.photos)})).unwrap();
    let c = ids(&f.s);
    let want = f.s.sequence_rate().tick_of(20);
    let shown = crate::commands::trim_delta_linked(&f.s, c[0], filmcraft_edit::Edge::Out, filmcraft_edit::TrimMode::Regular, want, true).unwrap();
    assert_eq!(shown, want, "the drag shows the length the trim on release gives");
}

#[test]
fn a_plain_move_on_the_beat_sync_track_rearranges_and_keeps_every_clip() {
    let mut f = enabled(true);
    f.s.execute("beatSync.populate", json!({"items": list(&[f.photos[0], f.photos[1], f.movie, f.photos[2]])})).unwrap();
    let before = v1(&f.s);
    let c = ids(&f.s);
    // drop the last photo on the start of the second clip, without asking for an insert
    step(&mut f.s, "timeline.move", json!({"moves": [{"clip": c[3].0, "track": "V1", "time": before[1].1.0}]}));
    assert_eq!(ids(&f.s), vec![c[0], c[3], c[1], c[2]], "it goes between the clips; none is overwritten");
    // and into the middle of the video: after no cut of it
    let now = v1(&f.s);
    let movie_len = now[3].2 - now[3].1;
    step(&mut f.s, "timeline.move", json!({"moves": [{"clip": c[0].0, "track": "V1", "time": now[2].1.0}]}));
    let after = ids(&f.s);
    assert_eq!(after.len(), 4, "no clip is lost or cut: {after:?}");
    assert_eq!(len_of(&f.s, c[2]), movie_len, "the video keeps its length");
}

#[test]
fn without_beat_sync_a_regular_trim_is_blocked_by_the_next_clip() {
    let mut f = fixture(false);
    f.s.execute("timeline.place", json!({"items": list(&f.photos), "time": 0})).unwrap();
    let c = ids(&f.s);
    let before = v1(&f.s);
    f.s.execute("timeline.trim", json!({"clip": c[0].0, "edge": "out", "mode": "regular", "deltaFrames": 20})).unwrap();
    assert_eq!(v1(&f.s), before, "the next clip is in the way");
}

#[test]
fn populate_adds_the_project_selection() {
    let mut f = fixture(false);
    let spec = crate::commands::find("beatSync.populate").unwrap();
    assert_eq!(spec.menu, ["Sequence", "Beat Sync"]);
    assert_eq!(spec.label, "Add Selected Items to Beat Sync Track");
    f.s.state.project_selection = vec![f.photos[2], f.photos[0]];
    assert!(!f.s.is_enabled("beatSync.populate"), "Beat Sync is off");
    f.s.execute("beatSync.enable", json!({"on": true})).unwrap();
    assert!(f.s.is_enabled("beatSync.populate"));
    step(&mut f.s, "beatSync.populate", json!({}));
    let items: Vec<ItemId> = f.s.active_sequence().unwrap().video_tracks[0].items.iter().map(|i| i.item).collect();
    assert_eq!(items, vec![f.photos[2], f.photos[0]], "in selection order");
    f.s.state.project_selection.clear();
    assert!(!f.s.is_enabled("beatSync.populate"), "nothing selected");
}

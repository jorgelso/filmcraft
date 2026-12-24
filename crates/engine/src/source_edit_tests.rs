//! Source edits (`source_edit`): a trim or crop set on a project item reaches every timeline clip
//! of it, Beat Sync keeps its track packed through it, and each command is one undo step.

use filmcraft_project::{ClipId, ItemId, SourceCrop, TrackItem};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use serde_json::json;

use crate::Session;
use crate::media_test_util::tmp_dir;

struct Fixture {
    s: Session,
    photos: Vec<ItemId>,
    movie: ItemId,
}

/// A 30 fps sequence (V1, V2, A1, A2) in the demo project, two imported photos and a movie with
/// picture and sound.
fn fixture() -> Fixture {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    let movie = s.project.items.values().find(|i| i.has_video() && i.has_audio() && i.as_media().is_some()).map(|i| i.id).unwrap();
    s.execute("file.newSequence", json!({"name": "Source", "fps": 30.0, "video": 2, "audio": 2})).unwrap();
    let dir = tmp_dir("source-edit");
    let paths: Vec<String> = ["alpha", "bravo"]
        .iter()
        .map(|n| {
            let p = dir.join(format!("{n}.png"));
            image::RgbaImage::from_pixel(16, 16, image::Rgba([40, 200, 40, 255])).save(&p).unwrap();
            p.to_string_lossy().into_owned()
        })
        .collect();
    let r = s.execute("file.import", json!({"paths": paths})).unwrap();
    let photos = r["items"].as_array().unwrap().iter().map(|v| ItemId(v.as_u64().unwrap())).collect();
    Fixture { s, photos, movie }
}

/// Beat Sync on at 120 BPM with photo, movie, photo on V1.
fn montage() -> Fixture {
    let mut f = fixture();
    f.s.execute("beatSync.enable", json!({"on": true})).unwrap();
    f.s.execute("beatSync.populate", json!({"items": [f.photos[0].0, f.movie.0, f.photos[1].0]})).unwrap();
    f
}

fn v1(s: &Session) -> Vec<TrackItem> {
    s.active_sequence().unwrap().video_tracks[0].items.clone()
}

fn clip(s: &Session, id: ClipId) -> TrackItem {
    s.active_sequence().unwrap().find_item(id).unwrap().1.clone()
}

fn crop_of(i: &TrackItem) -> Option<SourceCrop> {
    let e = i.effect("crop")?;
    let side = |k: &str| e.f64_at(k, Tick::ZERO);
    Some(SourceCrop { left: side("left"), top: side("top"), right: side("right"), bottom: side("bottom"), zoom: false })
}

fn secs(n: i64) -> i64 {
    n * TICKS_PER_SECOND
}

#[test]
fn trimming_a_video_in_the_project_shortens_its_clip_and_beat_sync_repacks() {
    let mut f = montage();
    let before = v1(&f.s);
    let project = serde_json::to_string(&*f.s.project).unwrap();
    let steps = f.s.history.undo.len();
    let r = f.s.execute("sourceEdit.set", json!({"item": f.movie.0, "in": secs(1), "out": secs(2)})).unwrap();
    assert_eq!(f.s.history.undo.len(), steps + 1, "one undo step");
    assert_eq!(r["skipped"], json!(0));
    let after = v1(&f.s);
    let q = f.s.active_sequence().unwrap();
    q.check().unwrap();
    assert!(after[1].duration < before[1].duration, "the video clip got shorter");
    let mark_in = Tick(r["in"].as_i64().unwrap());
    assert!(mark_in > Tick::ZERO);
    assert_eq!(after[1].source_in, mark_in, "and starts on the new In");
    assert_eq!(after[1].start, after[0].end(), "the track stays packed");
    assert_eq!(after[2].start, after[1].end(), "the track stays packed");
    assert!(after[2].end() < before[2].end(), "the photo after it moved up");
    assert_eq!(after[2].end().0 % (TICKS_PER_SECOND / 2), 0, "and still ends on a beat");
    let sound: Vec<&TrackItem> = q.audio_tracks.iter().flat_map(|t| &t.items).filter(|a| a.link == after[1].link).collect();
    assert!(!sound.is_empty());
    for a in sound {
        assert_eq!((a.start, a.duration, a.source_in), (after[1].start, after[1].duration, after[1].source_in), "the linked sound follows its picture");
    }
    f.s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(serde_json::to_string(&*f.s.project).unwrap(), project, "undo restores everything");
}

#[test]
fn widening_the_trim_again_gives_the_clip_its_media_back() {
    let mut f = montage();
    let before = v1(&f.s);
    f.s.execute("sourceEdit.set", json!({"item": f.movie.0, "in": secs(1), "out": secs(2)})).unwrap();
    f.s.execute("sourceEdit.reset", json!({"item": f.movie.0})).unwrap();
    let after = v1(&f.s);
    let span = |v: &[TrackItem]| v.iter().map(|i| (i.start, i.duration, i.source_in)).collect::<Vec<_>>();
    assert_eq!(span(&after), span(&before));
}

#[test]
fn a_clip_showing_part_of_the_item_is_only_cut_back_where_it_reaches_outside() {
    let mut f = fixture();
    f.s.execute("timeline.place", json!({"item": f.movie.0, "track": "V2", "time": 0})).unwrap();
    let whole = f.s.active_sequence().unwrap().video_tracks[1].items[0].clone();
    // a second clip of the same item right after it, showing only its third second
    f.s.execute("project.setMarks", json!({"item": f.movie.0, "in": secs(2), "out": secs(3)})).unwrap();
    f.s.execute("timeline.place", json!({"item": f.movie.0, "track": "V2", "time": whole.end().0})).unwrap();
    f.s.execute("project.setMarks", json!({"item": f.movie.0, "in": null, "out": null})).unwrap();
    let part = f.s.active_sequence().unwrap().video_tracks[1].items[1].clone();
    let r = f.s.execute("sourceEdit.set", json!({"item": f.movie.0, "in": secs(1)})).unwrap();
    let mark_in = Tick(r["in"].as_i64().unwrap());
    let (w, p) = (clip(&f.s, whole.id), clip(&f.s, part.id));
    assert_eq!((w.start, w.source_in), (whole.start, mark_in), "the whole clip follows the new In and stays where it starts");
    assert!(w.duration < whole.duration);
    assert_eq!((p.start, p.source_in, p.duration), (part.start, part.source_in, part.duration), "the part inside the new range is left alone");
    // back to the whole item: the first clip may not grow into the second
    f.s.execute("sourceEdit.set", json!({"item": f.movie.0, "in": secs(3)})).unwrap();
    f.s.execute("sourceEdit.set", json!({"item": f.movie.0, "in": null})).unwrap();
    f.s.active_sequence().unwrap().check().unwrap();
    assert!(clip(&f.s, whole.id).end() <= clip(&f.s, part.id).start);
}

#[test]
fn a_crop_set_in_the_project_shows_on_every_clip_now_and_later() {
    let mut f = montage();
    let photo = f.photos[0];
    let want = SourceCrop { left: 10.0, top: 0.0, right: 25.0, bottom: 5.0, zoom: false };
    f.s.execute("sourceEdit.set", json!({"item": photo.0, "crop": {"left": 10, "right": 25, "bottom": 5}})).unwrap();
    let first = v1(&f.s)[0].clone();
    assert_eq!(crop_of(&first), Some(want));
    assert_eq!(crop_of(&v1(&f.s)[2]), None, "other items are not cropped");
    // a clip of the item edited in afterwards carries the crop too
    f.s.execute("beatSync.populate", json!({"items": [photo.0]})).unwrap();
    assert_eq!(crop_of(v1(&f.s).last().unwrap()), Some(want));
    // the clip's Crop effect follows the item: a change made on the clip does not stay
    f.s.execute("effects.setParam", json!({"clip": first.id.0, "effect": "crop", "param": "left", "value": 60.0})).unwrap();
    assert_eq!(crop_of(&clip(&f.s, first.id)), Some(want));
    // no crop on the item: the effect goes away again
    f.s.execute("sourceEdit.set", json!({"item": photo.0, "crop": null})).unwrap();
    assert!(v1(&f.s).iter().all(|i| i.effect("crop").is_none()));
    assert!(f.s.project.source_crops.is_empty());
}

#[test]
fn edits_that_make_no_sense_are_refused_and_change_nothing() {
    let mut f = montage();
    let project = serde_json::to_string(&*f.s.project).unwrap();
    let (photo, movie) = (f.photos[0].0, f.movie.0);
    for bad in [
        json!({"item": photo, "in": secs(1)}),
        json!({"item": movie, "in": secs(2), "out": secs(1)}),
        json!({"item": movie, "out": secs(100_000)}),
        json!({"item": photo, "crop": {"left": 60, "right": 60}}),
        json!({"item": photo, "crop": {"top": -5}}),
    ] {
        assert!(f.s.execute("sourceEdit.set", bad.clone()).is_err(), "{bad}");
    }
    assert_eq!(serde_json::to_string(&*f.s.project).unwrap(), project);
}

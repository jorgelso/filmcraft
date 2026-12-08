//! Beat Sync in the Timeline: the toolbar toggle turns it on and shows the beat grid; a tempo
//! region's end dragged in the tempo band is one `beatSync.editRegion` undo step and stops at the
//! next region; Escape cancels a region drag; the tempo dialog sets the tempo; the clip menu's
//! Reset Beat Duration gives a photo back to the grid.

use crate::support::{Drive, Launch, driver};
use egui::pos2;
use filmcraft_project::{ClipId, TempoRegion};
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use filmcraft_ui_egui::panels::timeline::Drag;
use serde_json::json;

driver!(Driver);

impl Driver {
    fn sync(&mut self) -> Option<filmcraft_project::BeatSync> {
        self.app().session.active_sequence().and_then(|q| q.beat_sync.clone())
    }

    fn region(&mut self, id: u64) -> TempoRegion {
        self.sync().and_then(|b| b.regions.iter().find(|r| r.id.0 == id).copied()).expect("region")
    }

    fn undo_len(&mut self) -> usize {
        self.app().session.history.undo.len()
    }

    fn send(&mut self, e: egui::Event) {
        self.harness.input_mut().events.push(e);
        self.frames(1);
    }

    /// Beat Sync on with two tempo regions, [2 s, 4 s) and [6 s, 8 s); snapping off.
    fn with_regions() -> (Self, u64, u64) {
        let mut d = Self::demo_snap_off();
        d.exec("beatSync.enable", json!({"on": true}));
        let s = TICKS_PER_SECOND;
        let a = d.exec("beatSync.addRegion", json!({"start": 2 * s, "end": 4 * s, "bpm": 90.0}))["id"].as_u64().unwrap();
        let b = d.exec("beatSync.addRegion", json!({"start": 6 * s, "end": 8 * s, "bpm": 150.0}))["id"].as_u64().unwrap();
        d.frames(3);
        (d, a, b)
    }
}

#[test]
fn the_toolbar_toggle_turns_beat_sync_on_and_shows_the_grid() {
    let mut d = Driver::demo();
    assert!(!d.has("timeline.beatGrid"), "no grid while Beat Sync is off");
    assert!(!d.has("timeline.beatSync.bpm"));
    d.click("timeline.toggle.beatSync");
    assert!(d.sync().is_some_and(|b| b.enabled), "the toggle runs beatSync.enable: {}", d.app().ui.status);
    d.frames(2);
    assert!(d.has("timeline.beatGrid"), "the grid shows once Beat Sync is on");
    assert!(d.has("timeline.tempoBand"), "and the tempo band");
    let bpm = d.find_element("timeline.beatSync.bpm").expect("the tempo readout");
    assert!(bpm["label"].as_str().is_some_and(|l| l.contains("BPM")), "{bpm}");
    // a second click turns it off again
    d.click("timeline.toggle.beatSync");
    d.frames(2);
    assert!(d.sync().is_some_and(|b| !b.enabled));
    assert!(!d.has("timeline.beatGrid"));
}

#[test]
fn dragging_a_tempo_region_end_is_one_undo_step_and_stops_at_the_next_region() {
    let (mut d, a, b) = Driver::with_regions();
    let before = d.region(a);
    let next = d.region(b);
    let undo = d.undo_len();
    let out = d.expect_rect(&format!("timeline.tempoRegion.{a}.out"));
    let body = d.expect_rect(&format!("timeline.tempoRegion.{a}"));
    let (x, y) = (out[0] + out[2] / 2.0, out[1] + out[3] / 2.0);
    let hit = d.ok("ui.timeline.hit", json!({"x": x, "y": y}));
    assert_eq!((hit["hit"].as_str(), hit["region"].as_u64(), hit["edge"].as_str()), (Some("tempoRegion"), Some(a), Some("Out")), "{hit}");
    // far past the next region's start
    d.ok("ui.drag", json!({"from": {"x": x, "y": y}, "to": {"x": x + body[2] * 3.0, "y": y}, "steps": 10}));
    d.frames(3);
    let after = d.region(a);
    assert_eq!(after.start, before.start, "the start stays");
    assert!(after.end > before.end, "the end moved right");
    assert_eq!(after.end, next.start, "and stopped where the next region starts");
    assert_eq!(d.undo_len(), undo + 1, "one undo step");
    assert_eq!(d.app().session.history.undo.last().map(|u| u.0.clone()).as_deref(), Some("Edit Tempo Region"));
    d.exec("edit.undo", json!({}));
    assert_eq!(d.region(a), before, "undo puts it back");
}

#[test]
fn escape_cancels_a_tempo_region_drag() {
    let (mut d, a, _) = Driver::with_regions();
    let before = d.region(a);
    let undo = d.undo_len();
    let body = d.expect_rect(&format!("timeline.tempoRegion.{a}"));
    let from = pos2((body[0] + body[2] / 2.0) as f32, (body[1] + body[3] / 2.0) as f32);
    let to = pos2(from.x + 60.0, from.y);
    d.send(egui::Event::PointerMoved(from));
    d.send(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    for i in 1..=10 {
        d.send(egui::Event::PointerMoved(from.lerp(to, i as f32 / 10.0)));
    }
    assert!(matches!(d.app().tl.drag, Some(Drag::TempoRegion { .. })), "the region is being dragged");
    d.send(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
    assert!(d.app().tl.drag.is_none(), "Escape ends the drag");
    d.send(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    d.frames(2);
    assert_eq!(d.region(a), before, "the region stays where it was");
    assert_eq!(d.undo_len(), undo, "and nothing was committed");
}

#[test]
fn the_tempo_dialog_sets_the_tempo() {
    let mut d = Driver::demo();
    d.exec("beatSync.enable", json!({"on": true}));
    d.frames(2);
    let was = d.sync().unwrap().bpm;
    d.click("timeline.beatSync.bpm");
    assert_eq!(d.app().ui.clip_dialog.as_ref().map(|c| c.command.clone()).as_deref(), Some("beatSync.setBpm"), "the readout opens the tempo dialog");
    let seeded = d.app().ui.clip_dialog.as_ref().unwrap().params["bpm"].as_f64().unwrap();
    assert!((seeded - was.as_f64()).abs() < 1e-9, "seeded with the current tempo");
    d.ok("ui.set", json!({"clipDialog": {"bpm": 97.5}}));
    d.frames(2);
    d.click("beatSyncTempo.ok");
    assert!(d.app().ui.clip_dialog.is_none(), "OK closes it");
    let now = d.sync().unwrap().bpm;
    assert_ne!(now, was);
    assert!((now.as_f64() - 97.5).abs() < 1e-9, "{now:?}");
    let label = d.find_element("timeline.beatSync.bpm").unwrap()["label"].as_str().unwrap().to_string();
    assert!(label.starts_with("97.5"), "the readout follows: {label}");
}

#[test]
fn reset_beat_duration_in_the_clip_menu_gives_a_photo_back_to_the_grid() {
    let mut d = Driver::demo();
    d.exec("file.newSequence", json!({"name": "Beat", "fps": 30.0, "video": 2, "audio": 2}));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([200, 40, 40, 255])).save(&path).unwrap();
    let r = d.exec("file.import", json!({"paths": [path.to_string_lossy()]}));
    let item = r["items"][0].as_u64().unwrap();
    d.exec("beatSync.enable", json!({"on": true}));
    let clip = d.exec("beatSync.populate", json!({"items": [item]}))["clips"][0].as_u64().unwrap();
    let auto = d.app().session.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.duration;
    d.exec("beatSync.setPhotoDuration", json!({"clips": [clip], "duration": {"frame": 7}}));
    d.ok("ui.menu.invoke", json!({"id": "view.zoomToSequence"}));
    d.frames(60);
    let pin = format!("timeline.clip.{clip}.beatOverride");
    assert!(d.has(&pin), "a photo with its own duration shows the pin");
    let pinned = d.app().session.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.duration;
    assert_ne!(pinned, auto, "its own duration replaced the grid's");

    d.ok("ui.click", json!({"id": format!("timeline.clip.{clip}"), "button": "right"}));
    d.frames(2);
    // near the top of the clip menu, on screen without scrolling it
    let entry = d.expect_rect("timeline.clipMenu.beatSync.resetPhotoDuration");
    let window = d.harness.ctx.content_rect();
    assert!(entry[1] + entry[3] <= f64::from(window.max.y), "Reset Beat Duration is on screen: {entry:?}");
    d.click("timeline.clipMenu.beatSync.resetPhotoDuration");
    assert!(d.sync().unwrap().overrides.is_empty(), "the override is gone: {}", d.app().ui.status);
    let now = d.app().session.active_sequence().unwrap().find_item(ClipId(clip)).unwrap().1.duration;
    assert_eq!(now, auto, "the photo is sized by the grid again");
    assert!(now > Tick::ZERO);
    d.frames(2);
    assert!(!d.has(&pin), "and the pin is gone");
}

/// A mouse drag of a region selects it without taking the keyboard: the app's shortcuts keep
/// working (Cmd+Z undoes the drag, Space plays), and Delete removes the selected region.
#[test]
fn shortcuts_work_after_dragging_a_tempo_region() {
    let (mut d, a, b) = Driver::with_regions();
    let before = d.region(a);
    let body = d.expect_rect(&format!("timeline.tempoRegion.{a}"));
    let (x, y) = (body[0] + body[2] / 2.0, body[1] + body[3] / 2.0);
    d.ok("ui.drag", json!({"from": {"x": x, "y": y}, "to": {"x": x - body[2] / 4.0, "y": y}, "steps": 8}));
    d.frames(3);
    assert_ne!(d.region(a), before, "the drag moved the region");
    d.ok("ui.key", json!({"key": "Cmd+Z"}));
    d.frames(2);
    assert_eq!(d.region(a), before, "Cmd+Z undid the drag");
    assert!(!d.harness.state().playback.playing);
    d.ok("ui.key", json!({"key": "Space"}));
    d.frames(2);
    assert!(d.harness.state().playback.playing, "Space plays");
    d.ok("ui.key", json!({"key": "Space"}));
    d.frames(2);
    // Delete removes the region the drag selected, not the clips
    let clips = d.app().session.active_sequence().unwrap().video_tracks[0].items.len();
    d.ok("ui.key", json!({"key": "Delete"}));
    d.frames(2);
    let sync = d.sync().unwrap();
    assert!(sync.region(filmcraft_project::TempoRegionId(a)).is_none(), "the selected region is gone");
    assert!(sync.region(filmcraft_project::TempoRegionId(b)).is_some(), "the other stays");
    assert_eq!(d.app().session.active_sequence().unwrap().video_tracks[0].items.len(), clips, "no clip was cleared");
}

/// Neither the Beat Sync toggle nor the tempo readout sits over a track header, and the top video
/// track's header is inside the tracks area at the default scroll. Beat Sync off costs the tracks
/// no space: they start where they do in a sequence that never had Beat Sync; only turning it on
/// (the tempo band) moves them down.
#[test]
fn the_beat_sync_controls_leave_the_track_headers_clear() {
    let mut d = Driver::demo();
    d.exec("file.newSequence", json!({"name": "Beat", "fps": 30.0, "video": 2, "audio": 2}));
    d.frames(3);
    let never = crate::support::egui_rect(d.expect_rect("timeline.tracks")).min.y;
    let mut tops = Vec::new();
    for on in [true, false] {
        d.exec("beatSync.enable", json!({"on": on}));
        d.frames(3);
        let tracks = crate::support::egui_rect(d.expect_rect("timeline.tracks"));
        tops.push(tracks.min.y);
        let mut controls = vec![crate::support::egui_rect(d.expect_rect("timeline.toggle.beatSync"))];
        if on {
            controls.push(crate::support::egui_rect(d.expect_rect("timeline.beatSync.bpm")));
        }
        for e in d.elements("timeline.track.") {
            let r = crate::support::egui_rect(crate::support::rect_of(&e));
            for c in &controls {
                assert!(!c.intersects(r), "Beat Sync on={on}: {c:?} overlaps {}", e["id"]);
            }
        }
        for c in &controls {
            assert!(c.max.y <= tracks.min.y, "Beat Sync on={on}: {c:?} stays above the tracks {tracks:?}");
        }
        let header = crate::support::egui_rect(d.expect_rect("timeline.track.V2.color"));
        let row = d.app().tl.layout.as_ref().unwrap().rows.iter().find(|r| r.kind == filmcraft_project::TrackKind::Video && r.index == 1).unwrap().rect;
        assert!(row.min.y >= tracks.min.y - 0.5, "Beat Sync on={on}: the top video track starts inside the tracks area ({row:?} vs {tracks:?})");
        assert!((header.height() - row.height()).abs() < 0.5, "Beat Sync on={on}: its whole header shows: {header:?} vs {row:?}");
    }
    assert!(tops[0] > never, "on, the tempo band takes room above the tracks");
    assert!((tops[1] - never).abs() < 0.5, "off, the tracks start where they did without Beat Sync");
}

/// "Add Tempo Region from In to Out…" seeds the region from the In mark to the Out mark's time.
#[test]
fn a_region_from_in_to_out_ends_at_the_out_mark() {
    let mut d = Driver::demo();
    d.exec("beatSync.enable", json!({"on": true}));
    d.exec("markers.markIn", json!({"frame": 30}));
    d.exec("markers.markOut", json!({"frame": 90}));
    d.frames(2);
    let ruler = d.expect_rect("timeline.ruler");
    d.ok("ui.click", json!({"x": ruler[0] + ruler[2] * 0.8, "y": ruler[1] + ruler[3] / 2.0, "button": "right"}));
    d.frames(2);
    d.click("timeline.rulerMenu.beatSync.fromInOut");
    let p = d.app().ui.clip_dialog.as_ref().expect("the Add Tempo Region dialog").params.clone();
    assert_eq!((p["startFrame"].as_i64(), p["endFrame"].as_i64()), (Some(30), Some(90)), "{p}");
    d.click("addTempoRegion.ok");
    let q = d.app().session.active_sequence().unwrap().clone();
    let r = q.beat_sync.as_ref().unwrap().regions[0];
    assert_eq!((Some(r.start), Some(r.end)), (q.mark_in, q.mark_out), "the region spans In to Out as the marks stand");
}

/// A photo too narrow for its name still shows the pin, and one too narrow for the pin still has
/// its automation entry.
#[test]
fn a_short_photo_with_its_own_duration_keeps_its_pin() {
    let mut d = Driver::demo();
    d.exec("file.newSequence", json!({"name": "Beat", "fps": 30.0, "video": 2, "audio": 2}));
    let dir = tempfile::tempdir().unwrap();
    let paths: Vec<String> = ["a", "b"]
        .iter()
        .map(|n| {
            let path = dir.path().join(format!("{n}.png"));
            image::RgbaImage::from_pixel(16, 16, image::Rgba([40, 200, 40, 255])).save(&path).unwrap();
            path.to_string_lossy().into_owned()
        })
        .collect();
    let items: Vec<u64> = d.exec("file.import", json!({"paths": paths}))["items"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    d.exec("beatSync.enable", json!({"on": true}));
    let clips = d.exec("beatSync.populate", json!({"items": items}))["clips"].clone();
    let clip = clips[0].as_u64().unwrap();
    d.exec("beatSync.setPhotoDuration", json!({"clips": [clip], "duration": {"frame": 6}}));
    let pin = format!("timeline.clip.{clip}.beatOverride");
    let body = format!("timeline.clip.{clip}");
    for pps in [150.0, 80.0, 20.0] {
        d.ok("ui.set", json!({"timeline": {"pps": pps, "scroll": 0.0}}));
        d.frames(30);
        let b = d.expect_rect(&body);
        let p = d.element_rect(&pin).unwrap_or_else(|| panic!("no pin entry for a {}-point-wide photo", b[2]));
        let (b, p) = (crate::support::egui_rect(b), crate::support::egui_rect(p));
        assert!(b.expand(0.5).contains_rect(p), "the pin is on its clip: {p:?} in {b:?}");
    }
}

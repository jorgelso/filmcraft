//! Edit Source Clip: the menu command opens the editor on the selected project item; Done sends
//! the draft as one `sourceEdit.set` undo step that reaches the item's timeline clips; Cancel
//! changes nothing.

use crate::support::{Drive, Launch, driver};
use filmcraft_project::{ClipId, ItemId};
use filmcraft_time::Tick;
use serde_json::json;

driver!(Driver);

impl Driver {
    /// A video file of the demo project that the open sequence uses, and one of its clips.
    fn used_video(&mut self) -> (ItemId, ClipId) {
        let s = &self.app().session;
        let q = s.active_sequence().expect("a sequence");
        let is_video = |id: ItemId| {
            s.project.item(id).and_then(|i| i.as_media()).is_some_and(|m| m.info.has_video() && !matches!(m.info.kind, filmcraft_media::MediaKind::Still))
        };
        q.video_tracks.iter().flat_map(|t| &t.items).find(|i| is_video(i.item)).map(|i| (i.item, i.id)).expect("a video clip in the demo sequence")
    }

    fn crop_left(&mut self, clip: ClipId) -> Option<f64> {
        let q = self.app().session.active_sequence()?;
        q.find_item(clip)?.1.effect("crop").map(|e| e.f64_at("left", Tick::ZERO))
    }
}

#[test]
fn done_sends_the_draft_to_every_clip_and_cancel_changes_nothing() {
    let mut d = Driver::demo();
    let (item, clip) = d.used_video();
    d.exec("project.select", json!({"items": [item.0]}));
    d.menu("sourceEdit.set");
    assert!(d.app().ui.source_editor.is_some(), "the menu command opens the editor: {}", d.app().ui.status);
    for id in ["sourceEditor.preview", "sourceEditor.trim", "sourceEditor.in", "sourceEditor.out", "sourceEditor.left", "sourceEditor.apply"] {
        assert!(d.has(id), "{id}: {:?}", d.app().ui.source_editor);
    }
    // Cancel: the draft is dropped
    d.app().ui.source_editor.as_mut().unwrap().crop.left = 30.0;
    let steps = d.app().session.history.undo.len();
    d.click("sourceEditor.cancel");
    assert!(d.app().ui.source_editor.is_none());
    assert_eq!(d.app().session.history.undo.len(), steps);
    assert_eq!(d.crop_left(clip), None);
    // Done: one undo step, the clip shows the crop and the item has the trim
    d.menu("sourceEdit.set");
    let mark = {
        let draft = d.app().ui.source_editor.as_mut().expect("the editor");
        draft.crop.left = 20.0;
        draft.mark_in = Tick(draft.frame.0 * 5);
        draft.mark_in
    };
    d.click("sourceEditor.apply");
    assert!(d.app().ui.source_editor.is_none(), "Done closes the editor: {}", d.app().ui.status);
    assert_eq!(d.app().session.history.undo.len(), steps + 1);
    assert_eq!(d.crop_left(clip), Some(20.0));
    assert_eq!(d.app().session.project.item(item).and_then(|i| i.as_media()).and_then(|m| m.mark_in), Some(mark));
    let source_in = d.app().session.active_sequence().and_then(|q| q.find_item(clip).map(|c| c.1.source_in)).unwrap();
    assert!(source_in >= mark, "the clip shows nothing from before the new start");
}

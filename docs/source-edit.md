# Edit Source Clip

Trim and crop a photo or video once, on the project item, and every timeline clip of that item
follows. With [Beat Sync](beat-sync.md) on, the Beat Sync track is packed again after each change.

## Using it

1. In the Project panel, right-click a photo or video and choose **Edit Source Clip…** (or select
   it and use Clip ▸ Edit Source Clip…).
2. **Trim** (videos): drag the start or the end of the bar under the picture, or type Start and
   End. The Look at slider only moves the picture.
3. **Crop**: drag an edge of the frame in the picture, or type Left, Right, Top and Bottom.
   *Enlarge what is left to fill the frame* stretches the kept part over the whole picture.
4. **Done** applies everything as one undo step. Reset gives the whole, uncropped item back;
   Clip ▸ Reset Source Clip Edit does the same without the dialog.

## Rules

- The trim is the item's In and Out, the same marks the Source monitor sets, so clips added later
  start out trimmed.
- A timeline clip that showed the whole item shows the whole new range. A clip that showed a part
  of it (a razor cut, a hand trim) is only cut back where it reaches outside the new range.
- A clip keeps its start. On the Beat Sync track the clips after it move up or down and photos
  stay on the beat; on other tracks a clip that gets longer stops at the next clip.
- Clips at another speed, reversed or frame-held keep their length.
- The crop is the clip's Crop effect. While the item has a crop, the Crop effect of its clips
  always shows it: change it in Edit Source Clip, not on the clip.
- A photo has no length to trim; its duration is set on the timeline.

## Commands

`sourceEdit.set {item, in, out, crop}`, `sourceEdit.reset {item}`, `sourceEdit.inspect {item}`
(`crates/engine/src/source_edit.rs`).

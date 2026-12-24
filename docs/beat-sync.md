# Beat Sync

Beat Sync lays the clips of one video track out on a musical beat grid, for photo and video
montages cut to music. It is a mode of the ordinary timeline, not a separate editor: every
existing edit still works, and after each edit the Beat Sync track is laid out again in the same
undo step.

## Using it

1. Put the song on an audio track.
2. Turn on **Sequence ▸ Beat Sync ▸ Beat Sync** (or the Beat Sync button at the end of the
   Timeline's timecode row) and set the tempo (the BPM chip that appears under it, or
   `beatSync.setBpm`).
3. If the song does not start on a beat at 0, put the playhead on its first beat and choose
   **Set First Beat at Playhead** (`beatSync.setOffset`).
4. Select photos and videos in the Project panel and choose **Sequence ▸ Beat Sync ▸ Add Selected
   Items to Beat Sync Track** (`beatSync.populate`; any number, one undo step), or edit the track
   as usual.
5. For faster or slower pacing in part of the song, right-click the tempo band above the ruler and
   add a tempo region (**Add Tempo Region from In to Out** uses the marked range); drag its body
   or ends, double-click it to change its tempo, Delete removes it.
6. To hold a photo longer or shorter, drag its edge or right-click it and choose **Photo Beat
   Duration…**; a pin marks it. **Reset Beat Duration** returns it to the grid.

Turning Beat Sync off keeps the arrangement as it is.

## Rules

- A beat lasts `60 / BPM` seconds. Beat boundaries are computed from their beat number with exact
  integer math and rounded to the nearest frame, so they never drift, however long the sequence.
- The default grid has a beat at the first-beat offset and every beat before and after it.
- A tempo region `[start, end)` has its own tempo; inside it, beats count from its start. Its start
  and end are always boundaries, default beats inside it are not, and outside regions the default
  grid keeps the song's phase. Regions are fixed timeline times (moments in the song): edits never
  move them. Regions never overlap.
- Clips of the Beat Sync track (the first video track unless set) are packed end to end from the
  first beat, in their order, with no gaps.
  - A photo lasts one beat. After a clip that ends between beats, the next photo runs to the next
    boundary plus one more beat of whichever grid applies there, which brings the sequence back
    on the beat.
  - Videos, graphics and other clips keep their duration and trims; only their position changes.
  - A photo whose duration you set (trimming it, the Photo Beat Duration dialog,
    `beatSync.setPhotoDuration`) keeps that duration; **Reset Beat Duration** returns it to the
    grid. Cutting a photo with the razor keeps both pieces' durations.
- Linked sound moves with its picture. Background music and every clip not linked to a Beat Sync
  clip stay where they are: while Beat Sync is on only the Beat Sync track ripples, and edits that
  would cut or shift other tracks (Lift, Extract, Close Gap across all tracks, ripple edits off the
  Beat Sync track, Automate to Sequence) are refused with a message saying what to do instead.
- Moving or dropping a clip onto the Beat Sync track puts it between the clips there; it never
  overwrites one. Dragging a clip's edge changes its length and the clips after it follow.
- An edit that would move a clip on a locked track is refused.

## Automation

`beatSync.enable`, `setBpm`, `setOffset`, `setTrack`, `populate`, `addRegion`, `editRegion`,
`deleteRegion`, `setPhotoDuration`, `resetPhotoDuration`, and the query `beatSync.inspect`
(settings, regions, overrides and the beat boundaries in a range). `commands` lists their
parameters.

## Code

- `crates/project/src/beat_sync.rs`: the saved settings (`Sequence.beat_sync`).
- `crates/edit/src/beat.rs`: the beat grid (`TempoMap`) and the layout, pure and property tested.
- `crates/engine/src/beat_sync.rs`: the commands and the relayout run from `Session::edit`.
- `crates/ui-egui/src/panels/timeline/beat.rs`: the toggle, beat grid, tempo band and regions.

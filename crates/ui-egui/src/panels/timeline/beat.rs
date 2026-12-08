//! Beat Sync in the Timeline (`plan/beat-sync.md`, engine `beat_sync`): the toolbar's Beat Sync
//! toggle and tempo readout, the beat grid across the tracks, the tempo band above the ruler with
//! its tempo regions, beat lines as snap targets, and the pin on photos with their own duration.
//!
//! Everything here reads the active sequence's `beat_sync` and changes it only through the
//! `beatSync.*` engine commands, one command per gesture (a region drag commits one
//! `beatSync.editRegion` on release, as the work area bar does).
//!
//! Automation ids: `timeline.toggle.beatSync`, `timeline.beatSync.bpm`, `timeline.beatGrid`,
//! `timeline.tempoBand`, `timeline.tempoRegion.<id>` (with `.in` / `.out` for its end zones),
//! `timeline.tempoRegionMenu.<setTempo|delete>`, `timeline.tempoBandMenu.<fromInOut|add>`,
//! `timeline.rulerMenu.beatSync.addRegion`, `timeline.clipMenu.beatSync.<setPhotoDuration|resetPhotoDuration>`
//! and `timeline.clip.<id>.beatOverride` (the pin).

use egui::{Id, Modifiers, Role, WidgetInfo};
use filmcraft_edit::Edge;
use filmcraft_edit::beat::TempoMap;
use filmcraft_project::{BeatSync, Bpm, TempoRegion, TempoRegionId};

use super::layout::Layout;
use super::snap::snap_skipping;
use super::{
    ClipId, CursorIcon, Drag, EDGE_PX, FilmcraftApp, Icon, Rect, SNAP_PX, Sense, Sequence, Stroke, Tick, Tokens, TrackItem, format_time, icons, json, pos2,
    vec2,
};

/// Height of the tempo band above the ruler, and of the tempo readout's row under the toolbar.
pub(super) const TEMPO_H: f32 = 16.0;
/// Width the Beat Sync toggle takes at the end of the timecode row.
pub(super) const TOGGLE_W: f32 = 26.0;
/// Beat lines closer together than this (points) are thinned: the next one drawn is the first at
/// least this far from the last.
const MIN_BEAT_PX: f32 = 5.0;
/// Most beat boundaries looked at for snapping near the pointer.
const SNAP_BEATS: usize = 32;

/// The Beat Sync settings of `seq` when Beat Sync is on.
pub(super) fn active(seq: &Sequence) -> Option<&BeatSync> {
    seq.beat_sync.as_ref().filter(|b| b.enabled)
}

/// A tempo as people write it: "120", "128.5".
pub(crate) fn bpm_number(bpm: Bpm) -> String {
    let s = format!("{:.3}", bpm.as_f64());
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// "120 BPM".
pub(crate) fn bpm_text(bpm: Bpm) -> String {
    tlf!("{bpm} BPM", bpm = bpm_number(bpm))
}

/// The band the tempo regions sit in: right above the ruler.
fn band_rect(layout: &Layout) -> Rect {
    let r = layout.ruler;
    Rect::from_min_max(pos2(r.min.x, r.min.y - TEMPO_H), pos2(r.max.x, r.min.y))
}

/// A change made away from the keyboard focus, for the status bar's live region.
fn announce(app: &mut FilmcraftApp, text: String) {
    app.ui.status = text;
}

/// Run `cmd`; an error goes to the status bar. Whether it ran.
fn run(app: &mut FilmcraftApp, cmd: &str, params: serde_json::Value) -> bool {
    match app.session.execute(cmd, params) {
        Ok(_) => true,
        Err(e) => {
            app.ui.status = e.to_string();
            false
        }
    }
}

// ---------- beat grid ----------

/// The beat lines across the tracks, in the visible range only: one boundary query per line drawn,
/// at most one line every [`MIN_BEAT_PX`]. Remembers their x for the ticks in the tempo band.
pub(super) fn draw_grid(app: &mut FilmcraftApp, painter: &egui::Painter, seq: &Sequence, layout: &Layout) {
    app.tl.beat_xs.clear();
    let Some(sync) = active(seq) else { return };
    let c = layout.content;
    let map = TempoMap::new(sync, seq.settings.frame_rate);
    let end = layout.tick_at(c.max.x);
    let mut at = layout.tick_at(c.min.x).max(Tick::ZERO) - Tick(1);
    let mut xs = Vec::new();
    while let Some(b) = map.checked_next_boundary(at) {
        if b > end {
            break;
        }
        let x = layout.x_of(b);
        xs.push(x);
        // the next line at least MIN_BEAT_PX on (and always later than this one)
        at = layout.tick_at(x + MIN_BEAT_PX).max(b + Tick(1)) - Tick(1);
        if xs.len() > (c.width() / MIN_BEAT_PX) as usize + 2 {
            break;
        }
    }
    let t = app.tokens;
    let p = painter.with_clip_rect(c);
    for &x in &xs {
        p.line_segment([pos2(x, c.min.y), pos2(x, c.max.y)], Stroke::new(1.0, t.beat_line));
    }
    app.auto.add("timeline.beatGrid", c, &tlf!("Beat grid, {bpm}", bpm = bpm_text(sync.bpm)));
    app.tl.beat_xs = xs;
}

/// Beat boundaries within `SNAP_PX` of `t` (none with Beat Sync off): snap targets near the
/// pointer, never the whole grid.
pub(super) fn snap_targets(seq: &Sequence, layout: &Layout, t: Tick) -> Vec<Tick> {
    let Some(sync) = active(seq) else { return Vec::new() };
    let x = layout.x_of(t);
    let from = layout.tick_at(x - SNAP_PX).max(Tick::ZERO);
    let to = layout.tick_at(x + SNAP_PX) + Tick(1);
    TempoMap::new(sync, seq.settings.frame_rate).boundaries_in(from, to, SNAP_BEATS)
}

// ---------- toolbar ----------

/// A compact chip: its rect at `x`, sized to `label` (and an `extra` lead-in), drawn with a border
/// so it reads as a control.
fn chip(ui: &egui::Ui, x: f32, y: f32, label: &str, extra: f32, t: &Tokens) -> (Rect, std::sync::Arc<egui::Galley>) {
    let galley = ui.painter().layout_no_wrap(label.to_string(), Tokens::ui(11.0), t.text);
    let r = Rect::from_min_size(pos2(x, y), vec2(extra + galley.size().x + 8.0, TEMPO_H));
    (r, galley)
}

/// The Beat Sync toggle at the end of the timecode row (`top_right`: the top right corner of the
/// header column), always there, and, while Beat Sync is on, the tempo readout in the row under the
/// toolbar (at `row`), which opens the tempo dialog. The toggle shows its state as a fill and as a
/// bar under its icon.
pub(super) fn toolbar(app: &mut FilmcraftApp, ui: &mut egui::Ui, top_right: egui::Pos2, row: egui::Pos2, seq: &Sequence, t: &Tokens) {
    let p = ui.painter().clone();
    let on = active(seq).is_some();
    let label = tl!("Beat Sync");
    let r = Rect::from_min_size(pos2(top_right.x - 6.0 - (TOGGLE_W - 2.0), top_right.y + 3.0), vec2(TOGGLE_W - 2.0, 22.0));
    let resp = ui
        .interact(r, Id::unique("tl-toggle-beatSync"), Sense::click())
        .on_hover_text(tl!("Beat Sync: lay the photos of the Beat Sync track out on the beat grid"));
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, label));
    if on {
        p.rect_filled(r, 4.0, t.pressed);
    } else if resp.hovered() {
        p.rect_filled(r, 4.0, t.hover);
    }
    if resp.has_focus() {
        p.rect_stroke(r, 4.0, Stroke::new(1.0, t.focus), egui::StrokeKind::Inside);
    }
    icons::paint(&p, Rect::from_center_size(r.center() - vec2(0.0, 1.5), vec2(14.0, 14.0)), Icon::BeatSync, if on { t.text } else { t.text_dim });
    // on: a bar under the icon, so the state does not rest on the fill alone
    if on {
        p.rect_filled(Rect::from_center_size(pos2(r.center().x, r.max.y - 2.5), vec2(12.0, 2.0)), 1.0, t.text);
    }
    app.auto.add_response("timeline.toggle.beatSync", &resp, label);
    if resp.clicked() {
        match app.session.execute("beatSync.enable", json!({})) {
            Ok(v) => {
                let msg = if v["enabled"].as_bool() == Some(true) {
                    let bpm = active_bpm(app).map(bpm_text).unwrap_or_default();
                    tlf!("Beat Sync on, {bpm}", bpm)
                } else {
                    tl!("Beat Sync off").to_string()
                };
                announce(app, msg);
            }
            Err(e) => app.ui.status = e.to_string(),
        }
    }
    let Some(sync) = active(seq) else { return };
    let text = bpm_text(sync.bpm);
    let (r, galley) = chip(ui, row.x, row.y, &text, 0.0, t);
    let resp = ui.interact(r, Id::unique("tl-beatSync-bpm"), Sense::click()).on_hover_text(tl!("Beat Sync tempo: click to change it"));
    let name = tlf!("{text}, Beat Sync tempo", text = text.clone());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
    if resp.hovered() {
        p.rect_filled(r, 3.0, t.hover);
    }
    p.rect_stroke(r, 3.0, Stroke::new(1.0, if resp.has_focus() { t.focus } else { t.text_dim }), egui::StrokeKind::Inside);
    p.galley(pos2(r.min.x + 4.0, r.center().y - galley.size().y / 2.0), galley, t.text);
    app.auto.add_response("timeline.beatSync.bpm", &resp, &name);
    if resp.clicked()
        && let Err(e) = crate::menus::invoke(app, ui.ctx(), "beatSync.setBpm", json!({}))
    {
        app.ui.status = e;
    }
}

fn active_bpm(app: &FilmcraftApp) -> Option<Bpm> {
    app.session.active_sequence().and_then(|q| active(q)).map(|b| b.bpm)
}

// ---------- tempo band ----------

/// Where `[from, to)` of a region may go: from the end of the region before it (or 0) to the start
/// of the one after it (or anywhere).
fn room(sync: &BeatSync, id: TempoRegionId) -> (Tick, Option<Tick>) {
    let Some(i) = sync.regions.iter().position(|r| r.id == id) else { return (Tick::ZERO, None) };
    let lo = i.checked_sub(1).and_then(|j| sync.regions.get(j)).map_or(Tick::ZERO, |r| r.end);
    (lo, sync.regions.get(i + 1).map(|r| r.start))
}

/// `r` with its `edge` (both ends for `None`) moved by `delta`, kept at least a frame long and
/// between its neighbours.
fn moved(r: &TempoRegion, room: (Tick, Option<Tick>), edge: Option<Edge>, delta: Tick, frame: Tick) -> (Tick, Tick) {
    let (lo, hi) = room;
    match edge {
        Some(Edge::In) => ((r.start + delta).min(r.end - frame).max(lo), r.end),
        Some(Edge::Out) => {
            let e = (r.end + delta).max(r.start + frame);
            (r.start, hi.map_or(e, |h| e.min(h)))
        }
        None => {
            let mut d = delta.max(lo - r.start);
            if let Some(h) = hi {
                d = d.min(h - r.end);
            }
            (r.start + d, r.end + d)
        }
    }
}

/// The end zones of a region drawn `w` points wide: narrower on a short region so its middle stays
/// grabbable.
fn zone(w: f32) -> f32 {
    EDGE_PX.min(w / 3.0)
}

/// The tempo band: its tempo regions, drawn as dragged, each a focusable control. A press on a
/// region selects (focuses) it; dragging its middle moves it and dragging an end resizes it, kept
/// between its neighbours, and the release commits one `beatSync.editRegion`. A double-click or
/// Enter opens its tempo dialog; Delete removes it; the arrow keys move it a frame (Shift: ten).
/// The right-click menu offers the same. The band's own right-click menu adds regions.
pub(super) fn tempo_band(app: &mut FilmcraftApp, ui: &mut egui::Ui, seq: &Sequence, layout: &Layout, t: &Tokens) {
    // a region deleted (undo, a script) or Beat Sync turned off mid-drag: nothing left to drag or select
    let exists = |id: TempoRegionId| active(seq).is_some_and(|b| b.region(id).is_some());
    if let Some(Drag::TempoRegion { id, .. }) = app.tl.drag
        && !exists(id)
    {
        app.tl.drag = None;
    }
    if app.tl.tempo_selected.is_some_and(|id| !exists(id)) {
        app.tl.tempo_selected = None;
    }
    let Some(sync) = active(seq) else { return };
    let ctx = ui.ctx().clone();
    let band = band_rect(layout);
    let p = ui.painter().with_clip_rect(band);
    p.rect_filled(band, 0.0, t.tempo_band_bg);
    for &x in &app.tl.beat_xs {
        p.line_segment([pos2(x, band.max.y - 4.0), pos2(x, band.max.y)], Stroke::new(1.0, t.beat_tick));
    }
    // the band itself (under the regions): its menu adds regions
    let bg = ui.interact(band, Id::unique("timeline-tempo-band"), Sense::click());
    bg.widget_info(|| WidgetInfo::labeled(Role::Group, true, tl!("Tempo regions")));
    app.auto.add("timeline.tempoBand", band, tl!("Tempo regions"));
    if bg.clicked() || bg.secondary_clicked() {
        app.tl.tempo_selected = None;
    }
    bg.context_menu(|ui| band_menu(app, &ctx, ui, seq));
    for r in &sync.regions {
        let shown = match app.tl.drag {
            Some(Drag::TempoRegion { id, start, end, .. }) if id == r.id => (start, end),
            _ => (r.start, r.end),
        };
        let Some(body) = region_rect(layout, shown.0, shown.1) else { continue };
        let ctl = Region { seq, layout, sync, r, body, bpm: bpm_text(r.bpm) };
        ctl.show(app, ui, &p, t);
    }
}

/// Where the tempo band draws (and hit-tests) a region spanning `[start, end)`; `None` when it is
/// out of view.
fn region_rect(layout: &Layout, start: Tick, end: Tick) -> Option<Rect> {
    let band = band_rect(layout);
    let x0 = layout.x_of(start);
    let body = Rect::from_min_max(pos2(x0, band.min.y + 1.0), pos2(layout.x_of(end).max(x0 + 2.0), band.max.y - 1.0));
    body.intersect(band).is_positive().then_some(body)
}

/// The end of a region drawn as `body` that `x` is on (an end zone), `None` on its middle.
fn edge_at(body: Rect, x: f32) -> Option<Edge> {
    let z = zone(body.width());
    if (x - body.min.x).abs() <= z {
        Some(Edge::In)
    } else if (body.max.x - x).abs() <= z {
        Some(Edge::Out)
    } else {
        None
    }
}

/// The press area of a region drawn as `body`: the end zones reach a little past it, so a narrow
/// region still has ends to grab.
fn hit_rect(layout: &Layout, body: Rect) -> Rect {
    body.expand2(vec2(zone(body.width()).min(3.0), 0.0)).intersect(band_rect(layout))
}

/// The tempo region under `pos` (Beat Sync on) and the end of it there, if any: for the control
/// channel's `ui.timeline.hit`.
pub(super) fn tempo_region_at(seq: &Sequence, layout: &Layout, pos: egui::Pos2) -> Option<(TempoRegionId, Option<Edge>)> {
    let sync = active(seq)?;
    if !band_rect(layout).contains(pos) {
        return None;
    }
    sync.regions.iter().find_map(|r| {
        let body = region_rect(layout, r.start, r.end)?;
        hit_rect(layout, body).contains(pos).then(|| (r.id, edge_at(body, pos.x)))
    })
}

/// Whether `pos` is on the tempo band (Beat Sync on).
pub(super) fn in_tempo_band(seq: &Sequence, layout: &Layout, pos: egui::Pos2) -> bool {
    active(seq).is_some() && band_rect(layout).contains(pos)
}

/// One tempo region of the band, as drawn this frame.
struct Region<'a> {
    seq: &'a Sequence,
    layout: &'a Layout,
    sync: &'a BeatSync,
    r: &'a TempoRegion,
    /// Where it is drawn (as dragged).
    body: Rect,
    /// "120 BPM".
    bpm: String,
}

impl Region<'_> {
    fn fmt(&self, tick: Tick) -> String {
        let s = &self.seq.settings;
        format_time(tick, s.frame_rate, s.drop_frame, s.display, 48000)
    }

    fn frame(&self) -> Tick {
        self.seq.settings.frame_rate.frame_duration()
    }

    /// Commit `[start, end)` as one `beatSync.editRegion` (nothing when unchanged) and say so.
    fn commit(&self, app: &mut FilmcraftApp, start: Tick, end: Tick) {
        let r = self.r;
        if (start, end) != (r.start, r.end) && run(app, "beatSync.editRegion", json!({"id": r.id.0, "start": start.0, "end": end.0})) {
            announce(app, tlf!("{bpm} tempo region now {from} to {to}", bpm = self.bpm.clone(), from = self.fmt(start), to = self.fmt(end)));
        }
    }

    fn show(&self, app: &mut FilmcraftApp, ui: &mut egui::Ui, p: &egui::Painter, t: &Tokens) {
        let (r, body) = (self.r, self.body);
        let ctx = ui.ctx().clone();
        let resp = ui.interact(hit_rect(self.layout, body), Id::unique(("timeline-tempo-region", r.id.0)), Sense::click_and_drag());
        // a press with the pointer selects the region but leaves the keyboard focus alone (the
        // app's shortcuts keep working); Tab gives it the focus, for the keys below
        let by_pointer = ctx.input(|i| i.pointer.any_pressed() || i.pointer.any_released());
        if by_pointer && (resp.clicked() || resp.drag_started() || resp.drag_stopped() || resp.secondary_clicked()) {
            app.tl.tempo_selected = Some(r.id);
            if resp.has_focus() {
                resp.surrender_focus();
            }
        }
        let focused = resp.has_focus();
        let selected = focused || app.tl.tempo_selected == Some(r.id);
        let name = tlf!("{bpm} tempo region, {from} to {to}", bpm = self.bpm.clone(), from = self.fmt(r.start), to = self.fmt(r.end));
        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &name));
        self.paint(ui, p, t, selected);
        self.register(app, &resp, &name);
        // cursor and tooltip: what a press here would grab
        if app.tl.drag.is_none()
            && let Some(hp) = resp.hover_pos()
        {
            ctx.set_cursor_icon(if edge_at(body, hp.x).is_some() { CursorIcon::ResizeColumn } else { CursorIcon::Grab });
            egui::Tooltip::always_open(ctx.clone(), ui.layer_id(), Id::unique(("tempo-region-tip", r.id.0)), egui::PopupAnchor::Pointer).show(|ui| {
                ui.label(self.bpm.as_str());
                ui.label(tlf!("Start: {tc}", tc = self.fmt(r.start)));
                ui.label(tlf!("End: {tc}", tc = self.fmt(r.end)));
            });
        }
        self.drag(app, &ctx, &resp);
        if resp.double_clicked() {
            open_tempo(app, r);
        }
        if focused {
            self.keys(app, ui, &resp);
        }
        resp.context_menu(|ui| {
            let label = tl!("Set Tempo…");
            let b = ui.button(label);
            app.auto.add("timeline.tempoRegionMenu.setTempo", b.rect, label);
            if b.clicked() {
                open_tempo(app, r);
                ui.close();
            }
            let label = tl!("Delete Tempo Region");
            let b = ui.button(label);
            app.auto.add("timeline.tempoRegionMenu.delete", b.rect, label);
            if b.clicked() {
                delete_region(app, r);
                ui.close();
            }
        });
    }

    /// Fill, outline (thicker in the focus colour when selected), end handles and the tempo.
    fn paint(&self, ui: &egui::Ui, p: &egui::Painter, t: &Tokens, selected: bool) {
        let body = self.body;
        p.rect_filled(body, 2.0, t.tempo_region_fill);
        let stroke = if selected { Stroke::new(2.0, t.focus) } else { Stroke::new(1.0, t.tempo_region_edge) };
        p.rect_stroke(body, 2.0, stroke, egui::StrokeKind::Inside);
        for x in [body.min.x, body.max.x] {
            p.rect_filled(Rect::from_center_size(pos2(x, body.center().y), vec2(3.0, body.height())), 1.0, t.tempo_region_edge);
        }
        let galley = ui.painter().layout_no_wrap(self.bpm.clone(), Tokens::ui(10.5), t.tempo_region_text);
        if galley.size().x + 10.0 <= body.width() {
            let band = band_rect(self.layout);
            let tx = (body.min.x + 5.0).max(band.min.x + 3.0).min(body.max.x - galley.size().x - 5.0);
            p.galley(pos2(tx, body.center().y - galley.size().y / 2.0), galley, t.tempo_region_text);
        }
    }

    /// Automation: the region and its end zones.
    fn register(&self, app: &mut FilmcraftApp, resp: &egui::Response, name: &str) {
        let (body, band) = (self.body, band_rect(self.layout));
        let key = format!("timeline.tempoRegion.{}", self.r.id.0);
        app.auto.add_response(&key, resp, name);
        let z = zone(body.width());
        let zr = |x: f32| Rect::from_center_size(pos2(x, body.center().y), vec2(2.0 * z, body.height())).intersect(band);
        if zr(body.min.x).is_positive() {
            app.auto.add(&format!("{key}.in"), zr(body.min.x), &tlf!("Start of {bpm} tempo region", bpm = self.bpm.clone()));
        }
        if zr(body.max.x).is_positive() {
            app.auto.add(&format!("{key}.out"), zr(body.max.x), &tlf!("End of {bpm} tempo region", bpm = self.bpm.clone()));
        }
    }

    /// Press, move (snapped, kept between the neighbours), release: one command; Escape cancels.
    fn drag(&self, app: &mut FilmcraftApp, ctx: &egui::Context, resp: &egui::Response) {
        let (r, layout, seq) = (self.r, self.layout, self.seq);
        let rate = seq.settings.frame_rate;
        if resp.drag_started_by(egui::PointerButton::Primary)
            && let Some(o) = ctx.input(|i| i.pointer.press_origin())
        {
            app.tl.cancelled = false;
            app.tl.drag = Some(Drag::TempoRegion { id: r.id, edge: edge_at(self.body, o.x), from: layout.tick_at(o.x), start: r.start, end: r.end });
        }
        if let Some(Drag::TempoRegion { id, edge, from, .. }) = app.tl.drag
            && id == r.id
        {
            if crate::framework::escape_pressed(ctx) {
                // Escape: the release commits nothing (#580)
                app.tl.drag = None;
                app.tl.cancelled = true;
            } else if resp.dragged()
                && let Some(pp) = resp.interact_pointer_pos()
            {
                let delta = rate.snap_nearest(layout.tick_at(pp.x) - from);
                let room = room(self.sync, r.id);
                let frame = self.frame();
                // the end that moves lands on a snap target (beats, edits, markers…) when one is near,
                // but not on the region's own edges, which would hold a small move where it began
                let own = [r.start, r.end];
                let mut snapped = |t: Tick| snap_skipping(app, seq, layout, rate.snap_nearest(t), &own);
                let (s, e) = match edge {
                    Some(Edge::In) => moved(r, room, edge, snapped(r.start + delta) - r.start, frame),
                    Some(Edge::Out) => moved(r, room, edge, snapped(r.end + delta) - r.end, frame),
                    None => {
                        // the start on a frame (and a snap target when one is near), the end alike
                        let d1 = snapped(r.start + delta) - r.start;
                        let d = if d1 != delta { d1 } else { snapped(r.end + delta) - r.end };
                        moved(r, room, None, d, frame)
                    }
                };
                app.tl.drag = Some(Drag::TempoRegion { id: r.id, edge, from, start: s, end: e });
                ctx.set_cursor_icon(if edge.is_some() { CursorIcon::ResizeColumn } else { CursorIcon::Grabbing });
            }
        }
        if resp.drag_stopped() {
            let cancelled = std::mem::take(&mut app.tl.cancelled) || crate::framework::escape_pressed(ctx);
            if let Some(Drag::TempoRegion { start, end, .. }) = app.tl.drag.take_if(|d| matches!(d, Drag::TempoRegion { id, .. } if *id == r.id))
                && !cancelled
            {
                self.commit(app, start, end);
            }
        }
    }

    /// While it has the focus (the app's shortcuts then leave the keys to it): Enter opens the
    /// tempo dialog, Delete removes it, the arrows move it a frame (Shift: ten), Escape lets go.
    fn keys(&self, app: &mut FilmcraftApp, ui: &mut egui::Ui, resp: &egui::Response) {
        let r = self.r;
        let (enter, delete, step) = ui.input_mut(|i| {
            let enter = i.consume_key(Modifiers::NONE, egui::Key::Enter);
            let delete = i.consume_key(Modifiers::NONE, egui::Key::Delete) || i.consume_key(Modifiers::NONE, egui::Key::Backspace);
            let mut step = 0;
            for (m, k, n) in [
                (Modifiers::SHIFT, egui::Key::ArrowLeft, -10),
                (Modifiers::SHIFT, egui::Key::ArrowRight, 10),
                (Modifiers::NONE, egui::Key::ArrowLeft, -1),
                (Modifiers::NONE, egui::Key::ArrowRight, 1),
            ] {
                if i.consume_key(m, k) {
                    step += n;
                }
            }
            (enter, delete, step)
        });
        if enter {
            open_tempo(app, r);
        } else if delete {
            delete_region(app, r);
        } else if step != 0 {
            let frame = self.frame();
            let (s, e) = moved(r, room(self.sync, r.id), None, Tick(frame.0.saturating_mul(step)), frame);
            self.commit(app, s, e);
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) && app.tl.drag.is_none() {
            resp.surrender_focus();
        }
    }
}

/// The tempo dialog of region `r` (`beatSync.editRegion`).
fn open_tempo(app: &mut FilmcraftApp, r: &TempoRegion) {
    if let Err(e) = crate::panels::clip_dialogs::open(app, "beatSync.editRegion", json!({"id": r.id.0, "bpm": r.bpm.as_f64()})) {
        app.ui.status = e;
    }
}

/// Clear (Delete) in the Timeline while a tempo region is selected: delete it instead of the clips.
/// Whether it did.
pub(crate) fn delete_selected_region(app: &mut FilmcraftApp) -> bool {
    let Some(id) = app.tl.tempo_selected else { return false };
    let Some(r) = app.session.active_sequence().and_then(|q| active(q)).and_then(|b| b.region(id)).copied() else {
        app.tl.tempo_selected = None;
        return false;
    };
    delete_region(app, &r);
    app.tl.tempo_selected = None;
    true
}

fn delete_region(app: &mut FilmcraftApp, r: &TempoRegion) {
    if run(app, "beatSync.deleteRegion", json!({"id": r.id.0})) {
        announce(app, tlf!("{bpm} tempo region deleted", bpm = bpm_text(r.bpm)));
    }
}

/// Add Tempo Region… (seeded from In to Out when both are set, see the dialog's defaults) and the
/// same from In to Out, offered only when both are set.
fn add_region_items(app: &mut FilmcraftApp, ctx: &egui::Context, ui: &mut egui::Ui, seq: &Sequence, prefix: &str, with_add: bool) {
    let in_out = seq.mark_in.is_some() && seq.mark_out.is_some();
    let label = tl!("Add Tempo Region from In to Out…");
    let b = ui.add_enabled(in_out, egui::Button::new(label));
    app.auto.add(&format!("{prefix}.fromInOut"), b.rect, label);
    let mut picked = b.clicked();
    if with_add {
        let label = tl!("Add Tempo Region…");
        let b = ui.button(label);
        app.auto.add(&format!("{prefix}.add"), b.rect, label);
        picked |= b.clicked();
    }
    if picked {
        if let Err(e) = crate::menus::invoke(app, ctx, "beatSync.addRegion", json!({})) {
            app.ui.status = e;
        }
        ui.close();
    }
}

fn band_menu(app: &mut FilmcraftApp, ctx: &egui::Context, ui: &mut egui::Ui, seq: &Sequence) {
    add_region_items(app, ctx, ui, seq, "timeline.tempoBandMenu", true);
}

/// The ruler menu's Beat Sync entry, while Beat Sync is on.
pub(super) fn ruler_menu(app: &mut FilmcraftApp, ctx: &egui::Context, ui: &mut egui::Ui) {
    let Some(seq) = app.session.active_sequence().filter(|q| active(q).is_some()).cloned() else { return };
    ui.separator();
    add_region_items(app, ctx, ui, &seq, "timeline.rulerMenu.beatSync", false);
}

// ---------- photos ----------

/// Whether `clip` shows a photo (a still image) that Beat Sync sizes to the grid.
fn is_photo(app: &FilmcraftApp, it: &TrackItem) -> bool {
    matches!(app.session.project.item(it.item).map(|i| &i.kind), Some(filmcraft_project::ItemKind::Media(m)) if matches!(m.info.kind, filmcraft_media::MediaKind::Still))
}

/// The selected photos on the Beat Sync track of `seq` (Beat Sync on), and those of them with
/// their own duration.
fn selected_photos(app: &FilmcraftApp, seq: &Sequence) -> Option<(Vec<ClipId>, Vec<ClipId>)> {
    let sync = active(seq)?;
    let track = match sync.track {
        Some(id) => seq.video_tracks.iter().find(|t| t.id == id)?,
        None => seq.video_tracks.first()?,
    };
    let photos: Vec<ClipId> = app.session.state.selection.iter().copied().filter(|c| track.item(*c).is_some_and(|it| is_photo(app, it))).collect();
    let pinned = photos.iter().copied().filter(|c| sync.overrides.contains_key(c)).collect();
    (!photos.is_empty()).then_some((photos, pinned))
}

/// The clip menu's Beat Sync entries, when photos on the Beat Sync track are selected: Photo Beat
/// Duration… (the duration dialog) and Reset Beat Duration (enabled when one of them has its own).
pub(super) fn clip_menu(app: &mut FilmcraftApp, ui: &mut egui::Ui, seq: &Sequence) {
    let Some((photos, pinned)) = selected_photos(app, seq) else { return };
    let ids = |v: &[ClipId]| v.iter().map(|c| c.0).collect::<Vec<_>>();
    ui.separator();
    let cmd = "beatSync.setPhotoDuration";
    let label = tl!("Photo Beat Duration…");
    let b = ui.add_enabled(app.session.is_enabled(cmd), egui::Button::new(label));
    app.auto.add(&format!("timeline.clipMenu.{cmd}"), b.rect, label);
    if b.clicked() {
        if let Err(e) = crate::panels::clip_dialogs::open(app, cmd, json!({"clips": ids(&photos)})) {
            app.ui.status = e;
        }
        ui.close();
    }
    let cmd = "beatSync.resetPhotoDuration";
    let label = tl!("Reset Beat Duration");
    let b = ui.add_enabled(!pinned.is_empty() && app.session.is_enabled(cmd), egui::Button::new(label));
    app.auto.add(&format!("timeline.clipMenu.{cmd}"), b.rect, label);
    if b.clicked() {
        if run(app, cmd, json!({"clips": ids(&pinned)})) {
            announce(app, tl!("Beat duration reset: the photo follows the beat grid again").to_string());
        }
        ui.close();
    }
}

/// The pin on a photo with its own Beat Sync duration, in the clip's name strip (left of its fx
/// badge): a shape, not a colour, so it reads in every label colour.
pub(super) fn paint_override_pin(app: &mut FilmcraftApp, p: &egui::Painter, body: Rect, it: &TrackItem, t: &Tokens) {
    const GLYPH: f32 = 13.0;
    let key = format!("timeline.clip.{}.beatOverride", it.id.0);
    let label = tl!("manual beat duration");
    // room for the glyph and a little padding, whatever the name shows
    if body.width() < GLYPH + 4.0 {
        // too narrow to draw: the entry is still there, over the clip
        app.auto.add(&key, body.intersect(p.clip_rect()), label);
        return;
    }
    let fx = (it.has_standard_effects() || it.has_modified_intrinsics()) && body.width() > 40.0;
    // left of the fx badge when both fit, else at the clip's right end
    let mut right = body.max.x - 2.0 - if fx { 18.0 } else { 0.0 };
    if right - GLYPH < body.min.x + 2.0 {
        right = body.max.x - 2.0;
    }
    let chip = Rect::from_min_size(pos2(right - GLYPH, body.min.y + 2.0), vec2(GLYPH, GLYPH));
    p.rect_filled(chip, 2.0, t.beat_pin_bg);
    icons::paint(p, chip.shrink(1.5), Icon::Pin, t.beat_pin);
    app.auto.add(&key, chip.intersect(p.clip_rect()), label);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(id: u64, s: i64, e: i64) -> TempoRegion {
        TempoRegion { id: TempoRegionId(id), start: Tick(s), end: Tick(e), bpm: Bpm::DEFAULT }
    }

    /// A dragged region stays between its neighbours and at least a frame long, whichever part
    /// is dragged.
    #[test]
    fn a_dragged_region_keeps_clear_of_its_neighbours() {
        let sync = BeatSync { regions: vec![region(1, 0, 100), region(2, 200, 300), region(3, 400, 500)], ..BeatSync::default() };
        let r = sync.regions[1];
        let room = room(&sync, r.id);
        let f = Tick(10);
        assert_eq!(moved(&r, room, Some(Edge::Out), Tick(1000), f).1, Tick(400), "the end stops at the next region");
        assert_eq!(moved(&r, room, Some(Edge::In), Tick(-1000), f).0, Tick(100), "the start stops at the previous one");
        assert_eq!(moved(&r, room, Some(Edge::In), Tick(1000), f).0, Tick(290), "a frame stays");
        let (s, e) = moved(&r, room, None, Tick(1000), f);
        assert_eq!((s, e), (Tick(300), Tick(400)), "a move keeps the length and stops at the neighbour");
        let first = sync.regions[0];
        assert_eq!(moved(&first, room_of(&sync, 1), None, Tick(-50), f).0, Tick::ZERO, "nothing goes before 0");
    }

    fn room_of(sync: &BeatSync, id: u64) -> (Tick, Option<Tick>) {
        room(sync, TempoRegionId(id))
    }
}

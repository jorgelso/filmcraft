//! Edit Source Clip: trim and crop a media item from the Project panel; every timeline clip of the
//! item follows (`sourceEdit.set`, `filmcraft_engine::source_edit`).
//!
//! The dialog works on a draft: the picture shows the frame under the position slider with the
//! crop drawn over it, and Done sends one `sourceEdit.set` (one undo step). Automation ids
//! `sourceEditor.*`: `preview`, `position`, `trim`, `in`, `out`, `left`, `top`, `right`, `bottom`,
//! `zoom`, `reset`, `cancel`, `apply`.

use std::sync::Arc;

use egui::{Color32, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use filmcraft_project::{ItemId, SourceCrop};
use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::FilmcraftApp;

/// How near (points) the pointer must be to a crop edge or a trim handle to take it.
const GRAB: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Top,
    Right,
    Bottom,
}

#[derive(Clone, Debug)]
pub struct Draft {
    pub project: Arc<()>,
    pub item: ItemId,
    pub name: String,
    pub still: bool,
    /// Media length and frame length, in ticks.
    pub duration: Tick,
    pub frame: Tick,
    /// First and last frame kept (media time).
    pub mark_in: Tick,
    pub mark_out: Tick,
    pub crop: SourceCrop,
    /// The frame the picture shows.
    pub position: Tick,
    /// The crop edge being dragged in the picture, and the trim handle (true = Out) on the bar.
    pub edge: Option<Edge>,
    pub handle: Option<bool>,
    pub clips: usize,
    pub error: String,
}

impl Draft {
    fn last(&self) -> Tick {
        (self.duration - self.frame).max(Tick::ZERO)
    }
    fn snap(&self, t: Tick) -> Tick {
        let f = self.frame.0.max(1);
        Tick((t.0.clamp(0, self.last().0) + f / 2) / f * f).min(self.last())
    }
    /// The command parameters this draft asks for: a mark on the first or last frame is no mark.
    pub fn params(&self) -> Value {
        let c = &self.crop;
        let crop = if c.is_none() { Value::Null } else { json!({"left": c.left, "top": c.top, "right": c.right, "bottom": c.bottom, "zoom": c.zoom}) };
        if self.still {
            return json!({"item": self.item.0, "crop": crop});
        }
        let mark = |t: Tick, edge: Tick| if t == edge { Value::Null } else { json!(t.0) };
        json!({"item": self.item.0, "in": mark(self.mark_in, Tick::ZERO), "out": mark(self.mark_out, self.last()), "crop": crop})
    }
    fn reset(&mut self) {
        (self.mark_in, self.mark_out, self.crop) = (Tick::ZERO, self.last(), SourceCrop::default());
    }
}

/// Open the editor for `item` (a media file of the open project).
pub fn open(app: &mut FilmcraftApp, item: ItemId) -> Result<(), String> {
    let state = app.session.execute("sourceEdit.inspect", json!({"item": item.0})).map_err(|e| e.to_string())?;
    let tick = |k: &str| state[k].as_i64().map(Tick);
    let name = app.session.project.item(item).map(|i| i.name.clone()).unwrap_or_default();
    let (duration, frame) = (tick("duration").unwrap_or_default(), tick("frameDuration").unwrap_or(Tick(1)));
    let last = (duration - frame).max(Tick::ZERO);
    let mark_in = tick("in").unwrap_or(Tick::ZERO).min(last);
    app.ui.source_editor = Some(Draft {
        project: app.session.project_instance.clone(),
        item,
        name,
        still: state["still"].as_bool().unwrap_or(false),
        duration,
        frame,
        mark_in,
        mark_out: tick("out").unwrap_or(last).clamp(mark_in, last),
        crop: app.session.project.source_crops.get(&item).copied().unwrap_or_default(),
        position: mark_in,
        edge: None,
        handle: None,
        clips: state["clips"].as_array().map_or(0, Vec::len),
        error: String::new(),
    });
    Ok(())
}

/// Edit Source Clip… from a menu, a key or the Project panel opens the dialog; with a trim or a
/// crop in its parameters (scripts and agents) the command runs as it is.
pub fn open_from_command(app: &mut FilmcraftApp, id: &str, params: &Value) -> Option<Result<Value, String>> {
    if id != "sourceEdit.set" || app.engine_call || ["in", "out", "crop"].iter().any(|k| params.get(k).is_some()) {
        return None;
    }
    let selected = match app.session.state.project_selection.as_slice() {
        [one] => Some(*one),
        _ => None,
    };
    let item = params.get("item").and_then(Value::as_u64).map(ItemId).or(selected);
    let Some(item) = item else { return Some(Err(tl!("Select one photo or video in the Project panel first.").into())) };
    Some(open(app, item).map(|()| json!({"dialog": "sourceEditor", "item": item.0})))
}

pub fn show(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let Some(mut draft) = app.ui.source_editor.take() else { return };
    if !Arc::ptr_eq(&draft.project, &app.session.project_instance) || app.session.project.item(draft.item).is_none() {
        return;
    }
    let (mut done, mut cancel) = (false, false);
    let modal = egui::Modal::new(egui::Id::unique("source-editor")).show(ctx, |ui| {
        let width = (ctx.content_rect().width() - 40.0).clamp(280.0, 560.0);
        ui.set_width(width);
        ui.heading(tl!("Edit Source Clip"));
        ui.label(&draft.name);
        ui.add_space(6.0);
        picture(app, ui, &mut draft, width);
        ui.add_space(6.0);
        if !draft.still && draft.duration > draft.frame {
            trim(app, ui, &mut draft, width);
            ui.add_space(6.0);
        }
        crop_fields(app, ui, &mut draft);
        ui.add_space(6.0);
        let n = draft.clips;
        ui.label(
            egui::RichText::new(if n == 1 {
                tl!("1 clip on the timeline follows this item.").to_string()
            } else {
                tlf!("{n} clips on the timeline follow this item.", n)
            })
            .weak(),
        );
        if !draft.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &draft.error);
        }
        ui.separator();
        ui.horizontal(|ui| {
            let b = ui.button(tl!("Reset"));
            app.auto.add_response("sourceEditor.reset", &b, tl!("Reset"));
            if b.clicked() {
                draft.reset();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let b =
                    ui.add(egui::Button::new(egui::RichText::new(tl!("Done")).color(ui.visuals().selection.stroke.color)).fill(ui.visuals().selection.bg_fill));
                app.auto.add_response("sourceEditor.apply", &b, tl!("Done"));
                done = b.clicked();
                let b = ui.button(tl!("Cancel"));
                app.auto.add_response("sourceEditor.cancel", &b, tl!("Cancel"));
                cancel = b.clicked();
            });
        });
    });
    let escape = crate::framework::take_window_cancel(&modal.response.ctx);
    if escape || cancel || modal.should_close() {
        return;
    }
    if done {
        match app.session.execute("sourceEdit.set", draft.params()) {
            Ok(r) => {
                let skipped = r["skipped"].as_u64().unwrap_or(0);
                if skipped > 0 {
                    app.ui.status = tlf!("{skipped} clips at another speed kept their length.", skipped);
                }
                return;
            }
            Err(e) => draft.error = e.to_string(),
        }
    }
    app.ui.source_editor = Some(draft);
}

/// The frame at the position slider with the crop drawn over it; drag an edge of the crop to move it.
fn picture(app: &mut FilmcraftApp, ui: &mut egui::Ui, draft: &mut Draft, width: f32) {
    let t = app.tokens;
    let (area, resp) = ui.allocate_exact_size(vec2(width, (width * 9.0 / 16.0).min(300.0)), Sense::drag());
    app.auto.add_response("sourceEditor.preview", &resp, tl!("Picture and crop"));
    ui.painter().rect_filled(area, 2.0, t.app_bg);
    let ctx = ui.ctx().clone();
    let Some((tex, sz)) = app.thumbnail(&ctx, draft.item, draft.position, 640) else {
        ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, tl!("Loading the picture…"), crate::theme::Tokens::ui(11.0), t.text_faint);
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    };
    let img = crate::panels::monitor::fit(area, sz.x, sz.y);
    ui.painter().image(tex, img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    let c = &mut draft.crop;
    let kept = |c: &SourceCrop| {
        Rect::from_min_max(
            pos2(img.min.x + img.width() * c.left as f32 / 100.0, img.min.y + img.height() * c.top as f32 / 100.0),
            pos2(img.max.x - img.width() * c.right as f32 / 100.0, img.max.y - img.height() * c.bottom as f32 / 100.0),
        )
    };
    if resp.drag_started()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let k = kept(c);
        let near = [
            (Edge::Left, (p.x - k.min.x).abs()),
            (Edge::Right, (p.x - k.max.x).abs()),
            (Edge::Top, (p.y - k.min.y).abs()),
            (Edge::Bottom, (p.y - k.max.y).abs()),
        ];
        draft.edge = near.into_iter().filter(|e| e.1 <= GRAB).min_by(|a, b| a.1.total_cmp(&b.1)).map(|e| e.0);
    }
    if resp.dragged()
        && let (Some(edge), Some(p)) = (draft.edge, resp.interact_pointer_pos())
    {
        let x = f64::from(((p.x - img.min.x) / img.width().max(1.0)).clamp(0.0, 1.0)) * 100.0;
        let y = f64::from(((p.y - img.min.y) / img.height().max(1.0)).clamp(0.0, 1.0)) * 100.0;
        let max = SourceCrop::MAX_PAIR;
        match edge {
            Edge::Left => c.left = x.min(max - c.right).round(),
            Edge::Right => c.right = (100.0 - x).min(max - c.left).round(),
            Edge::Top => c.top = y.min(max - c.bottom).round(),
            Edge::Bottom => c.bottom = (100.0 - y).min(max - c.top).round(),
        }
    }
    if resp.drag_stopped() {
        draft.edge = None;
    }
    let k = kept(c);
    let shade = Color32::from_black_alpha(170);
    for r in [
        Rect::from_min_max(img.min, pos2(img.max.x, k.min.y)),
        Rect::from_min_max(pos2(img.min.x, k.max.y), img.max),
        Rect::from_min_max(pos2(img.min.x, k.min.y), pos2(k.min.x, k.max.y)),
        Rect::from_min_max(pos2(k.max.x, k.min.y), pos2(img.max.x, k.max.y)),
    ] {
        ui.painter().rect_filled(r, 0.0, shade);
    }
    ui.painter().rect_stroke(k, 0.0, Stroke::new(1.5, t.accent), StrokeKind::Inside);
}

/// Position slider, the trim bar with its In and Out handles, and the In / Out fields.
fn trim(app: &mut FilmcraftApp, ui: &mut egui::Ui, draft: &mut Draft, width: f32) {
    let t = app.tokens;
    let secs = |x: Tick| x.0 as f64 / filmcraft_time::TICKS_PER_SECOND as f64;
    let ticks = |s: f64| Tick((s * filmcraft_time::TICKS_PER_SECOND as f64).round() as i64);
    let last = draft.last();
    ui.horizontal(|ui| {
        ui.label(tl!("Look at"));
        let mut s = secs(draft.position);
        ui.spacing_mut().slider_width = (width - 150.0).max(80.0);
        let r = ui.add(egui::Slider::new(&mut s, 0.0..=secs(last)).suffix(" s").fixed_decimals(2));
        app.auto.add_response("sourceEditor.position", &r, tl!("Look at"));
        if r.changed() {
            draft.position = draft.snap(ticks(s));
        }
    });
    let (bar, resp) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click_and_drag());
    app.auto.add_response("sourceEditor.trim", &resp, tl!("Trim: drag the start or the end"));
    let x_of = |x: Tick| bar.min.x + bar.width() * (x.0 as f32 / last.0.max(1) as f32);
    let (xi, xo) = (x_of(draft.mark_in), x_of(draft.mark_out));
    if resp.drag_started()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let (di, d_o) = ((p.x - xi).abs(), (p.x - xo).abs());
        draft.handle = if di.min(d_o) > GRAB { None } else { Some(d_o < di || (d_o == di && p.x > xo)) };
    }
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        let at = draft.snap(Tick((f64::from(((p.x - bar.min.x) / bar.width().max(1.0)).clamp(0.0, 1.0)) * last.0 as f64).round() as i64));
        match draft.handle.filter(|_| resp.dragged()) {
            Some(false) => draft.mark_in = at.min(draft.mark_out),
            Some(true) => draft.mark_out = at.max(draft.mark_in),
            None => {}
        }
        draft.position = at;
    }
    if resp.drag_stopped() {
        draft.handle = None;
    }
    let (xi, xo) = (x_of(draft.mark_in), x_of(draft.mark_out));
    let p = ui.painter();
    p.rect_filled(bar, 3.0, t.field_bg);
    p.rect_filled(Rect::from_min_max(pos2(xi, bar.min.y), pos2(xo.max(xi + 2.0), bar.max.y)), 3.0, t.accent.gamma_multiply(0.45));
    for x in [xi, xo] {
        p.rect_filled(Rect::from_center_size(pos2(x, bar.center().y), vec2(4.0, bar.height())), 1.0, t.accent);
    }
    p.line_segment([pos2(x_of(draft.position), bar.min.y), pos2(x_of(draft.position), bar.max.y)], Stroke::new(1.0, t.text));
    p.rect_stroke(bar, 3.0, Stroke::new(1.0, t.field_border), StrokeKind::Inside);
    ui.horizontal(|ui| {
        let step = secs(draft.frame);
        for (id, label, out) in [("in", tl!("Start"), false), ("out", tl!("End"), true)] {
            ui.label(label);
            let mut s = secs(if out { draft.mark_out } else { draft.mark_in });
            let r = ui.add(egui::DragValue::new(&mut s).speed(step).range(0.0..=secs(last)).fixed_decimals(2).suffix(" s"));
            app.auto.add_response(&format!("sourceEditor.{id}"), &r, label);
            if r.changed() {
                let at = draft.snap(ticks(s));
                if out {
                    draft.mark_out = at.max(draft.mark_in);
                } else {
                    draft.mark_in = at.min(draft.mark_out);
                }
                draft.position = at;
            }
            ui.add_space(10.0);
        }
        let kept = format!("{:.2}", secs(draft.mark_out - draft.mark_in + draft.frame));
        let whole = format!("{:.2}", secs(draft.duration));
        ui.label(egui::RichText::new(tlf!("Keeps {kept} s of {whole} s", kept, whole)).weak());
    });
}

fn crop_fields(app: &mut FilmcraftApp, ui: &mut egui::Ui, draft: &mut Draft) {
    let max = SourceCrop::MAX_PAIR;
    ui.horizontal_wrapped(|ui| {
        ui.label(tl!("Crop"));
        let c = &mut draft.crop;
        let (l, tp, r, b) = (c.left, c.top, c.right, c.bottom);
        for (id, label, v, other) in [
            ("left", tl!("Left"), &mut c.left, r),
            ("right", tl!("Right"), &mut c.right, l),
            ("top", tl!("Top"), &mut c.top, b),
            ("bottom", tl!("Bottom"), &mut c.bottom, tp),
        ] {
            ui.label(label);
            let resp = ui.add(egui::DragValue::new(v).speed(0.5).range(0.0..=(max - other).max(0.0)).fixed_decimals(0).suffix(" %"));
            app.auto.add_response(&format!("sourceEditor.{id}"), &resp, label);
        }
    });
    let resp = ui.checkbox(&mut draft.crop.zoom, tl!("Enlarge what is left to fill the frame"));
    app.auto.add_response("sourceEditor.zoom", &resp, tl!("Enlarge what is left to fill the frame"));
}

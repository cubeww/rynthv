//! 「效果」面板：齐唱、空间声效（房间）、均衡、压缩、混响。
//!
//! 面板读写 `track.mixer["fxParams"]`，结构与上游 RynthV 工程格式一致，
//! 因此在 RynthV 桌面版保存的工程可以直接在手机上还原效果参数。

use super::controls::{combo, padded};
use crate::{
    app::App,
    model::Project,
    synthesis::effects::{Configuration, compressor, equalizer},
    ui::theme::*,
};
use eframe::egui::{
    text::{CCursor, CCursorRange},
    *,
};
use serde_json::{Value, json};

#[derive(Clone)]
struct Gesture {
    track: u64,
    frame: u64,
}

fn gesture_id() -> Id {
    Id::new("track-effects-gesture")
}

fn band_id() -> Id {
    Id::new("track-effects-band")
}

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let frame = ui.ctx().cumulative_frame_nr();
    if app.editor.current_track().is_instrumental() {
        settle(app, ui.ctx());
        padded(ui, |ui| {
            ui.weak("伴奏轨暂不支持效果器，请选择歌声音轨。");
            ui.weak("空间声效、均衡、压缩与混响都是按歌声音轨独立处理的。");
        });
        return;
    }
    let defaults = Configuration::defaults();
    let track_id = app.editor.track;
    let source = app
        .editor
        .current_track()
        .mixer
        .get("fxParams")
        .cloned()
        .unwrap_or_else(|| defaults.clone());
    let mut value = match editable(&source, &defaults) {
        Ok(v) => v,
        Err(error) => {
            padded(ui, |ui| {
                ui.colored_label(Color32::from_rgb(218, 142, 126), error);
            });
            return;
        }
    };
    let initial = value.clone();
    // 齐唱不是效果链的一部分（它在效果之前），单独存在 `track.mixer["choir"]`。
    let choir_defaults = json!({"enabled": false, "stems": 3, "separation": 0.7, "seed": 1});
    let mut choir = app
        .editor
        .current_track()
        .mixer
        .get("choir")
        .cloned()
        .unwrap_or_else(|| choir_defaults.clone());
    for (key, default) in choir_defaults.as_object().unwrap() {
        if choir.get(key).is_none() {
            choir[key] = default.clone();
        }
    }
    let initial_choir = choir.clone();
    let was_linked = room_linked(&app.editor.project);
    let mut linked = was_linked;
    let owned = ui
        .ctx()
        .data(|d| d.get_temp::<Gesture>(gesture_id()))
        .is_some_and(|g| g.track == track_id);
    let can_edit = !app.editor.is_editing() || owned;

    ui.push_id(("track-effects", track_id), |ui| {
        padded(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("音轨效果").font(section_title_font()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(can_edit, Button::new("复位全部"))
                        .on_hover_text("关闭全部效果并恢复默认参数")
                        .clicked()
                    {
                        app.editor.begin("复位效果");
                        set_fx(app, track_id, defaults.clone());
                        app.editor.finish();
                    }
                });
            });
            ui.weak("效果在音量/声像之前作用于干声，并在末尾补上混响尾音。");
        });
        ui.add_enabled_ui(can_edit, |ui| {
            switch_section(ui, "choir", "齐唱", &mut choir, |ui, v| {
                show_choir(ui, v);
            });
            switch_section(ui, "room", "空间声效", &mut value["room"], |ui, v| {
                show_room(ui, v, &mut linked);
            });
            switch_section(ui, "eq", "均衡", &mut value["postRoomEq"], |ui, v| {
                show_equalizer(ui, v);
            });
            switch_section(ui, "compressor", "压缩", &mut value["compressor"], |ui, v| {
                show_compressor(ui, v);
            });
            switch_section(ui, "reverb", "混响", &mut value["reverb"], |ui, v| {
                show_reverb(ui, v);
            });
        });
    });

    if (value != initial || choir != initial_choir || linked != was_linked) && can_edit {
        if !app.editor.is_editing() {
            app.editor.begin("调整效果");
        }
        if choir != initial_choir {
            set_choir(app, track_id, choir);
        }
        apply_link(
            &mut app.editor.project,
            track_id,
            &initial["room"],
            &value["room"],
            was_linked,
            linked,
        );
        set_fx(app, track_id, value);
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                gesture_id(),
                Gesture {
                    track: track_id,
                    frame,
                },
            )
        });
        ui.ctx().request_repaint();
    }
    // 本帧没有新的改动（松开手指 / 换了音轨 / 按 Esc）时结束这一笔撤销记录。
    // 连续拖动时每帧都会在上面刷新 gesture.frame，因此整次拖动合并为一步撤销。
    if let Some(gesture) = ui.ctx().data(|d| d.get_temp::<Gesture>(gesture_id())) {
        let cancel = ui.input(|i| i.key_pressed(Key::Escape));
        if cancel || gesture.track != app.editor.track || gesture.frame != frame {
            if cancel {
                app.editor.cancel();
                ui.ctx().stop_dragging();
            } else {
                app.editor.finish();
            }
            ui.ctx().data_mut(|d| d.remove::<Gesture>(gesture_id()));
        }
    }
}

/// 面板被切走（或选中伴奏轨）时结束尚未收尾的效果编辑，避免撤销记录悬挂。
pub(super) fn settle(app: &mut App, ctx: &Context) {
    if let Some(gesture) = ctx.data(|d| d.get_temp::<Gesture>(gesture_id())) {
        let cancel = ctx.input(|i| i.key_pressed(Key::Escape));
        if cancel {
            app.editor.cancel();
            ctx.stop_dragging();
        } else {
            app.editor.finish();
        }
        ctx.data_mut(|d| d.remove::<Gesture>(gesture_id()));
    }
}

fn set_choir(app: &mut App, track: u64, value: Value) {
    if let Some(track) = app.editor.project.tracks.iter_mut().find(|t| t.id == track) {
        track.mixer.insert("choir".into(), value);
    }
}

fn set_fx(app: &mut App, track: u64, value: Value) {
    if let Some(track) = app.editor.project.tracks.iter_mut().find(|t| t.id == track) {
        track.mixer.insert("fxParams".into(), value);
    }
}

/// 补齐缺失字段（与上游 `editable` 相同的规则），并校验均衡结构。
fn editable(source: &Value, defaults: &Value) -> Result<Value, String> {
    let object = source.as_object().ok_or("效果设置必须为对象")?;
    let mut result = source.clone();
    for (key, default) in defaults.as_object().unwrap() {
        let Some(value) = object.get(key) else {
            result[key] = default.clone();
            continue;
        };
        let fields = value
            .as_object()
            .ok_or_else(|| format!("效果设置 {key} 必须为对象"))?;
        for (name, default) in default.as_object().unwrap() {
            if !fields.contains_key(name) {
                result[key][name] = default.clone();
            }
        }
    }
    let eq = &result["postRoomEq"];
    if !eq["lowShelf"].is_object()
        || !eq["filters"]
            .as_array()
            .is_some_and(|v| v.len() == 3 && v.iter().all(Value::is_object))
    {
        return Err("均衡器需要三个频段与一个低频搁架".into());
    }
    Ok(result)
}

fn number(v: &Value, key: &str, default: f64) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(default)
}

/// 带启用开关的折叠分区，样式与上游效果面板一致。
fn switch_section(
    ui: &mut Ui,
    key: &str,
    label: &str,
    value: &mut Value,
    content: impl FnOnce(&mut Ui, &mut Value),
) {
    ui.painter().hline(
        ui.available_rect_before_wrap().x_range(),
        ui.next_widget_position().y,
        Stroke::new(1.0, EDGE),
    );
    Frame::new().inner_margin(16).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 10.0;
        let mut enabled = value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let previous = enabled;
        eframe::egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            ui.make_persistent_id(("fx", key)),
            true,
        )
            .show_header(ui, |ui| {
                ui.label(RichText::new(label).font(section_title_font()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (rect, response) = ui.allocate_exact_size(vec2(36.0, 24.0), Sense::click());
                    if response.clicked() {
                        enabled = !enabled;
                    }
                    let transition = ui
                        .ctx()
                        .animate_bool_with_time(response.id.with("enabled"), enabled, 0.12);
                    let rail = Rect::from_center_size(rect.center(), vec2(28.0, 10.0));
                    ui.painter().rect_filled(
                        rail,
                        5,
                        BORDER.lerp_to_gamma(if enabled { GREEN } else { MUTED }, transition),
                    );
                    let center = pos2(
                        lerp((rail.left() + 4.0)..=(rail.right() - 4.0), transition),
                        rail.center().y,
                    );
                    ui.painter().circle(center, 8.5, BUTTON, Stroke::new(1.0, BORDER));
                    ui.painter().circle_filled(
                        center,
                        3.5,
                        MUTED.lerp_to_gamma(TEXT, transition),
                    );
                });
            })
            .body_unindented(|ui| {
                ui.add_enabled_ui(enabled, |ui| content(ui, value));
            });
        if enabled != previous {
            value["enabled"] = json!(enabled);
        }
    });
}

// ---------------------------------------------------------------------------
// 通用旋钮
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Scale {
    min: f64,
    max: f64,
    default: f64,
    display_step: f64,
    logarithmic: bool,
    skew: f64,
    suffix: &'static str,
    display_factor: f64,
}

fn scale(
    min: f64,
    max: f64,
    default: f64,
    step: f64,
    logarithmic: bool,
    suffix: &'static str,
) -> Scale {
    Scale {
        min,
        max,
        default,
        display_step: step,
        logarithmic,
        skew: 1.0,
        suffix,
        display_factor: 1.0,
    }
}

impl Scale {
    fn skewed(mut self, skew: f64) -> Self {
        self.skew = skew;
        self.logarithmic = false;
        self
    }
    fn display_as(mut self, factor: f64, suffix: &'static str) -> Self {
        self.display_factor = factor;
        self.suffix = suffix;
        self
    }
    fn position(self, v: f64) -> f64 {
        if self.logarithmic {
            (v.max(self.min).ln() - self.min.ln()) / (self.max.ln() - self.min.ln())
        } else {
            ((v - self.min) / (self.max - self.min))
                .clamp(0.0, 1.0)
                .powf(self.skew)
        }
        .clamp(0.0, 1.0)
    }
    fn value(self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        let v = if self.logarithmic {
            (self.min.ln() + t * (self.max.ln() - self.min.ln())).exp()
        } else {
            self.min + t.powf(1.0 / self.skew) * (self.max - self.min)
        };
        v.clamp(self.min, self.max)
    }
    fn text(self, v: f64) -> String {
        let v = v * self.display_factor;
        let step = self.display_step * self.display_factor;
        let digits = if step >= 1.0 {
            0
        } else if step >= 0.1 {
            1
        } else if step >= 0.01 {
            2
        } else {
            3
        };
        format!("{v:.digits$}")
    }
}

#[derive(Clone)]
struct Draft {
    source: u64,
    position: f64,
    frame: u64,
}

#[derive(Clone)]
struct Entry {
    source: u64,
    text: String,
    focus: bool,
    frame: u64,
}

fn arc(p: &Painter, center: Pos2, radius: f32, fraction: f32, color: Color32) {
    let sweep = fraction.clamp(0.0, 1.0) * 270.0;
    if sweep == 0.0 {
        return;
    }
    let steps = (sweep / 3.0).ceil() as usize;
    p.add(Shape::line(
        (0..=steps)
            .map(|i| {
                let a = (135.0 + sweep * i as f32 / steps as f32).to_radians();
                center + vec2(a.cos(), a.sin()) * radius
            })
            .collect(),
        Stroke::new(2.0, color),
    ));
}

/// 旋钮：上下左右拖动调整，Shift 精调，双击恢复默认，双击标签可输入精确值。
fn knob(
    ui: &mut Ui,
    id: Id,
    width: f32,
    label: &str,
    source: f64,
    scale: Scale,
) -> Option<f64> {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 76.0), Sense::hover());
    let center = rect.center_top() + vec2(0.0, 27.0);
    let response = ui.interact(
        Rect::from_center_size(center, Vec2::splat(46.0)),
        id,
        Sense::click_and_drag(),
    );
    let frame = ui.ctx().cumulative_frame_nr();
    let mut draft = ui
        .ctx()
        .data(|d| d.get_temp::<Draft>(id))
        .filter(|v| v.source == source.to_bits() && v.frame + 1 >= frame && ui.is_enabled());
    let mut commit = None;
    if response.dragged() {
        let d = draft.get_or_insert(Draft {
            source: source.to_bits(),
            position: scale.position(source),
            frame,
        });
        let movement = response.drag_delta();
        let sensitivity = if ui.input(|i| i.modifiers.shift) {
            0.15
        } else {
            1.0
        };
        d.position = (d.position + f64::from(movement.x - movement.y) * sensitivity / 200.0)
            .clamp(0.0, 1.0);
        d.frame = frame;
    }
    let mut value = draft.as_ref().map_or(source, |d| scale.value(d.position));
    if response.dragged() {
        commit = Some(value);
    }
    if response.double_clicked() {
        value = scale.default;
        commit = Some(value);
        draft = None;
    }
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        draft = None;
        value = source;
    }
    if response.drag_stopped() {
        if draft.is_some() {
            commit = Some(value);
        }
        draft = None;
    }
    if let Some(d) = &mut draft {
        d.source = f64::from(value as f32).to_bits();
    }
    ui.ctx().data_mut(|d| {
        if let Some(v) = draft {
            d.insert_temp(id, v);
        } else {
            d.remove::<Draft>(id);
        }
    });
    let caption = Rect::from_center_size(rect.center_bottom() - vec2(0.0, 12.0), vec2(width, 22.0));
    let input_id = id.with("precise");
    let caption_response = ui.interact(caption, id.with("caption"), Sense::click());
    let mut entry = ui
        .ctx()
        .data(|d| d.get_temp::<Entry>(input_id))
        .filter(|v| v.source == source.to_bits() && v.frame + 1 >= frame && ui.is_enabled());
    if caption_response.double_clicked() {
        entry = Some(Entry {
            source: source.to_bits(),
            text: scale.text(value),
            focus: true,
            frame,
        });
    }
    let editing = entry.is_some();
    if let Some(mut entry) = entry {
        let mut child = crate::ui::child(ui, caption, input_id.with("area"));
        let edit = child.add_sized(
            caption.size(),
            TextEdit::singleline(&mut entry.text)
                .id(input_id)
                .font(FontId::proportional(12.0))
                .margin(vec2(2.0, 0.0))
                .horizontal_align(Align::Center)
                .vertical_align(Align::Center)
                .char_limit(16),
        );
        if entry.focus {
            edit.request_focus();
            if let Some(mut state) = TextEdit::load_state(ui.ctx(), input_id) {
                state.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(entry.text.chars().count()),
                )));
                state.store(ui.ctx(), input_id);
            }
            entry.focus = false;
        }
        let escape = ui.input(|i| i.key_pressed(Key::Escape));
        if escape || ui.input(|i| i.key_pressed(Key::Enter)) || edit.lost_focus() {
            if !escape
                && let Ok(v) = entry.text.trim().parse::<f64>()
                && v.is_finite()
            {
                value = (v / scale.display_factor).clamp(scale.min, scale.max);
                commit = Some(value);
            }
            edit.surrender_focus();
            ui.ctx().data_mut(|d| d.remove::<Entry>(input_id));
        } else {
            entry.frame = frame;
            ui.ctx().data_mut(|d| d.insert_temp(input_id, entry));
        }
    }
    let p = ui.painter();
    let active = if ui.is_enabled() { TEXT } else { MUTED };
    arc(p, center, 19.0, 1.0, BORDER);
    arc(p, center, 19.0, scale.position(value) as f32, active);
    p.circle(center, 13.5, Color32::from_rgb(52, 50, 54), Stroke::new(0.8, BUTTON));
    let angle = (135.0 + 270.0 * scale.position(value) as f32).to_radians();
    p.line_segment(
        [center, center + vec2(angle.cos(), angle.sin()) * 11.0],
        Stroke::new(2.0, active),
    );
    if !editing {
        let caption = if response.hovered() || response.dragged() || caption_response.hovered() {
            format!("{}{}", scale.text(value), scale.suffix)
        } else {
            label.to_owned()
        };
        p.text(
            rect.center_bottom() - vec2(0.0, 12.0),
            Align2::CENTER_CENTER,
            caption,
            FontId::proportional(12.0),
            if response.hovered() || response.dragged() || caption_response.hovered() {
                TEXT
            } else {
                MUTED
            },
        );
    }
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, ui.is_enabled(), label));
    commit.filter(|v| *v != source)
}

fn knobs(
    ui: &mut Ui,
    value: &mut Value,
    items: &[(&str, &str, Scale)],
    disabled: Option<&str>,
) {
    let spacing = ui.spacing().item_spacing.x;
    let width = ((ui.available_width() - spacing * items.len().saturating_sub(1) as f32)
        / items.len().max(1) as f32)
        .max(1.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        for (key, label, scale) in items {
            let source = number(value, key, scale.default);
            let id = ui.make_persistent_id(("fx-knob", *key));
            ui.add_enabled_ui(disabled != Some(*key), |ui| {
                if let Some(v) = knob(ui, id, width, label, source, *scale) {
                    value[*key] = json!(f64::from(v as f32));
                }
            });
        }
    });
}

// ---------------------------------------------------------------------------
// 空间声效（房间）
// ---------------------------------------------------------------------------

fn room_linked(project: &Project) -> bool {
    project
        .extra
        .get("projectMixer")
        .and_then(|v| v.get("linkRoomSettings"))
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn apply_link(
    project: &mut Project,
    source: u64,
    before: &Value,
    after: &Value,
    was: bool,
    now: bool,
) {
    if was != now {
        let mixer = project
            .extra
            .entry("projectMixer".into())
            .or_insert_with(|| json!({}));
        mixer["linkRoomSettings"] = json!(now);
    }
    if !now {
        return;
    }
    for key in ["size", "reflectionGain"] {
        if was && before.get(key) == after.get(key) {
            continue;
        }
        let Some(value) = after.get(key) else {
            continue;
        };
        for track in &mut project.tracks {
            if track.id == source || track.is_instrumental() {
                continue;
            }
            let fx = track
                .mixer
                .entry("fxParams".into())
                .or_insert_with(Configuration::defaults);
            let Some(fx) = fx.as_object_mut() else {
                continue;
            };
            let room = fx.entry("room").or_insert_with(|| {
                json!({"enabled": false, "positionX": 0.0, "positionY": 0.0, "size": 15.0, "reflectionGain": 0.0})
            });
            if room.is_object() {
                room[key] = value.clone();
            }
        }
    }
}

/// 齐唱：声部数、分离度、座位种子。
fn show_choir(ui: &mut Ui, v: &mut Value) {
    ui.weak("把这条歌声叠成多声部一起唱：各声部带一点座位延迟与音高漂移，像几个人齐唱。");
    let mut stems = number(v, "stems", 3.0).round().clamp(1.0, 8.0) as i64;
    let mut separation = number(v, "separation", 0.7);
    let mut seed = number(v, "seed", 1.0).round().clamp(0.0, 999.0) as i64;
    ui.horizontal(|ui| {
        ui.label("声部数");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(Slider::new(&mut stems, 1..=8).suffix(" 部"))
                .on_hover_text("1 部等于不叠加；声部越多越厚，电平按 1/√n 归一")
                .changed()
            {
                v["stems"] = json!(stems);
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label("座位分离");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(Slider::new(&mut separation, 0.0..=2.0).step_by(0.05).suffix(" 米"))
                .on_hover_text("各声部之间的时间差与音高漂移幅度")
                .changed()
            {
                v["separation"] = json!(separation);
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label("座位种子");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(Slider::new(&mut seed, 0..=99))
                .on_hover_text("换一个种子就换一种座位排布，重复段落不会一模一样")
                .changed()
            {
                v["seed"] = json!(seed);
            }
        });
    });
}

fn show_room(ui: &mut Ui, v: &mut Value, linked: &mut bool) {
    ui.checkbox(linked, "链接所有歌声音轨设置");
    ui.weak("拖动圆点调整声源在房间里的位置；上方为后墙，下方为听者前方。");
    let size = number(v, "size", 15.0).max(1.0);
    let x = number(v, "positionX", 0.0);
    let y = number(v, "positionY", 0.0);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 132.0), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4, CANVAS);
    painter.rect_stroke(rect, 4, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    for i in 1..4 {
        let fx = rect.left() + rect.width() * i as f32 / 4.0;
        let fy = rect.top() + rect.height() * i as f32 / 4.0;
        painter.vline(fx, rect.y_range(), Stroke::new(1.0, GRID.gamma_multiply(0.6)));
        painter.hline(rect.x_range(), fy, Stroke::new(1.0, GRID.gamma_multiply(0.6)));
    }
    let mut px = x as f32;
    let mut py = y as f32;
    let offset = response.interact_pointer_pos().map(|pos| {
        (
            pos.x - rect.left(),
            pos.y - rect.top(),
            rect.width().max(1.0),
            rect.height().max(1.0),
        )
    });
    if response.clicked() || response.dragged() {
        if let Some((ox, oy, w, h)) = offset {
            let half = size as f32 * 0.5;
            let nx = ((ox / w) * 2.0 - 1.0) * half;
            let ny = (1.0 - oy / h) * (size as f32 * 0.5);
            px = (nx / 0.5).round() * 0.5;
            py = (ny / 0.5).round() * 0.5;
            px = px.clamp(-half, half);
            py = py.clamp(0.0, half);
        }
    }
    if (px - x as f32).abs() > f32::EPSILON || (py - y as f32).abs() > f32::EPSILON {
        v["positionX"] = json!(f64::from(px as f32));
        v["positionY"] = json!(f64::from(py as f32));
    }
    let half = size as f32 * 0.5;
    let cx = rect.left() + ((px / half) * 0.5 + 0.5).clamp(0.0, 1.0) * rect.width();
    let cy = rect.top() + (1.0 - (py / half).clamp(0.0, 1.0)) * rect.height();
    painter.line_segment(
        [pos2(cx, rect.bottom()), pos2(cx, cy)],
        Stroke::new(1.0, GREEN.gamma_multiply(0.6)),
    );
    painter.circle_filled(pos2(cx, cy), 9.0, GREEN);
    painter.text(
        pos2(cx + 12.0, cy - 12.0),
        Align2::LEFT_CENTER,
        format!("({px:.1}, {py:.1}) m"),
        FontId::proportional(11.0),
        TEXT,
    );
    painter.text(
        rect.left_bottom() + vec2(6.0, -6.0),
        Align2::LEFT_BOTTOM,
        format!("房间 {size:.0} m"),
        FontId::proportional(11.0),
        MUTED,
    );
    ui.add_space(2.0);
    knobs(
        ui,
        v,
        &[
            ("size", "空间大小", scale(5.0, 30.0, 15.0, 0.5, false, " m")),
            (
                "reflectionGain",
                "反射",
                scale(-15.0, 15.0, 0.0, 0.1, false, " dB"),
            ),
        ],
        None,
    );
}

// ---------------------------------------------------------------------------
// 均衡
// ---------------------------------------------------------------------------

const BAND_LABELS: [&str; 4] = ["低架", "低频", "中频", "高频"];

fn band_parameters(v: &Value, index: usize) -> equalizer::Parameters {
    let (p, kind) = if index == 0 {
        (&v["lowShelf"], equalizer::Kind::LowShelf)
    } else {
        (&v["filters"][index - 1], equalizer::Kind::Peak)
    };
    let default_freq = if index == 0 {
        25.0
    } else {
        [117.7, 692.8, 4077.7][index - 1]
    };
    equalizer::Parameters {
        kind,
        frequency: number(p, "freq", default_freq) as f32,
        gain: number(p, "gain", 0.0) as f32,
        q: number(p, "q", if index == 0 { 1.0 } else { 0.71 }) as f32,
    }
}

fn show_equalizer(ui: &mut Ui, v: &mut Value) {
    let mut selected = ui
        .ctx()
        .data(|d| d.get_temp::<usize>(band_id()))
        .unwrap_or(1)
        .min(3);
    let params: Vec<_> = (0..4).map(|i| band_parameters(v, i)).collect();
    // 频响曲线只在参数变化时重算（每帧重算四个频段的脉冲响应与离散傅里叶变换太慢）。
    let key: [u32; 17] = std::array::from_fn(|i| {
        if i == 0 {
            params[0].kind as u32
        } else {
            let index = (i - 1) / 4;
            let field = (i - 1) % 4 + 1;
            let p = params[index];
            match field {
                1 => p.frequency.to_bits(),
                2 => p.gain.to_bits(),
                3 => p.q.to_bits(),
                _ => match p.kind {
                    equalizer::Kind::LowShelf => 0,
                    equalizer::Kind::Peak => 1,
                },
            }
        }
    });
    let freqs: Vec<f32> = (0..64)
        .map(|i| {
            let t = i as f32 / 63.0;
            24.0 * (19_000.0_f32 / 24.0).powf(t)
        })
        .collect();
    let response: Vec<f32> = match ui
        .ctx()
        .data(|d| d.get_temp::<([u32; 17], Vec<f32>)>(Id::new("eq-response-cache")))
        .filter(|(cached, _)| *cached == key)
    {
        Some((_, cached)) => cached,
        None => {
            let response: Vec<f32> = freqs
                .iter()
                .map(|&f| {
                    params
                        .iter()
                        .map(|p| p.response_db(48_000, &[f])[0])
                        .sum::<f32>()
                        .clamp(-27.0, 27.0)
                })
                .collect();
            ui.ctx().data_mut(|d| {
                d.insert_temp(Id::new("eq-response-cache"), (key, response.clone()))
            });
            response
        }
    };
    let (rect, graph) =
        ui.allocate_exact_size(vec2(ui.available_width(), 104.0), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4, CANVAS);
    painter.rect_stroke(rect, 4, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let loudness = |f: f32| -> f32 { (f / 24.0).ln() / (19_000.0_f32 / 24.0).ln() };
    for mark in [100.0_f32, 1000.0, 10_000.0] {
        let x = rect.left() + loudness(mark).clamp(0.0, 1.0) * rect.width();
        painter.vline(x, rect.y_range(), Stroke::new(1.0, GRID.gamma_multiply(0.6)));
        painter.text(
            pos2(x + 3.0, rect.bottom() - 3.0),
            Align2::LEFT_BOTTOM,
            if mark >= 1000.0 {
                format!("{:.0}k", mark / 1000.0)
            } else {
                format!("{mark:.0}")
            },
            FontId::proportional(9.0),
            MUTED,
        );
    }
    let mid = rect.center().y;
    painter.hline(rect.x_range(), mid, Stroke::new(1.0, GRID));
    let points: Vec<Pos2> = freqs
        .iter()
        .zip(&response)
        .map(|(f, db)| {
            pos2(
                rect.left() + loudness(*f) * rect.width(),
                mid - (db / 27.0) * (rect.height() * 0.5 - 4.0),
            )
        })
        .collect();
    painter.add(Shape::line(points, Stroke::new(1.6, GREEN)));
    // 各频段的控制点，编号显示在圆点旁边。
    for (index, p) in params.iter().enumerate() {
        let x = rect.left() + loudness(p.frequency.max(24.0)) * rect.width();
        let y = mid - ((p.gain / 27.0) * (rect.height() * 0.5 - 4.0)).clamp(-1.0, 1.0)
            * (rect.height() * 0.5 - 4.0);
        let active = index == selected;
        painter.circle_filled(
            pos2(x, y.clamp(rect.top() + 5.0, rect.bottom() - 5.0)),
            if active { 7.0 } else { 5.0 },
            if active { GREEN } else { MUTED },
        );
        painter.text(
            pos2(x + 9.0, y.clamp(rect.top() + 5.0, rect.bottom() - 5.0)),
            Align2::LEFT_CENTER,
            format!("{}", index + 1),
            FontId::proportional(10.0),
            if active { TEXT } else { MUTED },
        );
    }
    if (graph.clicked() || graph.dragged())
        && let Some(pos) = graph.interact_pointer_pos()
    {
        let t = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        let target = 24.0 * (19_000.0_f32 / 24.0).powf(t);
        selected = (1..4)
            .min_by(|&a, &b| {
                let da = (params[a].frequency.max(24.0).ln() - target.ln()).abs();
                let db = (params[b].frequency.max(24.0).ln() - target.ln()).abs();
                da.total_cmp(&db)
            })
            .unwrap_or(1);
    }
    ui.ctx().data_mut(|d| d.insert_temp(band_id(), selected));
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        for (index, label) in BAND_LABELS.iter().enumerate() {
            let active = index == selected;
            if ui
                .add(
                    Button::new(RichText::new(*label).color(if active { CANVAS } else { TEXT }))
                        .fill(if active { GREEN } else { BUTTON })
                        .min_size(vec2(0.0, 26.0)),
                )
                .clicked()
            {
                selected = index;
                ui.ctx().data_mut(|d| d.insert_temp(band_id(), selected));
            }
        }
    });
    let default_freq = if selected == 0 {
        25.0
    } else {
        [117.7, 692.8, 4077.7][selected - 1]
    };
    ui.push_id(("eq-band", selected), |ui| {
        let p = if selected == 0 {
            &mut v["lowShelf"]
        } else {
            &mut v["filters"][selected - 1]
        };
        knobs(
            ui,
            p,
            &[
                (
                    "freq",
                    "频率",
                    scale(24.0, 19000.0, default_freq, 0.1, true, " Hz"),
                ),
                ("gain", "增益", scale(-24.0, 24.0, 0.0, 0.1, false, " dB")),
                (
                    "q",
                    "Q 值",
                    scale(0.1, 18.0, 0.71, 0.01, false, "").skewed(0.2),
                ),
            ],
            (selected == 0).then_some("q"),
        );
    });
}

// ---------------------------------------------------------------------------
// 压缩
// ---------------------------------------------------------------------------

fn show_compressor(ui: &mut Ui, v: &mut Value) {
    let limit = compressor::Parameters {
        attack: number(v, "attack", 0.0) as f32,
        ratio: number(v, "ratio", 4.0).max(1.0) as f32,
        threshold: number(v, "threshold", -10.0) as f32,
    };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 84.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4, CANVAS);
    painter.rect_stroke(rect, 4, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let map = |x_db: f32, y_db: f32| -> Pos2 {
        let nx = ((x_db + 70.0) / 82.0).clamp(0.0, 1.0);
        let ny = ((12.0 - y_db) / 82.0).clamp(0.0, 1.0);
        pos2(
            rect.left() + 6.0 + nx * (rect.width() - 12.0),
            rect.top() + 6.0 + ny * (rect.height() - 12.0),
        )
    };
    // 参考对角线（未压缩）。
    painter.line_segment(
        [map(-60.0, -60.0), map(10.0, 10.0)],
        Stroke::new(1.0, GRID),
    );
    // 阈值竖线。
    let threshold = limit.threshold.clamp(-70.0, 12.0);
    painter.vline(
        map(threshold, 0.0).x,
        rect.y_range(),
        Stroke::new(1.0, MUTED.gamma_multiply(0.6)),
    );
    // 传输曲线：输入 dB → 输出 dB（减去超过阈值的压缩量）。
    let slope = 1.0 - 1.0 / limit.ratio.max(1.0);
    let curve: Vec<Pos2> = (-60..=10)
        .step_by(2)
        .map(|input| {
            let over = input as f32 - threshold;
            let reduction = if over > 0.0 { over * slope } else { 0.0 };
            map(input as f32, input as f32 - reduction)
        })
        .collect();
    painter.add(Shape::line(curve, Stroke::new(1.6, GREEN)));
    ui.add_space(2.0);
    knobs(
        ui,
        v,
        &[
            (
                "threshold",
                "阈值",
                scale(-70.0, 12.0, -10.0, 0.1, false, " dB"),
            ),
            (
                "attack",
                "起音",
                scale(0.0, 0.5, 0.0, 0.001, false, " s")
                    .skewed(0.5)
                    .display_as(1000.0, " ms"),
            ),
            (
                "ratio",
                "压缩比",
                scale(1.0, 40.0, 4.0, 0.1, false, ":1").skewed(0.2),
            ),
        ],
        None,
    );
}

// ---------------------------------------------------------------------------
// 混响
// ---------------------------------------------------------------------------

fn show_reverb(ui: &mut Ui, v: &mut Value) {
    let mut selected = v
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("clean")
        .to_owned();
    ui.horizontal(|ui| {
        ui.label("类型");
        let width = (ui.available_width() - 8.0).max(40.0);
        ui.allocate_ui_with_layout(
            vec2(width, 28.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                combo(
                    ui,
                    "reverb-type",
                    &mut selected,
                    &[
                        ("clean".to_owned(), "清晰"),
                        ("hall".to_owned(), "大厅"),
                        ("room".to_owned(), "房间"),
                    ],
                );
            },
        );
    });
    v["type"] = json!(selected);
    knobs(
        ui,
        v,
        &[
            (
                "preDelay",
                "预延迟",
                scale(0.0, 0.2, 0.05, 0.001, false, " s")
                    .skewed(0.5)
                    .display_as(1000.0, " ms"),
            ),
            (
                "decay",
                "衰减",
                scale(0.1, 10.0, 1.0, 0.01, false, " s").skewed(0.5),
            ),
            (
                "dryWetRatio",
                "干湿比",
                scale(0.0, 1.0, 0.5, 0.01, false, "").display_as(100.0, "%"),
            ),
        ],
        None,
    );
}
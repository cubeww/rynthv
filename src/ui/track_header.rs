mod source;

use super::{icons::Icon, theme::*};
use crate::{app::App, model::Track};
use eframe::egui::*;

/// 轨道行高，拖动换算目标行时要用同一个值。
pub const TRACK_ROW: f32 = 56.0;
/// 拖动中的临时状态：(被拖的音轨, 目标下标)。
pub fn drag_id() -> Id {
    Id::new("track-drag-target")
}

pub fn show(app: &mut App, ui: &mut Ui, rect: Rect, track: &Track) {
    let response = ui.interact(rect, Id::new(("track", track.id)), Sense::click_and_drag());
    if response.clicked() && !track.is_instrumental() {
        app.commit_lyric();
        app.editor.select_track(track.id);
    }
    if response.double_clicked() {
        app.rename = Some(super::rename::Rename::track(track.id, &track.name));
    }
    // 按住轨道头上下拖：按行数换算落点，松手才真正换位（一步撤销）。
    if response.dragged_by(PointerButton::Primary)
        && let Some(delta) = response.total_drag_delta()
        && delta.y.abs() > 6.0
    {
        let id = drag_id();
        let index = app
            .editor
            .project
            .tracks
            .iter()
            .position(|item| item.id == track.id)
            .unwrap_or(0);
        let rows = (delta.y / TRACK_ROW).round() as isize;
        let target = (index as isize + rows)
            .clamp(0, app.editor.project.tracks.len().saturating_sub(1) as isize)
            as usize;
        ui.ctx().data_mut(|d| d.insert_temp(id, (track.id, target)));
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    if response.drag_stopped() {
        let id = drag_id();
        let dragged = ui.ctx().data_mut(|d| d.remove_temp::<(u64, usize)>(id));
        if let Some((id, target)) = dragged {
            app.commit_lyric();
            app.editor.move_track_to(id, target);
        }
    }
    response.context_menu(|ui| {
        if ui.button("重命名音轨…").clicked() {
            app.rename = Some(super::rename::Rename::track(track.id, &track.name));
            ui.close();
        }
        if ui.button("新增音轨").clicked() {
            app.editor.add_track();
            ui.close();
        }
        let at = app.editor.transport.position;
        if ui
            .add_enabled(
                !track.is_instrumental() && at > 0,
                Button::new("在播放头切分音轨"),
            )
            .on_hover_text("切点之后的内容移到紧随其后的新音轨，跨切点的音符各留一半")
            .clicked()
        {
            app.commit_lyric();
            match app.editor.split_track(track.id, at) {
                Ok(message) => app.status = message,
                Err(message) => app.status = message,
            }
            ui.close();
        }
        if ui.button("新增伴奏轨…").clicked() {
            let id = app.editor.add_instrumental_track();
            ui.close();
            app.import_audio(Some(id), ui.ctx());
        }
        let index = app
            .editor
            .project
            .tracks
            .iter()
            .position(|t| t.id == track.id)
            .unwrap();
        if ui.add_enabled(index > 0, Button::new("上移音轨")).clicked() {
            app.editor.reorder_track(track.id, -1);
            ui.close();
        }
        if ui
            .add_enabled(
                index + 1 < app.editor.project.tracks.len(),
                Button::new("下移音轨"),
            )
            .clicked()
        {
            app.editor.reorder_track(track.id, 1);
            ui.close();
        }
        ui.separator();
        if ui
            .add_enabled(app.editor.project.tracks.len() > 1, Button::new("删除音轨"))
            .clicked()
        {
            app.commit_lyric();
            app.editor.delete_track(track.id);
            ui.close();
        }
        ui.separator();
        if let Some(color) = super::track_color::picker(ui, track.disp_color) {
            app.commit_lyric();
            app.editor.set_track_color(track.id, color);
            ui.close();
        }
    });
    // 左上角的抓手：提示这一横条可以按住上下拖。
    if !track.is_instrumental() && rect.width() > 120.0 {
        let x = rect.left() + 9.0;
        let top = rect.top() + 9.0;
        for row in 0..3 {
            let y = top + row as f32 * 4.0;
            ui.painter()
                .hline(x..=x + 6.0, y, Stroke::new(1.0, MUTED.gamma_multiply(0.7)));
        }
    }
    let text_rect = Rect::from_min_max(
        rect.min + vec2(16.0, 0.0),
        pos2(rect.right() - 95.0, rect.bottom()),
    );
    let painter = ui
        .painter()
        .with_clip_rect(ui.clip_rect().intersect(text_rect));
    painter.text(
        rect.min + vec2(18.0, 17.0),
        Align2::LEFT_CENTER,
        &track.name,
        FontId::proportional(12.0),
        TEXT,
    );
    source::show(app, ui, rect, text_rect, track);
    if rect.width() < 210.0 {
        return;
    }
    for (field, label, center, min, max, reset, suffix) in [
        (
            "gainDecibel",
            "音量",
            pos2(rect.right() - 79.0, rect.top() + 23.0),
            -48.0,
            12.0,
            0.0,
            " dB",
        ),
        (
            "pan",
            "声像",
            pos2(rect.right() - 49.0, rect.top() + 23.0),
            -1.0,
            1.0,
            0.0,
            "",
        ),
    ] {
        let old = track
            .mixer
            .get(field)
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(reset);
        let response = knob(ui, (track.id, field), center, old, min, max, reset);
        let response = response.on_hover_text(format!("{label}  {old:.2}\n点开精调，上下拖动快速调整"));
        // 手指上下拖：位移按整个行程算，二十来个像素就是一档，比原来细。
        if response.drag_started() {
            app.editor.begin("调整混音");
        }
        if response.dragged() {
            let next = (old - response.drag_delta().y as f64 * (max - min) / 120.0).clamp(min, max);
            set_mixer(app, track.id, field, next);
        }
        if response.drag_stopped() {
            app.editor.finish();
        }
        // 轻点弹出滑条：旋钮本体太小，手机上很难一直按住。
        Popup::menu(&response).show(|ui| {
            ui.set_width(190.0);
            ui.label(
                RichText::new(format!("{label}  {:.2}{suffix}", current(app, track.id, field, reset)))
                    .size(12.0),
            );
            let mut value = current(app, track.id, field, reset);
            let slider = ui.add(
                Slider::new(&mut value, min..=max)
                    .show_value(false)
                    .trailing_fill(true),
            );
            if slider.drag_started() || slider.clicked() {
                app.editor.begin("调整混音");
            }
            if slider.changed() {
                set_mixer(app, track.id, field, value);
            }
            if slider.drag_stopped() {
                app.editor.finish();
            }
            ui.horizontal(|ui| {
                if ui.button("复位").clicked() {
                    app.editor.begin("调整混音");
                    set_mixer(app, track.id, field, reset);
                    app.editor.finish();
                }
                if field == "pan" {
                    if ui.button("居中").clicked() {
                        app.editor.begin("调整混音");
                        set_mixer(app, track.id, field, 0.0);
                        app.editor.finish();
                    }
                } else if ui.button("静音 -∞").clicked() {
                    app.editor.begin("调整混音");
                    set_mixer(app, track.id, field, min);
                    app.editor.finish();
                }
            });
        });
        if field == "pan" {
            Icon::Pan.paint(
                ui,
                Rect::from_center_size(pos2(center.x, rect.top() + 43.0), vec2(13.0, 13.0)),
                Color32::from_rgb(120, 117, 124),
            );
        } else {
            let x = center.x - 6.0;
            for i in 0..6 {
                ui.painter().vline(
                    x + i as f32 * 2.0,
                    rect.top() + 45.0 - (1.0 + i as f32)..=rect.top() + 45.0,
                    Stroke::new(1.0, MUTED.gamma_multiply(0.55)),
                );
            }
        }
    }
    for (field, text, y) in [("mute", "M", 10.0), ("solo", "S", 30.0)] {
        let value = track
            .mixer
            .get(field)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let r = Rect::from_min_size(pos2(rect.right() - 27.0, rect.top() + y), vec2(16.0, 16.0));
        let response = ui.interact(r, Id::new((track.id, field)), Sense::click());
        ui.painter().rect_filled(
            r,
            2,
            if value {
                GREEN
            } else if response.hovered() {
                BUTTON_HOVER
            } else {
                BUTTON
            },
        );
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(9.0),
            if value { CANVAS } else { TEXT },
        );
        if response
            .on_hover_text(if field == "mute" {
                "音轨静音"
            } else {
                "音轨独奏"
            })
            .clicked()
        {
            app.editor.begin("音轨混音");
            app.editor
                .project
                .tracks
                .iter_mut()
                .find(|t| t.id == track.id)
                .unwrap()
                .mixer
                .insert(field.into(), (!value).into());
            app.editor.finish();
        }
    }
}
fn knob(
    ui: &mut Ui,
    id: (u64, &str),
    center: Pos2,
    value: f64,
    min: f64,
    max: f64,
    reset: f64,
) -> Response {
    // 热区比旋钮本身大一圈，手指按在边缘也能抓住。
    let rect = Rect::from_center_size(center, vec2(34.0, 34.0));
    let response = ui.interact(rect, Id::new(id), Sense::click_and_drag());
    ui.painter().circle_filled(
        center,
        9.5,
        if response.is_pointer_button_down_on() || response.hovered() {
            BUTTON_HOVER
        } else {
            Color32::from_rgb(77, 75, 81)
        },
    );
    let normalized = if value <= reset {
        ((value - reset) / (reset - min).max(1e-6)) * 0.5 + 0.5
    } else {
        ((value - reset) / (max - reset).max(1e-6)) * 0.5 + 0.5
    };
    let angle = (-225.0 + normalized as f32 * 270.0).to_radians();
    let end = center + vec2(angle.cos(), angle.sin()) * 8.0;
    ui.painter()
        .line_segment([center, end], Stroke::new(1.0, MUTED));
    response
}

fn current(app: &App, track: u64, field: &str, reset: f64) -> f64 {
    app.editor
        .project
        .tracks
        .iter()
        .find(|t| t.id == track)
        .and_then(|t| t.mixer.get(field))
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(reset)
}

fn set_mixer(app: &mut App, track: u64, field: &str, value: f64) {
    if let Some(track) = app.editor.project.tracks.iter_mut().find(|t| t.id == track) {
        track.mixer.insert(field.into(), value.into());
    }
}

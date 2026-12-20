use crate::{
    app::App,
    ui::{theme::*, track_color::TrackColors},
};
use eframe::egui::*;

pub fn draw(app: &App, ui: &Ui, canvas: Rect) {
    let top_pitch = app.view.top_pitch;
    let row_height = app.view.row_height;
    let scale = super::scale_guide::effective(app);
    let accent = TrackColors::new(app.editor.current_track()).accent;
    let scale_color =
        BLACK_ROW.lerp_to_gamma(Color32::from_rgb(accent.r(), accent.g(), accent.b()), 0.09);
    let painter = ui
        .painter()
        .with_clip_rect(canvas.intersect(ui.clip_rect()));
    let count = (canvas.height() / row_height).ceil() as i32 + 2;
    for row in -2..count {
        let pitch = top_pitch.floor() as i32 - row;
        let y = canvas.top() + (top_pitch - pitch as f32) * row_height;
        let r = Rect::from_min_max(pos2(canvas.left(), y), pos2(canvas.right(), y + row_height));
        let fill = if scale.enabled {
            if scale.contains(pitch) {
                scale_color
            } else {
                BLACK_ROW
            }
        } else if super::keyboard::white_index(pitch).is_some() {
            ROW
        } else {
            BLACK_ROW
        };
        painter.rect_filled(r, 0, fill);
        painter.hline(
            r.x_range(),
            y,
            Stroke::new(0.5, Color32::from_rgb(43, 42, 45)),
        );
    }
    drop(painter);
    // 歌手立绘：靠右、等比、半透明，网格和音符盖在上面。
    if app.preferences.show_singer_art {
        // 尺寸倍数来自设置（0.4 ~ 1.5）；默认 0.97 高度。
        let scale = app.preferences.portrait_scale.clamp(0.3, 1.6);
        let height = canvas.height() * 0.97 * scale;
        let width = (height * 0.8).min(canvas.width() * 0.62 * scale.max(0.8));
        if width > 24.0 {
            let rect = Rect::from_min_max(
                pos2(canvas.right() - width - 6.0, canvas.bottom() - height),
                pos2(canvas.right() - 6.0, canvas.bottom()),
            );
            crate::ui::voice_library::paint_singer_watermark(app, ui, rect);
        }
    }
}

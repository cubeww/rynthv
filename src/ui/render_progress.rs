//! 待合成区间遮罩：告诉用户「这一段还在算」。
//!
//! 手机上合成比桌面慢得多，长句要等十几秒。这里把还没出声的区间盖一层很淡的
//! 灰白，前端再画一条亮边；音频填进来以后遮罩自己退掉，不需要额外的转圈动画。

use crate::{
    app::App,
    model::QUARTER,
    synthesis::plan::OwnerId,
    ui::{state::Viewport, timeline},
};
use eframe::egui::*;

pub(super) fn paint(
    app: &App,
    ui: &Ui,
    track: u64,
    owner: OwnerId,
    region: Rect,
    canvas: Rect,
    view: &Viewport,
) {
    if !app.show_render_progress {
        return;
    }
    let clip = region.intersect(canvas).intersect(ui.clip_rect());
    if !clip.is_positive() || view.beat_width <= 0.0 {
        return;
    }
    let quarter = QUARTER as f64;
    let visible = (timeline::beat_at(canvas, view, clip.left()) * quarter) as i64
        ..(timeline::beat_at(canvas, view, clip.right()) * quarter) as i64;
    if visible.is_empty() {
        return;
    }
    let painter = ui.painter().with_clip_rect(clip);
    for range in app.synthesis.rendering_ranges(track, owner, visible) {
        let left = timeline::x_at(canvas, view, range.start as f64 / quarter);
        let right = timeline::x_at(canvas, view, range.end as f64 / quarter);
        let pending = Rect::from_min_max(pos2(left, region.top()), pos2(right, region.bottom()))
            .intersect(clip);
        if !pending.is_positive() {
            continue;
        }
        painter.rect_filled(pending, 1, Color32::from_rgba_unmultiplied(226, 226, 226, 34));
        // 亮边跟着渲染往前走，比纯色块更容易看出进展。
        let edge = Rect::from_min_max(
            pending.min,
            pos2((pending.left() + 2.0).min(pending.right()), pending.bottom()),
        );
        painter.rect_filled(edge, 0, Color32::from_rgba_unmultiplied(255, 255, 255, 90));
    }
}

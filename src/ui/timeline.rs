use super::state::Viewport;
use crate::model::{TimeAxis, beats, ticks};
use eframe::egui::*;
use std::time::Instant;

mod drawing;
pub mod loop_region;
pub use drawing::{draw_ruler, grid, playhead, playhead_line};

pub const GUTTER: f32 = 48.0;
pub const ARRANGEMENT_GRID: f64 = 1.0;

fn grid_step(view: &Viewport, step: f64) -> f64 {
    step.max(5.0 / view.beat_width as f64)
}

pub fn snap_arrangement_position(view: &Viewport, time: &TimeAxis, beat: f64) -> i64 {
    let beat = beat.max(0.0);
    let step = grid_step(view, ARRANGEMENT_GRID);
    let position = ticks(beat);
    let (bar, start) = time.bar_at(position);
    // Bar boundaries may fall between quarter-note lines (for example, in 7/8).
    [
        ticks((beat / step).round() * step),
        start,
        time.bar_position(bar.saturating_add(1)),
    ]
    .into_iter()
    .min_by_key(|candidate| candidate.abs_diff(position))
    .unwrap()
}
pub fn x_at(rect: Rect, view: &Viewport, beat: f64) -> f32 {
    rect.left() + ((beat - view.start) * view.beat_width as f64) as f32
}
pub fn beat_at(rect: Rect, view: &Viewport, x: f32) -> f64 {
    view.start + (x - rect.left()) as f64 / view.beat_width as f64
}

/// Advance by whole visible pages, leaving a little room for the playhead cap
/// and the piano's vertical scrollbar. Backward seeks/loops use the same rule.
pub fn follow_playhead(ui: &Ui, rect: Rect, view: &mut Viewport, position: i64, playing: bool) {
    if !playing || rect.width() <= 12.0 {
        return;
    }
    // Never change the coordinate system under an active pointer gesture.
    let interacting = ui.input(|input| {
        input.pointer.any_down()
            || (input.pointer.hover_pos().is_some_and(|p| rect.contains(p))
                && input
                    .raw
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::MouseWheel { .. })))
    });
    if interacting {
        return;
    }
    let visible = f64::from(rect.width() - 8.0) / f64::from(view.beat_width);
    let position = beats(position).max(0.0);
    let relative = position - view.start;
    if relative < 0.0 || relative >= visible {
        // A delayed frame or an explicit seek can skip more than one page.
        view.start = (view.start + (relative / visible).floor() * visible).max(0.0);
    }
}

/// 播放时把播放头锁在水平中央（屏幕正中），谱面向左匀速滚动。
///
/// 音频位置来自声卡回调，一次一块（十几毫秒一跳），直接照搬会让画面
/// 一顿一顿地跳格子。这里用一个很短的一阶平滑（约 30ms）把台阶摊平，
/// 视觉上是连续滚动，代价只有十几像素的固定滞后。
pub fn follow_playhead_center(
    ui: &Ui,
    rect: Rect,
    view: &mut Viewport,
    position: i64,
    playing: bool,
) -> Option<i64> {
    let clock = Id::new("playhead-follow-clock");
    if !playing || rect.width() <= 24.0 {
        ui.ctx().data_mut(|data| data.remove::<(Instant, f64)>(clock));
        return None;
    }
    // 手指在屏幕上操作时让开，不和手势抢坐标系。
    let interacting = ui.input(|input| {
        input.pointer.any_down()
            || (input.pointer.hover_pos().is_some_and(|p| rect.contains(p))
                && input
                    .raw
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::MouseWheel { .. })))
    });
    if interacting {
        ui.ctx().data_mut(|data| data.remove::<(Instant, f64)>(clock));
        return None;
    }
    let target = beats(position).max(0.0);
    let now = Instant::now();
    let half = ((rect.center().x - rect.left()) as f64 / f64::from(view.beat_width)).max(0.0);
    let page = f64::from(rect.width()) / f64::from(view.beat_width);
    let smoothed = ui.ctx().data_mut(|data| {
        let smoothed = match data.get_temp::<(Instant, f64)>(clock) {
            // 播放中的正常前进：按帧间隔做短平滑，把声卡分块的台阶摊开。
            Some((last_time, last)) if (target - last).abs() <= page => {
                let elapsed = now.duration_since(last_time).as_secs_f64();
                let alpha = (1.0 - (-elapsed / 0.03).exp()).clamp(0.0, 1.0);
                last + (target - last) * alpha
            }
            // 起播、拖进度、循环回卷：不要从上一处慢慢滑过来，直接落位。
            _ => target,
        };
        data.insert_temp(clock, (now, smoothed));
        smoothed
    });
    view.start = (smoothed - half).max(0.0);
    Some(ticks(smoothed.max(0.0)))
}

/// 以 anchor_x 为不动点横向缩放时间轴：放大时锚点下的那一拍原地不动。
pub fn zoom(view: &mut Viewport, rect: Rect, anchor_x: f32, factor: f32) {
    if !factor.is_finite() || factor <= 0.0 {
        return;
    }
    let anchor = beat_at(rect, view, anchor_x);
    view.beat_width = (view.beat_width * factor).clamp(MIN_BEAT_WIDTH, MAX_BEAT_WIDTH);
    view.start = (anchor - (anchor_x - rect.left()) as f64 / f64::from(view.beat_width)).max(0.0);
}

pub const MIN_BEAT_WIDTH: f32 = 8.0;
pub const MAX_BEAT_WIDTH: f32 = 640.0;

pub fn scroll(ui: &Ui, response: &Response, rect: Rect, view: &mut Viewport) -> f32 {
    if !response.contains_pointer() {
        return 0.0;
    }
    let (delta, modifiers, pointer) = ui.input(|i| {
        let delta = i
            .raw
            .events
            .iter()
            .fold(Vec2::ZERO, |sum, event| match event {
                Event::MouseWheel { unit, delta, .. } => {
                    sum + *delta
                        * match unit {
                            MouseWheelUnit::Point => 1.0,
                            MouseWheelUnit::Line => 24.0,
                            MouseWheelUnit::Page => rect.height(),
                        }
                }
                _ => sum,
            });
        (delta, i.modifiers, i.pointer.hover_pos())
    });
    if modifiers.ctrl && delta.y != 0.0 {
        let x = pointer.map_or(rect.center().x, |p| p.x);
        let anchor = beat_at(rect, view, x);
        view.beat_width =
            (view.beat_width * (delta.y * 0.002).exp()).clamp(MIN_BEAT_WIDTH, MAX_BEAT_WIDTH);
        view.start = (anchor - (x - rect.left()) as f64 / view.beat_width as f64).max(0.0);
    } else if modifiers.shift || delta.x != 0.0 {
        view.start = (view.start - (delta.x + delta.y) as f64 / view.beat_width as f64).max(0.0);
    } else {
        return delta.y;
    }
    0.0
}

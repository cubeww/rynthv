use super::{
    Gesture,
    gestures::{pitch_at, start_gesture, update_gesture},
    lyrics::lyric,
    scene,
};
use crate::{
    app::App,
    model::*,
    ui::{theme::*, timeline::*},
};
use eframe::egui::*;
use std::collections::BTreeSet;

/// 钢琴窗音高行高的上下限，和 ViewState 校验保持一致。
pub(super) const MIN_PITCH: f32 = 12.0;
pub(super) const MAX_PITCH: f32 = 127.0;
pub(super) const MIN_ROW: f32 = 8.0;
pub(super) const MAX_ROW: f32 = 120.0;

/// 以中心为锚点缩放音高行高，锚点对着的那个音高不动。
pub(super) fn zoom_pitch_rows(
    view: &mut crate::ui::state::ViewState,
    canvas: Rect,
    anchor_y: f32,
    factor: f32,
) {
    if !factor.is_finite() || factor <= 0.0 {
        return;
    }
    let pitch = view.top_pitch - (anchor_y - canvas.top()) / view.row_height;
    view.row_height = (view.row_height * factor).clamp(MIN_ROW, MAX_ROW);
    view.top_pitch =
        (pitch + (anchor_y - canvas.top()) / view.row_height).clamp(MIN_PITCH, MAX_PITCH);
}

pub(super) fn zoom_time(
    view: &mut crate::ui::state::Viewport,
    canvas: Rect,
    anchor_x: f32,
    factor: f32,
) {
    crate::ui::timeline::zoom(view, canvas, anchor_x, factor);
}

pub fn note_rect(note: &Note, offset: i64, pitch_offset: i32, rect: Rect, app: &App) -> Rect {
    let x = x_at(rect, &app.view.piano, beats(note.onset + offset));
    let y = rect.top()
        + (app.view.top_pitch - (note.pitch + pitch_offset) as f32) * app.view.row_height;
    Rect::from_min_size(
        pos2(x, y + 1.0),
        vec2(
            (beats(note.duration) * app.view.piano.beat_width as f64) as f32,
            app.view.row_height - 2.0,
        ),
    )
}
pub fn show(app: &mut App, ui: &mut Ui) {
    let all = ui.max_rect();
    if ui.rect_contains_pointer(all) && ui.input(|input| input.pointer.any_pressed()) {
        crate::ui::lanes::parameter_deactivate(app);
        crate::ui::phonemes::phoneme_deactivate(app);
    }
    let phoneme_dragging = crate::ui::phonemes::phoneme_dragging(app);
    ui.painter().rect_filled(all, 0, PANEL);
    let ruler = Rect::from_min_max(
        pos2(all.left() + GUTTER, all.top()),
        pos2(all.right(), all.top() + 38.0),
    );
    let canvas = Rect::from_min_max(
        pos2(ruler.left(), ruler.bottom() + 20.0),
        all.max - vec2(0.0, 6.0),
    );
    if canvas.height() < 8.0 {
        return;
    }
    // 编排区点了标尺：钢琴窗直接跳到指针所在小节。
    if let Some(bar_start) = app.piano_focus.take() {
        app.view.piano.start = (beats(bar_start) - 0.2).max(0.0);
    }
    // 工具条上按了缩放就这一帧按画布中心执行（手机单手也能用）。
    let request = ui
        .ctx()
        .data_mut(|data| data.remove_temp::<(f32, f32)>(Id::new("piano-zoom-request")));
    if let Some((time, rows)) = request {
        if (time - 1.0).abs() > 1e-3 {
            zoom_time(&mut app.view.piano, canvas, canvas.center().x, time);
        }
        if (rows - 1.0).abs() > 1e-3 {
            zoom_pitch_rows(&mut app.view, canvas, canvas.center().y, rows);
        }
    }
    // 双指捏合：横捏缩放时间轴、竖捏缩放音高行高、斜捏两样一起；
    // 两指一起移动就是平移，和图片缩放的手感一致。
    if let Some(touch) = ui.input(|input| input.multi_touch())
        && touch.num_touches >= 2
        && canvas.contains(touch.center_pos)
    {
        // 第二根手指落下时，第一个指头可能已经在拖音符了，先撤销那次编辑。
        if app.gesture.is_some() || app.group_gesture.is_some() {
            app.editor.cancel();
        }
        app.gesture = None;
        app.group_gesture = None;
        let zoom = touch.zoom_delta_2d;
        if (zoom.x - 1.0).abs() > 1e-3 {
            zoom_time(&mut app.view.piano, canvas, touch.center_pos.x, zoom.x);
        }
        if (zoom.y - 1.0).abs() > 1e-3 {
            zoom_pitch_rows(&mut app.view, canvas, touch.center_pos.y, zoom.y);
        }
        if touch.translation_delta != Vec2::ZERO {
            app.view.piano.start = (app.view.piano.start
                - touch.translation_delta.x as f64 / f64::from(app.view.piano.beat_width))
            .max(0.0);
            app.view.top_pitch = (app.view.top_pitch
                + touch.translation_delta.y / app.view.row_height)
                .clamp(MIN_PITCH, MAX_PITCH);
        }
    }
    let pan = app.view_pan.drag(
        ui,
        crate::ui::view_pan::Target::Piano,
        Rect::from_min_max(all.min, canvas.max - vec2(6.0, 0.0)),
        app.gesture.is_none() && app.group_gesture.is_none() && !phoneme_dragging,
    );
    app.view.piano.start =
        (app.view.piano.start - pan.x as f64 / app.view.piano.beat_width as f64).max(0.0);
    let response = ui.interact(canvas, Id::new("piano-canvas"), Sense::click_and_drag());
    let vertical = if phoneme_dragging
        || matches!(app.gesture, Some(Gesture::Pitch(_) | Gesture::Anchor(_)))
    {
        0.0
    } else if app.view_pan.is_active() {
        pan.y
    } else {
        scroll(ui, &response, canvas, &mut app.view.piano)
    };
    app.view.top_pitch = (app.view.top_pitch + vertical / app.view.row_height).clamp(12.0, 127.0);
    let following = app.editor.transport.playing
        && app.gesture.is_none()
        && app.group_gesture.is_none()
        && app.audio_drag.is_none()
        && !phoneme_dragging
        && !app.view_pan.is_active();
    let mut shown_position = app.editor.transport.position;
    if app.preferences.center_playhead {
        // 播放时把当前唱到的音符钉在屏幕水平中间，播放头用同一份平滑位置，
        // 否则谱面在动、播放头在跳格子，反而更晃。
        if let Some(smoothed) = follow_playhead_center(
            ui,
            Rect::from_min_max(ruler.min, canvas.max),
            &mut app.view.piano,
            app.editor.transport.position,
            following,
        ) {
            shown_position = smoothed;
        }
    } else {
        follow_playhead(
            ui,
            Rect::from_min_max(ruler.min, canvas.max),
            &mut app.view.piano,
            app.editor.transport.position,
            following,
        );
    }
    super::background::draw(app, ui, canvas);
    super::keyboard::show(app, ui, all, canvas);
    super::scale_guide::draw_tonic_lines(app, ui, canvas);
    grid(
        ui,
        Rect::from_min_max(pos2(ruler.left(), ruler.bottom()), canvas.max),
        &app.view.piano,
        &app.editor.project.time,
        app.view.step(),
    );
    loop_region::show(
        ui,
        Id::new("piano-ruler"),
        ruler,
        &app.view.piano,
        &mut app.editor.transport,
        loop_region::RulerOptions {
            marker_step: app.view.snap.then_some(app.view.step()),
            seek_step: app.view.snap.then_some(app.view.step()),
            enabled: !app.view_pan.is_active()
                && app.gesture.is_none()
                && app.group_gesture.is_none()
                && app.audio_drag.is_none()
                && !phoneme_dragging,
        },
    );
    draw_ruler(
        ui,
        ruler,
        &app.view.piano,
        &app.editor.project.time,
        app.view.step(),
    );
    let groups = scene::snapshot(app);
    if !app.editor.current_track().is_instrumental()
        && app.group_gesture.is_none()
        && !app.view_pan.is_active()
        && !phoneme_dragging
    {
        if app.piano_tool == super::Tool::PitchDraw {
            super::pitch_edit::interaction(app, ui, &response, canvas);
        } else if app.piano_tool == super::Tool::PitchAnchor {
            super::pitch_anchor::interaction(app, ui, &response, canvas);
        } else {
            interaction(app, ui, &response, canvas, &groups);
        }
    }
    let groups = scene::snapshot(app);
    super::background_notes::draw(app, ui, canvas);
    super::rendered::waveforms(app, ui, canvas, &groups);
    scene::draw_notes(app, ui, canvas, &groups);
    super::rendered::phonemes(app, ui, canvas, &groups);
    super::rendered::pitch(app, ui, canvas, &groups);
    super::pitch_edit::draw(app, ui, canvas, &groups);
    super::pitch_anchor::draw(app, ui, canvas);
    super::retakes::show(app, ui, canvas, &groups);
    scene::headers(app, ui, canvas, &groups);
    if let Some(Gesture::Select { origin, .. }) = &app.gesture
        && let Some(p) = ui.input(|i| i.pointer.interact_pos())
    {
        let r = Rect::from_two_pos(*origin, p).intersect(canvas);
        ui.painter().rect_filled(r, 0, GREEN.gamma_multiply(0.12));
        ui.painter()
            .rect_stroke(r, 0, Stroke::new(1.0, GREEN), StrokeKind::Inside);
    }
    playhead(
        ui,
        Rect::from_min_max(ruler.min, canvas.max),
        ruler.bottom(),
        &app.view.piano,
        shown_position,
    );
    if !app.piano_tool.is_pitch()
        && let Some(reference) = app.editor.active_ref().cloned()
    {
        lyric(app, ui, canvas, &reference);
    }
    crate::ui::scrollbars::horizontal(
        ui,
        "piano-scrollbar",
        Rect::from_min_max(
            pos2(canvas.left() + 2.0, all.bottom() - 6.0),
            all.max - vec2(8.0, 0.0),
        ),
        &mut app.view.piano,
        beats(app.editor.project.end()) + 32.0,
    );
    crate::ui::scrollbars::vertical(
        ui,
        Rect::from_min_max(pos2(canvas.right() - 6.0, canvas.top()), canvas.max),
        &mut app.view.top_pitch,
        app.view.row_height,
    );
}
fn interaction(
    app: &mut App,
    ui: &mut Ui,
    response: &Response,
    canvas: Rect,
    groups: &[scene::SceneGroup],
) {
    if app.piano_tool.is_pan() {
        response.clone().on_hover_cursor(CursorIcon::Grab);
        if response.drag_started_by(PointerButton::Primary) {
            start_gesture(app, ui, canvas, groups);
        }
        if response.dragged_by(PointerButton::Primary) {
            update_gesture(app, ui, canvas);
        }
        if response.drag_stopped_by(PointerButton::Primary) {
            app.gesture = None;
        }
        return;
    }
    let hit = response
        .interact_pointer_pos()
        .and_then(|p| scene::hit_note(app, groups, canvas, p));
    if let Some(p) = ui.input(|i| i.pointer.hover_pos())
        && let Some((r, n)) = scene::hit_note(app, groups, canvas, p)
    {
        let rect = note_rect(&n, r.blick_offset, r.pitch_offset, canvas, app);
        let edge = super::resize_edge(rect.width());
        if (p.x - rect.left()).abs() < edge || (p.x - rect.right()).abs() < edge {
            response
                .clone()
                .on_hover_cursor(CursorIcon::ResizeHorizontal);
        }
    }
    if response.double_clicked()
        && let Some(p) = response.interact_pointer_pos()
    {
        app.commit_lyric();
        if let Some((reference, note)) = hit {
            app.editor.select_reference(app.editor.track, reference.id);
            app.editor.selected = BTreeSet::from([note.id]);
            // 手机端不再用双击填词：歌词统一走长按菜单的「填入歌词…」（系统键盘）。
            #[cfg(not(target_os = "android"))]
            app.edit_lyric();
        } else {
            app.editor.begin("创建音符");
            let at = ticks(app.view.snap_beat(beat_at(canvas, &app.view.piano, p.x))).max(0);
            if app
                .editor
                .add_note(at, QUARTER, pitch_at(app, canvas, p.y))
                .is_none()
            {
                app.status = "请在音符组范围内创建音符，或在编排中插入新的音符组".into();
            }
            app.editor.finish();
        }
    } else if response.clicked()
        && let Some(p) = response.interact_pointer_pos()
    {
        app.commit_lyric();
        if let Some((reference, note)) = hit {
            app.editor.select_reference(app.editor.track, reference.id);
            if ui.input(|i| i.modifiers.ctrl || i.modifiers.shift) {
                if !app.editor.selected.remove(&note.id) {
                    app.editor.selected.insert(note.id);
                }
            } else {
                app.editor.selected = BTreeSet::from([note.id]);
            }
        } else {
            let at = ticks(beat_at(canvas, &app.view.piano, p.x));
            if let Some(id) = app.editor.group_at(at) {
                app.editor.select_reference(app.editor.track, id);
            } else {
                app.editor.select_track(app.editor.track);
            }
            app.editor.selected.clear();
        }
    }
    if response.secondary_clicked()
        && let Some(p) = response.interact_pointer_pos()
        && let Some((reference, note)) = scene::hit_note(app, groups, canvas, p)
    {
        app.commit_lyric();
        app.editor.select_reference(app.editor.track, reference.id);
        if !app.editor.selected.contains(&note.id) {
            app.editor.selected = BTreeSet::from([note.id]);
        }
    }
    response.context_menu(|ui| note_menu(app, ui));
    if response.drag_started_by(PointerButton::Primary) {
        start_gesture(app, ui, canvas, groups);
    }
    if response.dragged_by(PointerButton::Primary) {
        update_gesture(app, ui, canvas);
    }
    if response.drag_stopped_by(PointerButton::Primary) {
        app.editor.finish();
        app.gesture = None;
    }
}

/// 音符右键菜单的全部条目：桌面右键与手机长按共用同一份。
pub(crate) fn note_menu(app: &mut App, ui: &mut Ui) {
    let selected = !app.editor.selected.is_empty();
    if ui
        .add_enabled(selected, Button::new("填入歌词…").shortcut_text("Ctrl+L"))
        .clicked()
    {
        crate::ui::fill_lyrics::open(app);
        ui.close();
    }
    if ui.add_enabled(selected, Button::new("静音音符")).clicked() {
        app.editor.mute_selected();
        ui.close();
    }
    ui.separator();
    crate::ui::retakes::commands(app, ui);
    ui.separator();
    if ui
        .add_enabled(selected, Button::new("复制").shortcut_text("Ctrl+C"))
        .clicked()
    {
        crate::ui::chrome::edit::copy(app, ui.ctx());
        ui.close();
    }
    if ui
        .add_enabled(selected, Button::new("剪切").shortcut_text("Ctrl+X"))
        .clicked()
    {
        crate::ui::chrome::edit::cut(app, ui.ctx());
        ui.close();
    }
    if ui
        .add_enabled(
            crate::ui::chrome::edit::can_paste(app),
            Button::new("粘贴").shortcut_text("Ctrl+V"),
        )
        .on_hover_text("在播放游标处粘贴音符")
        .clicked()
    {
        crate::ui::chrome::edit::paste(app, ui.ctx());
        ui.close();
    }
    if ui
        .add_enabled(selected, Button::new("删除所选音符"))
        .clicked()
    {
        app.editor.delete_selected();
        ui.close();
    }
}

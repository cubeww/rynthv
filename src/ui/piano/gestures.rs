use super::{Gesture, NoteDrag, canvas::note_rect};
use crate::{app::App, model::*, ui::timeline::*};
use eframe::egui::*;
use std::collections::BTreeSet;
pub(super) fn pitch_at(app: &App, rect: Rect, y: f32) -> i32 {
    (app.view.top_pitch - (y - rect.top()) / app.view.row_height).ceil() as i32
}
pub(super) fn start_gesture(
    app: &mut App,
    ui: &Ui,
    rect: Rect,
    groups: &[super::scene::SceneGroup],
) {
    let Some(origin) = ui.input(|i| i.pointer.press_origin()) else {
        return;
    };
    let modifiers = ui.input(|i| i.modifiers);
    app.commit_lyric();
    if app.piano_tool.is_pan() {
        // 滑动模式：整个画布只用来平移，不碰音符。
        app.gesture = Some(Gesture::Pan { last: origin });
        return;
    }
    if let Some((reference, note)) = super::scene::hit_note(app, groups, rect, origin) {
        app.editor.select_reference(app.editor.track, reference.id);
        let r = note_rect(
            &note,
            reference.blick_offset,
            reference.pitch_offset,
            rect,
            app,
        );
        if !app.editor.selected.contains(&note.id) {
            app.editor.selected = BTreeSet::from([note.id]);
        }
        // 手机上手指比鼠标粗得多，边缘热区要够宽，否则永远只能拖整块。
        // 短音符按宽度的 35% 收缩，免得整个音符都变成「边缘」。
        let edge = super::resize_edge(r.width());
        let kind = if origin.x > r.right() - edge {
            NoteDrag::Right
        } else if origin.x < r.left() + edge {
            NoteDrag::Left
        } else {
            NoteDrag::Move
        };
        app.editor.begin("拖动音符");
        let mut selected: Vec<_> = app
            .editor
            .notes()
            .iter()
            .filter(|n| app.editor.selected.contains(&n.id))
            .cloned()
            .collect();
        if modifiers.alt && !modifiers.ctrl && matches!(kind, NoteDrag::Move) {
            for n in &mut selected {
                n.renew_identity();
            }
            app.editor.selected = selected.iter().map(|n| n.id).collect();
            app.editor
                .group_mut()
                .unwrap()
                .notes
                .extend(selected.clone());
        }
        app.gesture = Some(Gesture::Notes {
            origin,
            notes: selected,
            kind,
            anchor: match kind {
                NoteDrag::Right => note.onset + note.duration,
                _ => note.onset,
            },
        });
    } else if app.piano_tool == super::Tool::NoteDraw || modifiers.ctrl {
        app.editor.begin("创建音符");
        let beat = beat_at(rect, &app.view.piano, origin.x);
        let at = ticks(if app.view.snap && !(modifiers.ctrl && modifiers.alt) {
            app.view.snap_beat(beat)
        } else {
            beat
        })
        .max(0);
        if let Some(id) =
            app.editor
                .add_note(at, ticks(app.view.step()), pitch_at(app, rect, origin.y))
        {
            let onset = at - app.editor.active_ref().unwrap().blick_offset;
            app.gesture = Some(Gesture::Create { origin, id, onset });
        } else {
            app.editor.finish();
        }
    } else {
        let at = ticks(beat_at(rect, &app.view.piano, origin.x));
        if let Some(id) = app.editor.group_at(at) {
            app.editor.select_reference(app.editor.track, id);
        }
        let initial = if modifiers.shift {
            app.editor.selected.clone()
        } else {
            BTreeSet::new()
        };
        app.gesture = Some(Gesture::Select { origin, initial });
    }
}
pub(super) fn update_gesture(app: &mut App, ui: &Ui, rect: Rect) {
    let Some(p) = ui.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    let Some(gesture) = app.gesture.take() else {
        return;
    };
    if let Gesture::Pan { last } = &gesture {
        let dx = p.x - last.x;
        let dy = p.y - last.y;
        app.view.piano.start = (app.view.piano.start
            - dx as f64 / app.view.piano.beat_width.max(1.0) as f64)
            .max(0.0);
        app.view.top_pitch = (app.view.top_pitch + dy / app.view.row_height).clamp(12.0, 127.0);
        app.gesture = Some(Gesture::Pan { last: p });
        return;
    }
    let modifiers = ui.input(|i| i.modifiers);
    let snapping = app.view.snap && !(modifiers.ctrl && modifiers.alt);
    let minimum = ticks(if snapping { app.view.step() } else { 0.01 });
    let Some(reference) = app.editor.active_ref().cloned() else {
        return;
    };
    match &gesture {
        Gesture::Notes {
            origin,
            notes,
            kind,
            anchor,
        } => {
            let raw = ticks((p.x - origin.x) as f64 / app.view.piano.beat_width as f64);
            let mut delta = if snapping {
                ticks(
                    app.view
                        .snap_beat(beats(anchor + reference.blick_offset + raw)),
                ) - reference.blick_offset
                    - anchor
            } else {
                raw
            };
            let mut pitch = ((origin.y - p.y) / app.view.row_height).round() as i32;
            if modifiers.ctrl && !modifiers.alt {
                if modifiers.shift {
                    delta = 0;
                } else {
                    pitch = 0;
                }
            }
            let min_pitch = notes.iter().map(|n| n.pitch).min().unwrap_or(0);
            let max_pitch = notes.iter().map(|n| n.pitch).max().unwrap_or(127);
            pitch = pitch.clamp(-min_pitch, 127 - max_pitch);
            let min_onset = notes.iter().map(|n| n.onset).min().unwrap_or(0);
            // Limit the shared resize delta by the shortest selected note. Notes
            // already shorter than this grid may grow, but cannot shrink further.
            let shortest = notes.iter().map(|n| n.duration).min().unwrap_or(minimum);
            let max_shrink = (shortest - minimum).max(0);
            delta = match kind {
                NoteDrag::Move => delta.max(-min_onset - reference.blick_offset),
                NoteDrag::Left => {
                    delta.clamp((-min_onset - reference.blick_offset).min(0), max_shrink)
                }
                NoteDrag::Right => delta.max(-max_shrink),
            };
            for n in &mut app.editor.group_mut().unwrap().notes {
                if let Some(old) = notes.iter().find(|old| old.id == n.id) {
                    match kind {
                        NoteDrag::Move => {
                            n.onset = old.onset + delta;
                            n.pitch = old.pitch + pitch;
                        }
                        NoteDrag::Left => {
                            n.onset = old.onset + delta;
                            n.duration = old.duration - delta;
                        }
                        NoteDrag::Right => n.duration = old.duration + delta,
                    }
                }
            }
        }
        Gesture::Create { origin, id, onset } => {
            let beat = beat_at(rect, &app.view.piano, p.x);
            let end = ticks(if snapping {
                app.view.snap_beat(beat)
            } else {
                beat
            })
            .clamp(reference.blick_absolute_begin, reference.visible_end())
                - reference.blick_offset;
            if let Some(n) = app
                .editor
                .group_mut()
                .unwrap()
                .notes
                .iter_mut()
                .find(|n| n.id == *id)
            {
                n.onset = (*onset).min(end);
                n.duration = (end - onset).abs().max(minimum);
                if (p.x - origin.x).abs() < 2.0 {
                    n.onset = *onset;
                }
            }
        }
        Gesture::Select { origin, initial } => {
            let r = Rect::from_two_pos(*origin, p);
            let mut selected = initial.clone();
            for n in app.editor.notes() {
                if crate::ui::group_geometry::visible_note_rect(
                    n,
                    &reference,
                    rect,
                    &app.view.piano,
                    app.view.top_pitch,
                    app.view.row_height,
                )
                .is_some_and(|note| note.intersects(r))
                {
                    selected.insert(n.id);
                }
            }
            app.editor.selected = selected;
        }
        Gesture::Parameter(_) | Gesture::Pitch(_) | Gesture::Anchor(_) | Gesture::Pan { .. } => {}
    }
    app.gesture = Some(gesture);
}

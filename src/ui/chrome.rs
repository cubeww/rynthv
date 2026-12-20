pub(crate) mod edit;
use super::state::Column;
use crate::{
    app::{App, FileAction, MidiImportMode},
    model::*,
};
use eframe::egui::*;

fn item(ui: &mut Ui, text: &str, shortcut: &str, enabled: bool) -> bool {
    // 手机上不显示键盘快捷键（没有物理键盘，只会白占宽度）。
    let shortcut = if cfg!(target_os = "android") { "" } else { shortcut };
    let response = ui.add_enabled(
        enabled,
        Button::new(RichText::new(text).size(13.0))
            .shortcut_text(shortcut)
            .min_size(vec2(if shortcut.is_empty() { 140.0 } else { 190.0 }, 24.0)),
    );
    if response.clicked() {
        ui.close();
        true
    } else {
        false
    }
}
pub fn menus(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    MenuBar::new().ui(ui, |ui| {
        ui.spacing_mut().button_padding = vec2(11.0, 4.0);
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.menu_button("文件", |ui| {
            if item(ui, "新建工程", "Ctrl+N", true) {
                app.request_file(FileAction::New, &ctx);
            }
            if item(ui, "打开工程…", "Ctrl+O", true) {
                app.request_file(FileAction::Open, &ctx);
            }
            ui.separator();
            if item(ui, "保存", "Ctrl+S", true) {
                app.save_project(false);
            }
            if item(ui, "另存为…", "Ctrl+Shift+S", true) {
                app.save_project(true);
            }
            ui.separator();
            if item(ui, "导入 MIDI…", "Ctrl+Shift+I", true) {
                app.request_file(FileAction::ImportMidi, &ctx);
            }
            if item(ui, "作为音轨导入 MIDI…", "", true) {
                app.begin_midi_import(MidiImportMode::Tracks, &ctx);
            }
            if item(ui, "导入伴奏音频…", "", true) {
                app.import_audio(None, &ctx);
            }
            if item(ui, "作为音轨导入…", "", true) {
                app.browser = Some(super::file_browser::FileBrowser::import_tracks());
            }
            ui.separator();
            ui.menu_button("导出为其他格式…", |ui| {
                use crate::formats::Kind;
                for kind in [Kind::Svp, Kind::Ust, Kind::Ustx, Kind::Vsqx, Kind::Midi] {
                    let label = match kind {
                        Kind::Svp => "Synthesizer V 工程（.svp）".to_string(),
                        other => format!("{}（.{}）", other.label(), other.extension()),
                    };
                    if item(ui, &label, "", true) {
                        if kind == Kind::Svp {
                            app.save_project(true);
                        } else {
                            app.export_as(kind);
                        }
                    }
                }
            });
            if item(ui, "导出音频（WAV）…", "", true) {
                app.commit_lyric();
                app.export_dialog = Some(super::export_dialog::ExportDialog::open(app));
            }
        });
        ui.menu_button("编辑", |ui| {
            if item(
                ui,
                &format!("撤销 {}", app.editor.undo_label()),
                "Ctrl+Z",
                app.editor.can_undo(),
            ) {
                app.editor.undo();
            }
            if item(ui, "重做", "Ctrl+Y", app.editor.can_redo()) {
                app.editor.redo();
            }
            ui.separator();
            if item(ui, "全选", "Ctrl+A", true) {
                edit::select_all(app);
            }
            if item(ui, "取消选择", "Esc", true) {
                edit::clear(app);
            }
            let selected = edit::selected(app);
            if item(ui, "删除所选内容", "Delete", selected) {
                edit::delete(app);
            }
            ui.separator();
            if item(ui, "复制", "Ctrl+C", selected) {
                edit::copy(app, &ctx);
            }
            if item(ui, "剪切", "Ctrl+X", selected) {
                edit::cut(app, &ctx);
            }
            if item(ui, "粘贴", "Ctrl+V", edit::can_paste(app)) {
                edit::paste(app, &ctx);
            }
        });
        ui.menu_button("查看", |ui| {
            ui.checkbox(&mut app.show_time_tracks, "显示曲速和拍号轨");
            if ui
                .checkbox(&mut app.view.arrangement_collapsed, "折叠编排")
                .clicked()
            {
                ui.close();
            }
            ui.checkbox(&mut app.view.arrangement_first, "编排位于上方");
            ui.separator();
            if super::workspace::compact_ctx(ui.ctx()) {
                // 竖屏一次只显示一列，勾选没意义：改成单选，点哪个就切到哪个面板。
                let current = super::workspace::active_column(ui.ctx());
                for column in std::iter::once(Column::Editor).chain(Column::PANELS) {
                    if ui
                        .radio(column == current, column.label())
                        .clicked()
                    {
                        super::workspace::set_active_column(ui.ctx(), column);
                        ui.close();
                    }
                }
            } else {
                for column in Column::PANELS {
                    let mut active = app.view.columns.contains(&column);
                    if ui.checkbox(&mut active, column.label()).clicked() {
                        app.view.toggle(column);
                    }
                }
            }
            ui.separator();
            if item(ui, "设置", "", true) {
                app.settings = true;
            }
        });
        ui.menu_button("修改", |ui| {
            let selected = !super::lanes::parameter_active(app)
                && !super::phonemes::phoneme_active(app)
                && app.piano_tool != super::piano::Tool::PitchAnchor
                && !app.editor.selected.is_empty();
            if item(ui, "编辑歌词…", "", true) {
                super::lyric_studio::open(app);
            }
            // 没选中音符时也能进：面板里可以切成「整轨」批量改。
            if item(ui, "批量编辑歌词…", "Ctrl+L", true) {
                super::fill_lyrics::open(app);
            }
            if item(ui, "静音音符", "Ctrl+M", selected) {
                app.editor.mute_selected();
            }
            let notes_selected = edit::notes_selected(app);
            if item(ui, "重置音素", "", notes_selected) {
                app.commit_lyric();
                let changed = app.editor.reset_phonemes();
                app.status = format!("已重置 {changed} 个音符的音素");
            }
            if item(ui, "重置时值与音素", "", notes_selected) {
                app.commit_lyric();
                let changed = app.editor.reset_timing_and_phonemes();
                app.status = format!("已重置 {changed} 个音符的时值与音素");
            }
            if item(ui, "重置走音音符", "", notes_selected) {
                app.commit_lyric();
                let changed = app.editor.reset_detuned_notes();
                app.status = format!("已清除 {changed} 个音符的走音");
            }
            let linked = app
                .editor
                .reference
                .is_some_and(|r| app.editor.is_group_linked(r));
            if item(ui, "解除组链接", "", linked)
                && let Some(reference) = app.editor.reference
            {
                app.commit_lyric();
                if app.editor.unlink_group(reference) {
                    app.status = "已解除组链接：该引用现在拥有独立的音符组".into();
                }
            }
            ui.separator();
            if item(ui, "升高八度", "Ctrl+↑", edit::can_transpose(app)) {
                edit::transpose(app, true);
            }
            if item(ui, "降低八度", "Ctrl+↓", edit::can_transpose(app)) {
                edit::transpose(app, false);
            }
            if item(ui, "升高半音", "", edit::can_transpose(app)) {
                app.editor.transpose(1);
            }
            if item(ui, "降低半音", "", edit::can_transpose(app)) {
                app.editor.transpose(-1);
            }
            ui.separator();
            ui.menu_button("对齐网格", |ui| {
                for (index, (label, step)) in crate::editor::GRID_STEPS.iter().enumerate() {
                    if item(ui, label, "", true) {
                        app.commit_lyric();
                        app.editor.finish();
                        let changed = app
                            .editor
                            .snap_notes_to_grid(crate::editor::grid_step_blicks(*step), false);
                        app.status = if changed > 0 {
                            format!("已对齐网格：{changed} 个音符（{label}）")
                        } else {
                            "没有可对齐的所选音符".into()
                        };
                    }
                    let _ = index;
                }
            });
            if item(ui, "智能量化…", "", selected) {
                app.commit_lyric();
                app.editor.finish();
                app.quantize_dialog = Some(super::quantize::QuantizeDialog::open(
                    super::quantize::QuantizeMode::Smart,
                ));
            }
            if item(ui, "清除短静音…", "", selected) {
                app.commit_lyric();
                app.editor.finish();
                app.quantize_dialog = Some(super::quantize::QuantizeDialog::open(
                    super::quantize::QuantizeMode::Silences,
                ));
            }
        });
        ui.menu_button("自动处理", |ui| {
            let can_ornament = !app.editor.is_editing()
                && !app.editor.selected.is_empty()
                && app
                    .editor
                    .active_ref()
                    .is_some_and(|reference| {
                        app.editor.notes().iter().any(|n| {
                            app.editor.selected.contains(&n.id)
                                && reference.note_range(n).is_some()
                                && !n.muted()
                        })
                    });
            if item(ui, "装饰所选音符…", "", can_ornament) {
                app.commit_lyric();
                app.editor.finish();
                app.ornament_dialog = Some(super::ornament::OrnamentDialog::open());
            }
            ui.add_enabled_ui(
                !super::lanes::parameter_active(app) && !super::phonemes::phoneme_active(app),
                |ui| {
                    super::retakes::commands(app, ui);
                },
            );
            let audio_track = app.target_audio_track();
            let can_extract = audio_track.is_some() && !app.editor.is_editing();
            if item(ui, "从音频提取音符", "", can_extract) && audio_track.is_some() {
                app.open_audio_notes_dialog(&ctx);
            }
            if item(
                ui,
                "检测曲速",
                "",
                audio_track.is_some() && !app.editor.is_editing(),
            ) && let Some(track_id) = audio_track
            {
                app.detect_track_tempo(track_id, &ctx);
            }
        });
        ui.menu_button("项目", |ui| {
            if item(ui, "创建音轨", "", true) {
                app.editor.add_track();
            }
            if item(
                ui,
                "在走带处插入新组",
                "",
                !app.editor.current_track().is_instrumental(),
            ) {
                app.editor.add_group();
            }
            if item(ui, "创建伴奏轨", "", true) {
                let id = app.editor.add_instrumental_track();
                app.import_audio(Some(id), &ctx);
            }
            let at = app.editor.transport.position;
            let vocal = !app.editor.current_track().is_instrumental();
            if item(ui, "在播放头切分音轨", "", vocal && at > 0) {
                let id = app.editor.track;
                app.commit_lyric();
                app.status = match app.editor.split_track(id, at) {
                    Ok(message) | Err(message) => message,
                };
            }
            let index = app
                .editor
                .project
                .tracks
                .iter()
                .position(|track| track.id == app.editor.track)
                .unwrap_or(0);
            if item(ui, "当前音轨上移", "", index > 0) {
                app.editor.reorder_track(app.editor.track, -1);
            }
            if item(
                ui,
                "当前音轨下移",
                "",
                index + 1 < app.editor.project.tracks.len(),
            ) {
                app.editor.reorder_track(app.editor.track, 1);
            }
            ui.menu_button("设置歌声", |ui| {
                if item(ui, "选择歌声…", "", true) {
                    super::workspace::set_active_column(&ctx, Column::Voice);
                }
                if item(ui, "管理歌声…", "", true) {
                    app.voice_manager = true;
                }
                if item(ui, "取消当前音轨歌声", "", app.has_voice()) {
                    app.unload_voice();
                }
            });
        });
        ui.menu_button("走带控制", |ui| {
            if item(ui, "播放 / 暂停", "Space", true) {
                app.editor.transport.toggle();
            }
            if item(ui, "停止", "Ctrl+Space", true) {
                app.editor.transport.stop();
            }
            ui.checkbox(&mut app.editor.transport.looping, "循环播放");
            if item(ui, "跳到开头", "", true) {
                app.editor.transport.position = 0;
            }
            if item(ui, "跳到结尾", "Ctrl+End", true) {
                app.editor.transport.position = app.editor.project.end();
            }
        });
        ui.menu_button("脚本", |ui| {
            item(ui, "重新扫描", "", false);
            item(ui, "打开脚本文件夹", "", false);
        });
        ui.menu_button("其他", |ui| {
            if item(ui, "使用向导", "", true) {
                crate::ui::guide::open(app);
            }
            if item(ui, "关于 Rynthv Tracy", "", true) {
                app.about = true;
            }
        });
    });
}
pub fn shortcuts(app: &mut App, ctx: &Context) {
    if super::phonemes::phoneme_dragging(app) {
        if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            super::phonemes::phoneme_cancel(app, ctx);
        }
        return;
    }
    if app.editor.has_performance_edit() || app.editor.has_voice_edit() {
        return;
    }
    if app.audio_drag.is_some() {
        return;
    }
    if app.view_pan.is_active() {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            app.view_pan.cancel(ctx);
        }
        return;
    }
    if !ctx.text_edit_focused()
        && app.lyric.is_none()
        && app.gesture.is_none()
        && app.group_gesture.is_none()
        && edit::clipboard_events(app, ctx)
    {
        return;
    }
    if ctx.egui_wants_keyboard_input() || app.lyric.is_some() {
        return;
    }
    let command = |key, modifiers| ctx.input_mut(|i| i.consume_key(modifiers, key));
    let ctrl = Modifiers::CTRL;
    let shift = Modifiers::CTRL | Modifiers::SHIFT;
    if matches!(app.gesture, Some(super::piano::Gesture::Anchor(_)))
        && super::piano::anchor_keyboard(app, ctx)
    {
        return;
    }
    if app.gesture.is_some() || app.group_gesture.is_some() {
        if command(Key::Escape, Modifiers::NONE) {
            if matches!(app.gesture, Some(super::piano::Gesture::Parameter(_))) {
                super::lanes::parameter_cancel(app, ctx);
                return;
            }
            app.editor.cancel();
            app.gesture = None;
            app.group_gesture = None;
        }
        return;
    }
    if command(Key::S, shift) {
        app.save_project(true);
    } else if command(Key::S, ctrl) {
        app.save_project(false);
    }
    if command(Key::I, shift) {
        app.request_file(FileAction::ImportMidi, ctx);
        return;
    }
    if command(Key::N, ctrl) {
        app.request_file(FileAction::New, ctx);
    }
    if command(Key::O, ctrl) {
        app.request_file(FileAction::Open, ctx);
    }
    if command(Key::Z, shift) || command(Key::Y, ctrl) {
        app.editor.redo();
    } else if command(Key::Z, ctrl) {
        app.editor.undo();
    }
    if super::lanes::parameter_keyboard(app, ctx) {
        return;
    }
    if !super::lanes::parameter_active(app)
        && !super::phonemes::phoneme_active(app)
        && super::piano::anchor_keyboard(app, ctx)
    {
        return;
    }
    if !super::lanes::parameter_active(app)
        && !super::phonemes::phoneme_active(app)
        && command(Key::T, Modifiers::ALT | Modifiers::SHIFT)
    {
        super::retakes::prune(app);
        return;
    } else if !super::lanes::parameter_active(app)
        && !super::phonemes::phoneme_active(app)
        && command(Key::T, Modifiers::ALT)
    {
        super::retakes::create(app, RetakeComponent::All);
        return;
    }
    if command(Key::A, ctrl) {
        edit::select_all(app);
    }
    if command(Key::D, ctrl) {
        edit::duplicate(app);
    }
    if !super::lanes::parameter_active(app)
        && !super::phonemes::phoneme_active(app)
        && app.piano_tool != super::piano::Tool::PitchAnchor
        && command(Key::L, ctrl)
    {
        super::fill_lyrics::open(app);
        return;
    }
    if !super::lanes::parameter_active(app)
        && !super::phonemes::phoneme_active(app)
        && app.piano_tool != super::piano::Tool::PitchAnchor
        && command(Key::M, ctrl)
    {
        app.editor.mute_selected();
    }
    if command(Key::B, ctrl) {
        app.view.toggle(Column::Note);
    }
    if command(Key::ArrowUp, ctrl) {
        edit::transpose(app, true);
    }
    if command(Key::ArrowDown, ctrl) {
        edit::transpose(app, false);
    }
    if command(Key::Delete, Modifiers::NONE) {
        edit::delete(app);
    }
    if command(Key::Escape, Modifiers::NONE) {
        edit::clear(app);
    }
    if command(Key::Num1, Modifiers::ALT) {
        app.piano_tool = super::piano::Tool::NoteSelect;
        app.status.clear();
    }
    if command(Key::Num2, Modifiers::ALT) {
        app.piano_tool = super::piano::Tool::NoteDraw;
        app.status.clear();
    }
    if command(Key::Num3, Modifiers::ALT) {
        app.commit_lyric();
        app.editor.selected.clear();
        app.piano_tool = super::piano::Tool::PitchAnchor;
        app.show_pitch = true;
        app.status.clear();
    }
    if command(Key::Num5, Modifiers::ALT) {
        app.commit_lyric();
        app.piano_tool = super::piano::Tool::Pan;
        app.status.clear();
    }
    if command(Key::Num4, Modifiers::ALT) {
        app.commit_lyric();
        app.piano_tool = super::piano::Tool::PitchDraw;
        app.show_pitch = true;
        app.status.clear();
    }
    if command(Key::Space, ctrl) {
        app.editor.transport.stop();
    } else if command(Key::Space, Modifiers::NONE) {
        app.editor.transport.toggle();
    }
    if command(Key::End, ctrl) {
        app.editor.transport.position = app.editor.project.end();
    }
    for (key, direction) in [(Key::ArrowLeft, -1), (Key::ArrowRight, 1)] {
        if command(key, Modifiers::NONE) {
            app.editor.transport.position =
                (app.editor.transport.position + direction * ticks(app.view.step())).max(0);
        }
    }
}

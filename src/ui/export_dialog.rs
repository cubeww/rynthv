//! 导出音频（WAV）对话框。

use crate::{app::App, synthesis::runtime::ExportRequest, ui::theme::*};
use eframe::egui::*;

pub struct ExportDialog {
    directory: String,
    filename: String,
    sample_rate: u64,
    bit_depth: u64,
    channels: u64,
    mixdown: bool,
    tracks: Vec<(u64, String, bool)>,
    message: Option<String>,
}

impl ExportDialog {
    pub fn open(app: &App) -> Self {
        let config = &app.editor.project.render_config;
        let text = |key: &str, fallback: &str| {
            config
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(|s| s.to_owned())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| fallback.to_owned())
        };
        let number = |key: &str, fallback: u64| {
            config
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(fallback)
        };
        let mut directory = text("destination", "");
        if directory.trim().is_empty() {
            directory = crate::platform::default_export_directory()
                .display()
                .to_string();
        }
        let project_name = app
            .path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "export".to_owned());
        let filename = text("filename", &project_name);
        let mut mixdown = config
            .get("exportMixDown")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true);
        let tracks: Vec<_> = app
            .editor
            .project
            .tracks
            .iter()
            .map(|t| {
                (
                    t.id,
                    t.name.clone(),
                    t.extra
                        .get("renderEnabled")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                )
            })
            .collect();
        if tracks.is_empty() {
            mixdown = true;
        }
        Self {
            directory,
            filename,
            sample_rate: number("sampleRate", 44100).max(1),
            bit_depth: number("bitDepth", 16).max(1),
            channels: number("numChannels", 2).max(1),
            mixdown,
            tracks,
            message: None,
        }
    }

    fn apply(&self, app: &mut App) {
        let mut config = app.editor.project.render_config.clone();
        config.insert("destination".into(), self.directory.trim().into());
        config.insert("filename".into(), self.filename.trim().into());
        config.insert("sampleRate".into(), self.sample_rate.into());
        config.insert("bitDepth".into(), self.bit_depth.into());
        config.insert("numChannels".into(), self.channels.into());
        config.insert("exportMixDown".into(), self.mixdown.into());
        config.insert("aspirationFormat".into(), "noAspiration".into());
        let tracks = self.tracks.clone();
        let changed = config != app.editor.project.render_config
            || tracks.iter().any(|(id, _, enabled)| {
                app.editor
                    .project
                    .tracks
                    .iter()
                    .find(|t| t.id == *id)
                    .and_then(|t| t.extra.get("renderEnabled"))
                    .and_then(serde_json::Value::as_bool)
                    != Some(*enabled)
            });
        if !changed {
            return;
        }
        app.editor.begin("导出设置");
        app.editor.project.render_config = config;
        for (id, _, enabled) in tracks {
            if let Some(track) = app.editor.project.tracks.iter_mut().find(|t| t.id == id) {
                track.extra.insert("renderEnabled".into(), enabled.into());
            }
        }
        app.editor.finish();
    }

    fn submit(&mut self, app: &mut App) {
        self.apply(app);
        if app.editor.is_editing() {
            self.message = Some("请先结束当前编辑再导出".into());
            return;
        }
        if !app.synthesis.export_ready(app.editor.revision) {
            self.message = Some("请等待伴奏加载和当前歌声合成完成后再导出".into());
            return;
        }
        let request = match ExportRequest::from_project(&app.editor.project) {
            Ok(request) => request,
            Err(message) => {
                self.message = Some(message);
                return;
            }
        };
        let existing: Vec<_> = request
            .outputs
            .iter()
            .filter(|(path, _)| path.exists())
            .map(|(path, _)| path.display().to_string())
            .collect();
        if !existing.is_empty()
            && crate::platform::dialog::MessageDialog::new()
                .set_title("覆盖音频文件")
                .set_description(format!(
                    "以下文件已存在，是否覆盖？\n{}",
                    existing.join("\n")
                ))
                .set_buttons(crate::platform::dialog::MessageButtons::YesNo)
                .show()
                != crate::platform::dialog::MessageDialogResult::Yes
        {
            return;
        }
        app.synthesis.export_project(request, app.editor.revision);
        self.message = Some("已开始导出，完成后会在下方显示结果".into());
    }
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut dialog) = app.export_dialog.take() else {
        return;
    };
    let mut close = false;
    let mut submit = false;
    let modal = Modal::new(Id::new("export-wav"))
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(55, 55, 57))
                .stroke(Stroke::new(1.0, Color32::from_rgb(73, 72, 76)))
                .corner_radius(4)
                .inner_margin(18),
        )
        .backdrop_color(Color32::from_black_alpha(30))
        .show(ctx, |ui| {
            ui.set_width(360.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(RichText::new("导出音频（WAV）").size(16.0).strong().color(TEXT));
            ui.label(
                RichText::new("在合成完成后导出为 WAV 文件；可导出混音或各音轨单独文件。")
                    .size(11.5)
                    .color(MUTED),
            );
            ui.label(RichText::new("目标文件夹").color(MUTED));
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 40.0).max(60.0);
                ui.add_sized(
                    vec2(width, 28.0),
                    TextEdit::singleline(&mut dialog.directory).desired_width(width),
                );
                if ui.button("选择…").clicked() {
                    let mut picker = crate::platform::dialog::FileDialog::new()
                        .set_title("选择导出文件夹");
                    if !dialog.directory.trim().is_empty() {
                        picker = picker.set_directory(&dialog.directory);
                    }
                    if let Some(path) = picker.pick_folder() {
                        dialog.directory = path.display().to_string();
                    }
                }
            });
            ui.label(RichText::new("文件名称").color(MUTED));
            ui.add(
                TextEdit::singleline(&mut dialog.filename).desired_width(f32::INFINITY),
            );
            ui.label(RichText::new("格式：WAV（PCM）").color(MUTED));
            ui.horizontal(|ui| {
                ui.label(RichText::new("采样率").color(MUTED));
                ComboBox::from_id_salt("export-sample-rate")
                    .selected_text(format!("{} Hz", dialog.sample_rate))
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for value in [44100, 48000, 96000] {
                            ui.selectable_value(
                                &mut dialog.sample_rate,
                                value,
                                format!("{value} Hz"),
                            );
                        }
                    });
                ui.label(RichText::new("声道").color(MUTED));
                ComboBox::from_id_salt("export-channels")
                    .selected_text(if dialog.channels == 1 { "单声道" } else { "立体声" })
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut dialog.channels, 1, "单声道");
                        ui.selectable_value(&mut dialog.channels, 2, "立体声");
                    });
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("位深度").color(MUTED));
                ComboBox::from_id_salt("export-bit-depth")
                    .selected_text(match dialog.bit_depth {
                        16 => "16 位",
                        24 => "24 位",
                        _ => "32 位浮点",
                    })
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut dialog.bit_depth, 16, "16 位");
                        ui.selectable_value(&mut dialog.bit_depth, 24, "24 位");
                        ui.selectable_value(&mut dialog.bit_depth, 32, "32 位浮点");
                    });
            });
            ui.separator();
            ui.label(RichText::new("导出内容").color(MUTED));
            ui.checkbox(&mut dialog.mixdown, "混音导出");
            for (_, name, enabled) in &mut dialog.tracks {
                ui.checkbox(enabled, format!("音轨：{name}"));
            }
            ui.separator();
            if app.synthesis.is_exporting() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("正在导出…");
                });
            } else if let Some(result) = &app.synthesis.export_result {
                match result {
                    Ok(paths) => {
                        ui.label(format!("已导出 {} 个文件", paths.len()))
                            .on_hover_text(
                                paths
                                    .iter()
                                    .map(|p| p.display().to_string())
                                    .collect::<Vec<_>>()
                                    .join("\n"),
                            );
                    }
                    Err(message) => {
                        ui.label(RichText::new(message).color(Color32::from_rgb(235, 120, 110)));
                    }
                }
            }
            if let Some(message) = &dialog.message {
                ui.label(RichText::new(message).size(11.5).color(MUTED));
            }
            ui.horizontal(|ui| {
                let ready = !app.synthesis.is_exporting();
                if ui.add_enabled(ready, Button::new("导出 WAV")).clicked() {
                    submit = true;
                }
                if ui.button("关闭").clicked() {
                    close = true;
                }
            });
        });
    if modal.should_close() || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        close = true;
    }
    if submit {
        dialog.submit(app);
    }
    if !close {
        app.export_dialog = Some(dialog);
    }
}
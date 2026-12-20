//! 「自动处理 → 从音频提取音符」对话框：用 GAME ONNX 模型从当前音频轨提取音符。

use crate::{
    app::App,
    game,
    ui::{file_browser::Folder, theme::*},
};
use eframe::egui::*;
use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

/// 后台提取线程发给界面的消息。
pub enum WorkerMessage {
    Progress(String),
    Done(Result<Vec<game::ExtractedNote>, String>),
}

pub enum NotesStatus {
    Idle,
    Working,
    Ready(Vec<game::ExtractedNote>),
    Failed(String),
}

pub struct AudioNotesDialog {
    /// 音频文件路径（也是运行库缓存音频的键）。
    pub source_path: PathBuf,
    /// 音频所在的音轨名。
    pub track_name: String,
    /// 音频片段在工程时间线上的起点（秒）；写入音符时加上它。
    pub clip_onset_seconds: f64,
    /// 已解析到的 GAME 模型目录。
    pub model_dir: Option<PathBuf>,
    /// 模型无法使用的具体原因（如配置缺失）。
    pub model_error: Option<String>,
    /// 模型支持的语种（来自 config.json）。
    pub languages: Vec<(String, i64)>,
    pub language: i64,
    pub seg_threshold: f32,
    pub est_threshold: f32,
    pub status: NotesStatus,
    pub progress: String,
    pub started: Option<Instant>,
    pub elapsed: Option<Duration>,
    pub receiver: Option<mpsc::Receiver<WorkerMessage>>,
}

impl AudioNotesDialog {
    pub fn open(source_path: PathBuf, track_name: String, clip_onset_seconds: f64) -> Self {
        let mut dialog = Self {
            source_path,
            track_name,
            clip_onset_seconds,
            model_dir: None,
            model_error: None,
            languages: Vec::new(),
            language: 0,
            seg_threshold: 0.2,
            est_threshold: 0.2,
            status: NotesStatus::Idle,
            progress: String::new(),
            started: None,
            elapsed: None,
            receiver: None,
        };
        dialog.refresh_model();
        dialog
    }

    /// 重新搜索 GAME 模型目录，并读出语种表。
    pub fn refresh_model(&mut self) {
        self.model_dir = None;
        self.model_error = None;
        let Some(dir) = game::locate_model_directory() else {
            self.languages.clear();
            self.language = 0;
            return;
        };
        match game::load_model(&dir) {
            Ok(model) => {
                self.languages = model.config.languages.clone();
                if self.language != 0 && !self.languages.iter().any(|(_, id)| *id == self.language)
                {
                    self.language = 0;
                }
                self.model_dir = Some(dir);
            }
            Err(error) => {
                self.model_error = Some(error);
            }
        }
    }

    pub fn is_working(&self) -> bool {
        matches!(self.status, NotesStatus::Working)
    }
}

fn language_label(code: &str) -> String {
    match code {
        "zh" => "中文".into(),
        "en" => "英文".into(),
        "ja" => "日文".into(),
        "yue" => "粤语".into(),
        other => other.to_owned(),
    }
}

fn note_name(pitch: f32) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let rounded = pitch.round() as i32;
    let octave = rounded.div_euclid(12) - 1;
    format!("{}{}", NAMES[rounded.rem_euclid(12) as usize], octave)
}

fn short_path(path: &std::path::Path) -> String {
    let text = path.display().to_string();
    if text.chars().count() <= 40 {
        return text;
    }
    let tail: String = text.chars().rev().take(37).collect::<Vec<_>>().into_iter().rev().collect();
    format!("…{tail}")
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut dialog) = app.audio_notes_dialog.take() else {
        return;
    };
    // 先收取后台线程的消息。
    if let Some(receiver) = &dialog.receiver {
        loop {
            match receiver.try_recv() {
                Ok(WorkerMessage::Progress(text)) => dialog.progress = text,
                Ok(WorkerMessage::Done(result)) => {
                    dialog.receiver = None;
                    dialog.elapsed = dialog.started.map(|start| start.elapsed());
                    dialog.status = match result {
                        Ok(notes) => NotesStatus::Ready(notes),
                        Err(error) => NotesStatus::Failed(error),
                    };
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if dialog.is_working() {
                        dialog.status = NotesStatus::Failed("提取线程意外停止".into());
                    }
                    dialog.receiver = None;
                    break;
                }
            }
        }
    }
    if dialog.is_working() {
        ctx.request_repaint_after(Duration::from_millis(120));
    }

    let mut close = false;
    let mut pick_folder = false;
    let mut refresh = false;
    let mut start = false;
    let mut apply = false;
    let mut apply_notes: Vec<game::ExtractedNote> = Vec::new();
    let working = dialog.is_working();
    let width = (ctx.content_rect().width() - 72.0).clamp(280.0, 420.0);
    let modal = Modal::new(Id::new("audio-notes"))
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(55, 55, 57))
                .stroke(Stroke::new(1.0, Color32::from_rgb(73, 72, 76)))
                .corner_radius(4)
                .inner_margin(20),
        )
        .backdrop_color(Color32::from_black_alpha(30))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 9.0;
            ui.label(RichText::new("从音频提取音符").size(16.0).strong().color(TEXT));
            let source = dialog
                .source_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| dialog.source_path.display().to_string());
            ui.label(
                RichText::new(format!("音频：{}（音轨「{}」）", source, dialog.track_name))
                    .size(11.0)
                    .color(MUTED),
            )
            .on_hover_text(dialog.source_path.display().to_string());
            ui.label(
                RichText::new("使用 openvpi/GAME 模型识别音高、起止与发声，写入一条新的歌声轨。")
                    .size(11.0)
                    .color(MUTED),
            );

            // ---- 模型目录 ----
            ui.separator();
            if let Some(dir) = &dialog.model_dir {
                ui.label(
                    RichText::new(format!("GAME 模型：{}", short_path(dir)))
                        .size(11.5)
                        .color(GREEN),
                )
                .on_hover_text(dir.display().to_string());
            } else {
                ui.label(
                    RichText::new("还没有找到 GAME 模型")
                        .size(11.5)
                        .color(Color32::from_rgb(232, 147, 127)),
                );
                ui.label(
                    RichText::new(
                        "把 GAME-1.0.3-small-onnx.zip 解压到手机的 Download 或 /sdcard/RynthV/GAME 等目录，\
                         再点下面的「选择模型目录…」指定解压出来的 GAME-1.0.3-small-onnx 文件夹。",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
                if let Some(error) = &dialog.model_error {
                    ui.label(
                        RichText::new(error.as_str())
                            .size(11.0)
                            .color(Color32::from_rgb(232, 147, 127)),
                    );
                }
            }
            ui.horizontal(|ui| {
                if ui.button("选择模型目录…").clicked() {
                    pick_folder = true;
                }
                if ui.button("重新检测").clicked() {
                    refresh = true;
                }
            });

            // ---- 语种与阈值 ----
            ui.horizontal(|ui| {
                ui.label(RichText::new("语种").color(MUTED));
                let selected = if dialog.language == 0 {
                    "通用（自动）".to_owned()
                } else {
                    dialog
                        .languages
                        .iter()
                        .find(|(_, id)| *id == dialog.language)
                        .map(|(code, _)| language_label(code))
                        .unwrap_or_else(|| "通用（自动）".into())
                };
                ui.add_enabled_ui(!working, |ui| {
                    ComboBox::from_id_salt("audio-notes-language")
                        .selected_text(selected)
                        .width(130.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut dialog.language, 0, "通用（自动）");
                            for (code, id) in &dialog.languages {
                                ui.selectable_value(&mut dialog.language, *id, language_label(code));
                            }
                        });
                });
            });
            CollapsingHeader::new(RichText::new("高级参数").size(11.0).color(MUTED))
                .id_salt("audio-notes-advanced")
                .show(ui, |ui| {
                    ui.add_enabled_ui(!working, |ui| {
                        ui.add(
                            Slider::new(&mut dialog.seg_threshold, 0.05..=0.9)
                                .step_by(0.01)
                                .text("切分阈值（默认 0.2）"),
                        );
                        ui.add(
                            Slider::new(&mut dialog.est_threshold, 0.05..=0.9)
                                .step_by(0.01)
                                .text("发声阈值（默认 0.2）"),
                        );
                    });
                });

            // ---- 状态与结果 ----
            ui.separator();
            match &dialog.status {
                NotesStatus::Idle => {}
                NotesStatus::Working => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("正在提取音符…");
                    });
                    if !dialog.progress.is_empty() {
                        ui.label(RichText::new(dialog.progress.as_str()).size(11.0).color(MUTED));
                    }
                    if let Some(started) = dialog.started {
                        ui.label(
                            RichText::new(format!("已用时 {:.0} 秒", started.elapsed().as_secs_f32()))
                                .size(11.0)
                                .color(MUTED),
                        );
                    }
                }
                NotesStatus::Failed(error) => {
                    ui.label(
                        RichText::new(format!("提取失败：{error}"))
                            .size(11.5)
                            .color(Color32::from_rgb(232, 147, 127)),
                    );
                }
                NotesStatus::Ready(notes) => {
                    if notes.is_empty() {
                        ui.label("没有提取到音符：音频里可能没有可识别的歌声或旋律。");
                    } else {
                        let elapsed = dialog
                            .elapsed
                            .map(|d| format!("，耗时 {:.1} 秒", d.as_secs_f32()))
                            .unwrap_or_default();
                        ui.label(
                            RichText::new(format!("提取完成：{} 个音符{elapsed}", notes.len()))
                                .size(11.5)
                                .color(GREEN),
                        );
                        let low = notes
                            .iter()
                            .map(|note| note.pitch)
                            .fold(f32::INFINITY, f32::min);
                        let high = notes
                            .iter()
                            .map(|note| note.pitch)
                            .fold(f32::NEG_INFINITY, f32::max);
                        ui.label(
                            RichText::new(format!(
                                "音域 {} – {}（{}–{}）",
                                note_name(low),
                                note_name(high),
                                low.round() as i32,
                                high.round() as i32
                            ))
                            .size(11.0)
                            .color(MUTED),
                        );
                    }
                }
            }

            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !working && dialog.model_dir.is_some(),
                        Button::new("开始提取"),
                    )
                    .clicked()
                {
                    start = true;
                }
                if let NotesStatus::Ready(notes) = &dialog.status
                    && !notes.is_empty()
                {
                    if ui.button("写入新音轨").clicked() {
                        apply = true;
                        apply_notes = notes.clone();
                    }
                }
                if ui.button(if working { "后台运行并关闭" } else { "关闭" }).clicked() {
                    close = true;
                }
            });
        });
    if modal.should_close() || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        close = true;
    }
    if refresh {
        dialog.refresh_model();
    }
    if pick_folder {
        app.browser = Some(crate::ui::file_browser::FileBrowser::folder(Folder::GameModel));
    }
    if start {
        app.begin_audio_notes_extraction(&mut dialog, ctx);
    }
    if apply {
        app.apply_extracted_audio_notes(&apply_notes, dialog.clip_onset_seconds);
        if dialog.is_working() {
            // 理论上不会同时出现（应用后关闭对话框）。
        }
        return;
    }
    if !close {
        app.audio_notes_dialog = Some(dialog);
    }
}
//! 伴奏曲速检测对话框。

use crate::{app::App, audio_analysis::TempoAnalysis, ui::theme::*};
use eframe::egui::*;
use std::{path::PathBuf, sync::mpsc};

pub enum TempoStatus {
    Working,
    Ready(TempoAnalysis),
    Failed(String),
}

pub struct TempoDialog {
    pub path: PathBuf,
    pub status: TempoStatus,
    /// 当前选中的候选 BPM 序号（0 为首选）。
    pub choice: usize,
    pub receiver: Option<mpsc::Receiver<Result<TempoAnalysis, String>>>,
}

impl TempoDialog {
    pub fn working(path: PathBuf, receiver: mpsc::Receiver<Result<TempoAnalysis, String>>) -> Self {
        Self {
            path,
            status: TempoStatus::Working,
            choice: 0,
            receiver: Some(receiver),
        }
    }

    pub fn poll(&mut self) {
        let Some(receiver) = &self.receiver else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(analysis)) => {
                self.status = TempoStatus::Ready(analysis);
                self.receiver = None;
            }
            Ok(Err(error)) => {
                self.status = TempoStatus::Failed(error);
                self.receiver = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.status = TempoStatus::Failed("曲速检测线程意外停止".into());
                self.receiver = None;
            }
        }
    }
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut dialog) = app.tempo_dialog.take() else {
        return;
    };
    dialog.poll();
    let working = matches!(dialog.status, TempoStatus::Working);
    if working {
        ctx.request_repaint_after(std::time::Duration::from_millis(120));
    }
    let mut close = false;
    let mut apply: Option<f64> = None;
    let mut chosen_bpm: Option<f64> = None;
    let modal = Modal::new(Id::new("tempo-detect"))
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(55, 55, 57))
                .stroke(Stroke::new(1.0, Color32::from_rgb(73, 72, 76)))
                .corner_radius(4)
                .inner_margin(20),
        )
        .backdrop_color(Color32::from_black_alpha(30))
        .show(ctx, |ui| {
            ui.set_width(340.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.label(RichText::new("检测曲速").size(16.0).strong().color(TEXT));
            ui.label(
                RichText::new(format!(
                    "音频：{}",
                    dialog
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| dialog.path.display().to_string())
                ))
                .size(11.0)
                .color(MUTED),
            );
            match &dialog.status {
                TempoStatus::Working => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("正在分析伴奏的节拍…");
                    });
                }
                TempoStatus::Failed(error) => {
                    ui.label(RichText::new(format!("检测失败：{error}")).color(Color32::from_rgb(235, 130, 120)));
                }
                TempoStatus::Ready(analysis) => {
                    ui.label(RichText::new("检测到的曲速（可改选其他候选）：").color(MUTED));
                    let options: Vec<f64> = if analysis.alternative_bpms.is_empty() {
                        vec![analysis.bpm]
                    } else {
                        analysis.alternative_bpms.clone()
                    };
                    if dialog.choice >= options.len() {
                        dialog.choice = 0;
                    }
                    for (index, bpm) in options.iter().enumerate() {
                        let label = if index == 0 {
                            format!("{bpm:.2} BPM（首选）")
                        } else {
                            format!("{bpm:.2} BPM")
                        };
                        ui.radio_value(&mut dialog.choice, index, label);
                    }
                    chosen_bpm = Some(options[dialog.choice.min(options.len() - 1)]);
                }
            }
            ui.horizontal(|ui| {
                if let Some(bpm) = chosen_bpm
                    && ui.button("应用到工程").clicked()
                {
                    apply = Some(bpm);
                    close = true;
                }
                if ui.button("关闭").clicked() {
                    close = true;
                }
            });
        });
    if modal.should_close() || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        close = true;
    }
    if let Some(bpm) = apply {
        match app.editor.set_tempo(0, (bpm * 100.0).round() / 100.0) {
            Ok(()) => app.status = format!("已应用曲速：{bpm:.2} BPM"),
            Err(error) => app.error = Some(error),
        }
    }
    if !close {
        app.tempo_dialog = Some(dialog);
    }
}
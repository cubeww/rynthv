//! 「自动处理 → 从音频提取音符」：对话框入口、后台提取线程与写回音轨。

use super::App;
use crate::{
    game,
    ui::audio_notes::{AudioNotesDialog, NotesStatus, WorkerMessage},
};
use eframe::egui::Context;
use std::sync::mpsc;
use std::time::Instant;

impl App {
    /// 打开「从音频提取音符」对话框。音频来源取当前音轨（若是伴奏轨）或第一条带
    /// 音频的音轨，与「检测曲速」一致。
    pub fn open_audio_notes_dialog(&mut self, ctx: &Context) {
        if self.editor.is_editing() {
            return;
        }
        let Some(track_id) = self.target_audio_track() else {
            self.status = "请先导入音频或伴奏，再用「从音频提取音符」".into();
            return;
        };
        let Some(track) = self
            .editor
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return;
        };
        let track_name = track.name.clone();
        let Some(clip) = track.audio_clip().cloned() else {
            return;
        };
        if self.synthesis.instrumentals.asset(&clip.path).is_none() {
            self.synthesis.instrumentals.reconcile(&self.editor.project, ctx);
            if self.synthesis.instrumentals.asset(&clip.path).is_none() {
                if let Some(error) = self.synthesis.instrumentals.error(&clip.path) {
                    self.error = Some(error.to_owned());
                } else {
                    self.status = "音频还在加载，请稍后再试".into();
                }
                return;
            }
        }
        self.commit_lyric();
        self.editor.finish();
        log(&format!(
            "从音频提取音符：打开对话框（音轨「{track_name}」· {}）",
            clip.path.display()
        ));
        self.audio_notes_dialog = Some(AudioNotesDialog::open(
            clip.path.clone(),
            track_name,
            clip.onset_seconds,
        ));
    }

    /// 启动后台提取线程；进度与结果通过通道回到对话框。
    pub fn begin_audio_notes_extraction(&mut self, dialog: &mut AudioNotesDialog, ctx: &Context) {
        if dialog.is_working() {
            return;
        }
        let Some(model_dir) = dialog.model_dir.clone() else {
            dialog.status = NotesStatus::Failed("还没有找到 GAME 模型目录".into());
            return;
        };
        let Some(asset) = self.synthesis.instrumentals.asset(&dialog.source_path) else {
            dialog.status = NotesStatus::Failed("音频尚未加载完成，请稍后再试".into());
            return;
        };
        let audio = asset.audio.clone();
        let mono = crate::audio_analysis::to_mono(&audio);
        let sample_rate = audio.sample_rate();
        let options = game::ExtractOptions {
            language: dialog.language,
            seg_threshold: dialog.seg_threshold,
            est_threshold: dialog.est_threshold,
            ..game::ExtractOptions::default()
        };
        let (tx, rx) = mpsc::channel::<WorkerMessage>();
        let wake = ctx.clone();
        let wake_progress = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("audio-notes".into())
            .spawn(move || {
                let outcome = game::load_model(&model_dir).and_then(|model| {
                    game::extract_notes(&mono, sample_rate, &model, &options, &mut |message| {
                        let _ = tx.send(WorkerMessage::Progress(message.to_owned()));
                        wake_progress.request_repaint();
                    })
                });
                let summary = match &outcome {
                    Ok(notes) => format!("成功：{} 个音符", notes.len()),
                    Err(error) => format!("失败：{error}"),
                };
                log(&format!("从音频提取音符：{summary}"));
                let _ = tx.send(WorkerMessage::Done(outcome));
                wake.request_repaint();
            });
        match spawned {
            Ok(_) => {
                dialog.status = NotesStatus::Working;
                dialog.progress = "正在准备…".into();
                dialog.started = Some(Instant::now());
                dialog.elapsed = None;
                dialog.receiver = Some(rx);
                self.status = "正在从音频提取音符…".into();
            }
            Err(error) => {
                dialog.status = NotesStatus::Failed(format!("无法启动提取线程：{error}"));
            }
        }
    }

    /// 把提取结果写成一条新的歌声轨。
    pub fn apply_extracted_audio_notes(
        &mut self,
        notes: &[game::ExtractedNote],
        clip_onset_seconds: f64,
    ) {
        match self
            .editor
            .add_audio_notes_track("音频提取", notes, clip_onset_seconds)
        {
            Ok((_, count)) => {
                self.audio_notes_dialog = None;
                self.status = format!("已从音频提取 {count} 个音符，写入新音轨「音频提取」");
                log(&format!("从音频提取音符：写入 {count} 个音符"));
            }
            Err(error) => self.error = Some(error),
        }
    }
}

fn log(message: &str) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message);
    #[cfg(not(target_os = "android"))]
    let _ = message;
}
use super::App;
use crate::model::{AudioClip, EntityId};
use eframe::egui::Context;
use std::path::PathBuf;

pub struct AudioImport {
    pub track: EntityId,
    path: PathBuf,
    onset: f64,
}

impl App {
    pub fn import_audio(&mut self, target: Option<EntityId>, ctx: &Context) {
        crate::ui::phonemes::phoneme_deactivate(self);
        if cfg!(target_os = "android") {
            crate::android_entry::log("导入伴奏：显示内置文件浏览器");
            self.browser = Some(crate::ui::file_browser::FileBrowser::import_audio(target));
            return;
        }
        let Some(path) = crate::platform::dialog::FileDialog::new()
            .set_title("导入伴奏")
            .add_filter("音频文件", &["wav", "mp3", "flac", "ogg", "aif", "aiff"])
            .pick_file()
        else {
            return;
        };
        self.import_audio_at(target, path, ctx);
    }

    /// 一次选了多个音频：先起第一条，剩下的排队，解码完一条接一条。
    pub fn import_audio_many(&mut self, target: Option<EntityId>, paths: Vec<PathBuf>, ctx: &Context) {
        let mut paths: std::collections::VecDeque<PathBuf> = paths.into();
        if let Some(first) = paths.pop_front() {
            self.audio_queue = paths.into();
            self.import_audio_at(target, first, ctx);
        }
    }

    /// 已经选好音频文件，直接开始解码。
    pub fn import_audio_at(&mut self, target: Option<EntityId>, path: PathBuf, ctx: &Context) {
        self.commit_lyric();
        self.editor.finish();
        let track = target.unwrap_or_else(|| self.editor.add_instrumental_track());
        self.begin_audio_import(track, path, ctx);
    }

    pub fn reload_audio(&mut self, track: EntityId, ctx: &Context) {
        if let Some(path) = self
            .editor
            .project
            .tracks
            .iter()
            .find(|t| t.id == track)
            .and_then(|t| t.audio_clip())
            .map(|c| c.path.clone())
        {
            self.begin_audio_import(track, path, ctx);
        }
    }

    fn begin_audio_import(&mut self, track: EntityId, path: PathBuf, ctx: &Context) {
        let onset = self
            .editor
            .project
            .tracks
            .iter()
            .find(|t| t.id == track)
            .and_then(|t| t.audio_clip())
            .map_or(0.0, |c| c.onset_seconds);
        self.synthesis.instrumentals.begin_import(path.clone(), ctx);
        self.audio_import = Some(AudioImport { track, path, onset });
        self.status = "正在导入伴奏…".into();
    }

    pub(super) fn poll_audio_import(&mut self, ctx: &Context) {
        let Some(import) = &self.audio_import else {
            // 批量导入时下一条在这里接力，每条音频各占一条伴奏轨。
            if let Some(next) = self.audio_queue.first().cloned() {
                self.audio_queue.remove(0);
                let track = self.editor.add_instrumental_track();
                self.begin_audio_import(track, next, ctx);
            }
            return;
        };
        if !self
            .editor
            .project
            .tracks
            .iter()
            .any(|t| t.id == import.track && t.is_instrumental())
        {
            self.audio_import = None;
            self.synthesis.instrumentals.finish_import();
            self.status.clear();
            return;
        }
        if let Some(error) = self.synthesis.instrumentals.error(&import.path) {
            self.error = Some(error.to_owned());
            self.audio_import = None;
            self.synthesis.instrumentals.finish_import();
            self.status = "伴奏导入失败".into();
            return;
        }
        let Some(asset) = self.synthesis.instrumentals.asset(&import.path) else {
            return;
        };
        // Never combine completion with an unrelated in-progress gesture.
        if self.editor.is_editing() {
            return;
        }
        let duration = asset.audio.duration_seconds();
        let import = self.audio_import.take().unwrap();
        self.editor.set_audio_clip(
            import.track,
            Some(AudioClip {
                path: import.path,
                onset_seconds: import.onset,
                duration_seconds: duration,
            }),
        );
        self.synthesis.instrumentals.finish_import();
        self.status = "伴奏已导入，可拖动片段调整位置".into();
    }
}

impl App {
    /// 当前可用于音频分析的伴奏轨：优先当前轨，否则取第一条带音频的音轨。
    pub fn target_audio_track(&self) -> Option<EntityId> {
        if let Some(track) = self.editor.project.tracks.iter().find(|t| t.id == self.editor.track)
            && track.audio_clip().is_some()
        {
            return Some(track.id);
        }
        self.editor
            .project
            .tracks
            .iter()
            .find(|t| t.audio_clip().is_some())
            .map(|t| t.id)
    }

    /// 在后台线程分析伴奏曲速，结果放进对话框。
    pub fn detect_track_tempo(&mut self, track_id: EntityId, ctx: &Context) {
        if self.editor.is_editing() {
            return;
        }
        let Some(clip) = self
            .editor
            .project
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .and_then(|t| t.audio_clip())
            .cloned()
        else {
            return;
        };
        let Some(asset) = self.synthesis.instrumentals.asset(&clip.path) else {
            self.synthesis.instrumentals.reconcile(&self.editor.project, ctx);
            self.status = "音频还在加载，请稍后再试".into();
            return;
        };
        let audio = asset.audio.clone();
        let onset = clip.onset_seconds;
        let wake = ctx.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("tempo-detect".into())
            .spawn(move || {
                let analysis = crate::audio_analysis::detect_tempo(&audio, onset);
                let _ = tx.send(Ok(analysis));
                wake.request_repaint();
            });
        if let Err(error) = spawned {
            self.tempo_dialog = Some(crate::ui::tempo_detect::TempoDialog {
                path: clip.path,
                status: crate::ui::tempo_detect::TempoStatus::Failed(format!("无法启动分析线程：{error}")),
                choice: 0,
                receiver: None,
            });
            return;
        }
        self.tempo_dialog = Some(crate::ui::tempo_detect::TempoDialog::working(clip.path, rx));
        self.status = "正在检测曲速…".into();
    }
}

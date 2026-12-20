use super::App;
use crate::{
    editor::Editor,
    formats::Kind,
    model::Project,
    storage,
};
use eframe::egui::Context;
use std::path::PathBuf;

impl App {
    /// 一次导入任意数量的音轨来源：工程文件（svp/ust/ustx/vsqx）、MIDI、音频。
    ///
    /// 工程和 MIDI 会展开成它们自己的全部音轨追加到当前工程；音频每条各占
    /// 一条伴奏轨。曲速、拍号沿用当前工程，不动时间轴，免得已有音符全跑位。
    pub fn import_tracks(&mut self, paths: Vec<PathBuf>, ctx: &Context) {
        crate::ui::phonemes::phoneme_deactivate(self);
        crate::ui::piano::cancel_audition(self);
        self.commit_lyric();
        self.editor.finish();
        let mut tracks = 0;
        let mut notes = 0;
        let mut audios = Vec::new();
        let mut failures = Vec::new();
        for path in paths {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string());
            let loaded: Result<Project, String> = match Kind::of(&path) {
                Some(Kind::Svp) => storage::load(&path),
                Some(_) => crate::formats::load_notes(&path).and_then(|file| {
                    let indices: Vec<usize> = (0..file.tracks.len()).collect();
                    Editor::from_midi(&file, &indices).map(|(editor, _)| editor.project)
                }),
                // 音频没有 Kind，下载器也不会认，直接走伴奏轨队列。
                None => {
                    audios.push(path);
                    continue;
                }
            };
            match loaded {
                Ok(project) => {
                    let (added, notes_added) = self.editor.import_tracks(project);
                    tracks += added;
                    notes += notes_added;
                }
                Err(error) => failures.push(format!("{name}：{error}")),
            }
        }
        self.synthesis.reset_project();
        let mut summary = String::new();
        if tracks > 0 {
            summary = format!("已导入 {tracks} 条音轨，{notes} 个音符");
        }
        if !audios.is_empty() {
            let count = audios.len();
            self.import_audio_many(None, audios, ctx);
            if summary.is_empty() {
                summary = format!("正在导入 {count} 条伴奏…");
            } else {
                summary = format!("{summary}；另有 {count} 条伴奏正在导入");
            }
        }
        if !failures.is_empty() {
            self.error = Some(failures.join("\n"));
        }
        if !summary.is_empty() {
            self.status = summary;
        }
    }
}

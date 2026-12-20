mod audio_notes;
mod import_tracks;
mod instrumental;
mod midi;
mod voice;
mod voice_package;
pub use midi::{MidiImport, MidiImportMode, MidiImportPhase};

use crate::{
    editor::Editor,
    model::*,
    storage, synthesis,
    ui::{self, state::ViewState},
};
use eframe::egui::*;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub enum FileAction {
    New,
    Open,
    ImportMidi,
    Close,
}
pub struct App {
    pub editor: Editor,
    pub synthesis: synthesis::runtime::Runtime,
    pub view: ViewState,
    pub preferences: ui::settings::Preferences,
    pub path: Option<PathBuf>,
    pub error: Option<String>,
    pub settings: bool,
    pub voice_manager: bool,
    pub about: bool,
    /// 乐谱制作（对齐网格 / 智能量化 / 清除短静音）对话框。
    pub quantize_dialog: Option<ui::quantize::QuantizeDialog>,
    /// 伴奏曲速检测对话框。
    pub tempo_dialog: Option<ui::tempo_detect::TempoDialog>,
    /// 从音频提取音符（GAME 模型）对话框。
    pub audio_notes_dialog: Option<ui::audio_notes::AudioNotesDialog>,
    /// 装饰所选音符对话框。
    pub ornament_dialog: Option<ui::ornament::OrnamentDialog>,
    /// 导出音频（WAV）对话框。
    pub export_dialog: Option<ui::export_dialog::ExportDialog>,
    /// 首次启动向导。
    pub guide: Option<ui::guide::Guide>,
    pub piano_tool: ui::piano::Tool,
    pub piano_anchor: ui::piano::AnchorSelection,
    pub parameter_lane: ui::lanes::ParameterSelection,
    pub phoneme_editing: ui::phonemes::PhonemeEditing,
    pub show_pitch: bool,
    pub show_waveform: bool,
    pub show_render_progress: bool,
    pub show_retakes: bool,
    pub show_time_tracks: bool,
    pub piano_collapsed: bool,
    pub piano_audition: ui::piano::KeyboardAudition,
    pub view_pan: ui::view_pan::ViewPan,
    pub gesture: Option<ui::piano::Gesture>,
    pub group_gesture: Option<ui::group_edit::GroupGesture>,
    pub audio_drag: Option<ui::instrumental::AudioDrag>,
    pub audio_import: Option<instrumental::AudioImport>,
    /// 一次选了多个音频时，排队等前一条解码完再继续。
    pub audio_queue: Vec<PathBuf>,
    /// 正在等系统文件选择器返回一个待打开的工程。
    pub open_pending: bool,
    /// 内置文件浏览器（打开 / 另存为 / 导出）。
    pub browser: Option<ui::file_browser::FileBrowser>,
    pub midi_import: Option<MidiImport>,
    pub rename: Option<ui::rename::Rename>,
    pub time_edit: Option<ui::time_edit::TimeEdit>,
    pub bpm_edit: Option<ui::tempo_input::BpmEdit>,
    pub lyric: Option<ui::piano::LyricEdit>,
    pub lyric_studio: Option<ui::lyric_studio::LyricStudio>,
    pub fill_lyrics: Option<ui::fill_lyrics::FillLyrics>,
    /// 正在安装的声库包（后台线程）。
    pub voice_install: Option<voice_package::VoiceInstall>,
    /// 编排区点了标尺后，钢琴窗要跳到的小节起点（blicks）。
    pub piano_focus: Option<i64>,
    pub pending: Option<FileAction>,
    pub allow_close: bool,
    pub status: String,
    /// 上一次已对齐唱法的 (声库, 版本, 唱法清单)。切换歌声后用它判断要不要清一次。
    pub style_sync: Option<(String, u32, Vec<String>)>,
    settings_path: Option<PathBuf>,
    last_layout: String,
    last_preferences: String,
    last_persist: Instant,
}
impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, path: Option<PathBuf>) -> Self {
        ui::theme::install(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let mut error = ui::theme::fonts(&cc.egui_ctx).err();
        let settings_path = match rynthv::platform::config_directory() {
            Ok(directory) => Some(directory.join("workspace.json")),
            Err(message) => {
                error = Some(message);
                None
            }
        };
        let mut view = ViewState::default();
        if let Some(path) = settings_path.as_ref().filter(|path| path.exists()) {
            match std::fs::read(path)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice::<ViewState>(&b).map_err(|e| e.to_string()))
            {
                Ok(mut v) if v.valid() => {
                    for l in &mut v.lanes {
                        l.id = new_id();
                    }
                    view = v;
                }
                Ok(_) => error = Some("保存的工作区尺寸或结构无效，已重置布局".into()),
                Err(e) => error = Some(format!("无法读取工作区：{e}")),
            }
        }
        let mut preferences = match settings_path
            .as_ref()
            .map(|path| ui::settings::Preferences::load(&path.with_file_name("preferences.json")))
            .transpose()
        {
            Ok(preferences) => preferences.unwrap_or_default(),
            Err(message) => {
                error = Some(message);
                ui::settings::Preferences::default()
            }
        };
        #[cfg(target_os = "android")]
        if !preferences.scale_tuned {
            // 手机屏幕小，1.0 会让标题栏和工具列明显偏大；只迁移一次，之后听用户的。
            preferences.zoom = 0.8;
            preferences.scale_tuned = true;
        }
        preferences.apply(&cc.egui_ctx);
        let mut guide = (!preferences.guide_done).then(ui::guide::Guide::default);
        cc.egui_ctx
            .options_mut(|options| options.zoom_with_keyboard = false);
        let last_preferences =
            serde_json::to_string_pretty(&preferences).expect("valid interface preferences");
        let mut app = Self {
            editor: Editor::new(Project::default()),
            synthesis: synthesis::runtime::Runtime::new(cc.egui_ctx.clone()),
            view,
            preferences,
            path: None,
            error,
            settings: false,
            voice_manager: false,
            about: false,
            quantize_dialog: None,
            tempo_dialog: None,
            audio_notes_dialog: None,
            ornament_dialog: None,
            export_dialog: None,
            guide: guide.take(),
            piano_tool: ui::piano::Tool::NoteSelect,
            piano_anchor: ui::piano::AnchorSelection::default(),
            parameter_lane: ui::lanes::ParameterSelection::default(),
            phoneme_editing: ui::phonemes::PhonemeEditing::default(),
            show_pitch: true,
            show_waveform: true,
            show_render_progress: true,
            show_retakes: true,
            show_time_tracks: true,
            piano_collapsed: false,
            piano_audition: ui::piano::KeyboardAudition::default(),
            view_pan: ui::view_pan::ViewPan::default(),
            gesture: None,
            group_gesture: None,
            audio_drag: None,
            audio_import: None,
            audio_queue: Vec::new(),
            open_pending: false,
            browser: None,
            midi_import: None,
            rename: None,
            time_edit: None,
            bpm_edit: None,
            lyric: None,
            lyric_studio: None,
            fill_lyrics: None,
            voice_install: None,
            piano_focus: None,
            pending: None,
            allow_close: false,
            status: String::new(),
            style_sync: None,
            settings_path,
            last_layout: String::new(),
            last_preferences,
            last_persist: Instant::now(),
        };
        if let Some(path) = path {
            app.open_path(path);
        }
        app
    }
    pub fn open_path(&mut self, path: PathBuf) {
        ui::phonemes::phoneme_deactivate(self);
        ui::piano::cancel_audition(self);
        self.midi_import = None;
        let kind = crate::formats::Kind::of(&path);
        let result = match kind {
            Some(crate::formats::Kind::Svp) => storage::load(&path),
            Some(_) => crate::formats::load_notes(&path).and_then(|file| {
                let indices: Vec<usize> = (0..file.tracks.len()).collect();
                crate::editor::Editor::from_midi(&file, &indices)
                    .map(|(editor, _)| editor.project)
            }),
            None => Err(format!("不支持的文件类型：{}", path.display())),
        };
        match result {
            Ok(project) => {
                let native = matches!(kind, Some(crate::formats::Kind::Svp));
                self.editor = Editor::new(project);
                self.synthesis.reset_project();
                // 外部格式是"导入"，之后保存成 svp，别把原文件覆盖了。
                self.path = if native { Some(path) } else { None };
                if !native {
                    self.status = "已导入外部工程，保存时会存成 .svp".into();
                }
                self.gesture = None;
                self.piano_anchor = ui::piano::AnchorSelection::default();
                self.parameter_lane = ui::lanes::ParameterSelection::default();
                self.phoneme_editing = ui::phonemes::PhonemeEditing::default();
                self.group_gesture = None;
                self.audio_drag = None;
                self.audio_import = None;
                self.view_pan = ui::view_pan::ViewPan::default();
                self.rename = None;
                self.time_edit = None;
                self.bpm_edit = None;
                self.lyric = None;
                self.fill_lyrics = None;
                let reference = self.editor.active_ref();
                let first = reference.and_then(|r| {
                    self.editor.notes().iter().find_map(|n| {
                        r.note_range(n)
                            .map(|(start, _)| (start, n.pitch + r.pitch_offset))
                    })
                });
                self.view.piano.start = beats(first.map_or_else(
                    || reference.map_or(0, |r| r.blick_absolute_begin),
                    |(start, _)| start,
                ))
                .floor()
                .max(0.0);
                if let Some((_, pitch)) = first {
                    self.view.top_pitch = (pitch + 9).clamp(12, 127) as f32;
                }
            }
            Err(e) => self.error = Some(e),
        }
    }
    pub fn save_project(&mut self, save_as: bool) -> bool {
        ui::phonemes::phoneme_deactivate(self);
        ui::piano::cancel_audition(self);
        ui::tempo_input::finish(self);
        self.commit_lyric();
        self.editor.finish();
        let name = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("未命名.svp")
            .to_string();
        if save_as || self.path.is_none() {
            #[cfg(target_os = "android")]
            {
                crate::android_entry::log("另存为：显示内置文件浏览器");
                self.browser = Some(ui::file_browser::FileBrowser::save(&name, "svp"));
                return false;
            }
            #[cfg(not(target_os = "android"))]
            {
                let Some(path) = pick_save_path(&name) else {
                    return false;
                };
                name = path.to_string_lossy().to_string();
                return self.save_to(path).is_ok();
            }
        }
        let Some(mut path) = self.path.clone() else {
            return false;
        };
        if path.extension().is_none() {
            path.set_extension("svp");
        }
        self.save_to(path).is_ok()
    }
    /// 真正落盘：按扩展名分发到工程（svp）或外部歌词格式（ust/ustx/vsqx/mid）。
    pub fn save_to(&mut self, path: PathBuf) -> Result<(), String> {
        match crate::formats::Kind::of(&path) {
            Some(crate::formats::Kind::Svp) => {
                storage::save(&path, &self.editor.project)?;
                self.editor.mark_saved();
                self.path = Some(path.clone());
                self.status = format!("工程已保存：{}", file_label(&path));
                Ok(())
            }
            Some(kind) => {
                crate::formats::export(&self.editor.project, &path)?;
                self.status = format!("已导出 {}：{}", kind.label(), file_label(&path));
                Ok(())
            }
            None => Err(format!("不支持的文件扩展名：{}", path.display())),
        }
    }
    /// 导出为外部歌词格式（UST / USTX / VSQX / MIDI）。
    pub fn export_as(&mut self, kind: crate::formats::Kind) {
        self.commit_lyric();
        self.editor.finish();
        let stem = self
            .path
            .as_ref()
            .and_then(|path| path.file_stem())
            .and_then(|name| name.to_str())
            .unwrap_or("未命名")
            .to_string();
        let name = format!("{stem}.{}", kind.extension());
        #[cfg(target_os = "android")]
        {
            crate::android_entry::log(format!("导出 {}：显示内置文件浏览器", kind.label()));
            self.browser = Some(ui::file_browser::FileBrowser::save(&name, kind.extension()));
        }
        #[cfg(not(target_os = "android"))]
        {
            let Some(path) = pick_export_path(&name, kind) else {
                return;
            };
            match crate::formats::export(&self.editor.project, &path) {
                Ok(()) => self.status = format!("已导出：{}", path.display()),
                Err(error) => self.error = Some(error),
            }
        }
    }

    /// 内置目录浏览器选完目录后落到设置里。
    pub fn apply_folder(&mut self, folder: ui::file_browser::Folder, path: PathBuf) {
        use ui::file_browser::Folder;
        #[cfg(target_os = "android")]
        crate::android_entry::log(format!("资源目录：{} → {}", folder_name(folder), path.display()));
        let path = crate::platform::absolute(&path);
        match folder {
            Folder::Databases => self.synthesis.set_databases(path.clone()),
            Folder::Sv1Databases => self.synthesis.set_sv1_databases(path.clone()),
            Folder::Dictionaries => self.synthesis.set_dictionaries(path.clone()),
            Folder::GameModel => {
                if let Err(error) = crate::game::store_model_dir(&path) {
                    self.error = Some(error);
                } else if let Some(dialog) = self.audio_notes_dialog.as_mut() {
                    dialog.refresh_model();
                }
            }
            Folder::Project => self.preferences.project_dir = path.display().to_string(),
            Folder::Export => self.preferences.export_dir = path.display().to_string(),
        }
        self.status = format!("{}：{}", folder_name(folder), path.display());
    }

    pub fn request_file(&mut self, action: FileAction, ctx: &Context) {
        ui::phonemes::phoneme_deactivate(self);
        ui::piano::cancel_audition(self);
        ui::tempo_input::finish(self);
        self.time_edit = None;
        self.commit_lyric();
        self.fill_lyrics = None;
        self.editor.finish();
        if self.editor.dirty() {
            self.pending = Some(action);
        } else {
            self.perform_file(action, ctx);
        }
    }
    fn perform_file(&mut self, action: FileAction, ctx: &Context) {
        ui::phonemes::phoneme_deactivate(self);
        self.midi_import = None;
        self.gesture = None;
        self.piano_anchor = ui::piano::AnchorSelection::default();
        self.parameter_lane = ui::lanes::ParameterSelection::default();
        self.phoneme_editing = ui::phonemes::PhonemeEditing::default();
        self.group_gesture = None;
        self.audio_drag = None;
        self.audio_import = None;
        self.audio_queue.clear();
        self.synthesis.instrumentals.finish_import();
        self.view_pan.cancel(ctx);
        self.rename = None;
        self.time_edit = None;
        self.lyric = None;
        self.fill_lyrics = None;
        self.bpm_edit = None;
        match action {
            FileAction::New => {
                self.editor = Editor::new(Project::default());
                self.synthesis.reset_project();
                self.path = None;
            }
            FileAction::Open => {
                #[cfg(target_os = "android")]
                {
                    let _ = ctx;
                    crate::android_entry::log("打开：显示内置文件浏览器");
                    self.browser = Some(ui::file_browser::FileBrowser::open());
                    self.status = "选择要打开的工程（svp/ust/ustx/vsqx/mid）".into();
                }
                #[cfg(not(target_os = "android"))]
                {
                    let _ = ctx;
                    if let Some(path) = pick_open_path() {
                        self.open_path(path);
                    }
                }
            }
            FileAction::ImportMidi => self.begin_midi_import(MidiImportMode::NewProject, ctx),
            FileAction::Close => {
                self.allow_close = true;
                self.persist_layout();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }
    pub fn edit_lyric(&mut self) {
        #[cfg(target_os = "android")]
        {
            ui::lyric_studio::open(self);
            return;
        }
        if let Some(note) = self
            .editor
            .notes()
            .iter()
            .find(|n| self.editor.selected.contains(&n.id))
        {
            self.lyric = Some(ui::piano::LyricEdit {
                id: note.id,
                text: note.lyrics.clone(),
                focus: true,
            });
        }
    }
    pub fn commit_lyric(&mut self) {
        if let Some(lyric) = self.lyric.take() {
            self.editor.set_lyric(lyric.id, lyric.text);
        }
    }
    fn persist_layout(&mut self) {
        self.last_persist = Instant::now();
        let Some(settings_path) = self.settings_path.as_ref() else {
            return;
        };
        if let Ok(json) = serde_json::to_string_pretty(&self.preferences)
            && json != self.last_preferences
        {
            let path = settings_path.with_file_name("preferences.json");
            let result = std::fs::create_dir_all(path.parent().unwrap())
                .map_err(|e| e.to_string())
                .and_then(|_| storage::atomic_write(&path, json.as_bytes()));
            match result {
                Ok(()) => self.last_preferences = json,
                Err(error) => self.error = Some(error),
            }
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.view)
            && json != self.last_layout
        {
            let result = std::fs::create_dir_all(settings_path.parent().unwrap())
                .map_err(|e| e.to_string())
                .and_then(|_| storage::atomic_write(settings_path, json.as_bytes()));
            match result {
                Ok(()) => self.last_layout = json,
                Err(e) => self.error = Some(e),
            }
        }
    }
    fn dialogs(&mut self, ctx: &Context) {
        if let Some(action) = self.pending {
            Modal::new(Id::new("unsaved")).show(ctx, |ui| {
                ui.heading("保存工程更改？");
                ui.label("当前工程包含尚未保存的编辑。");
                ui.horizontal(|ui| {
                    if ui.button("保存").clicked() && self.save_project(false) {
                        self.pending = None;
                        self.perform_file(action, ctx);
                    }
                    if ui.button("不保存").clicked() {
                        self.pending = None;
                        self.perform_file(action, ctx);
                    }
                    if ui.button("取消").clicked() {
                        self.pending = None;
                    }
                });
            });
        }
        if let Some(error) = self.error.clone() {
            Modal::new(Id::new("error")).show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.heading("操作未完成");
                ui.label(error);
                if ui.button("确定").clicked() {
                    self.error = None;
                }
            });
        }
        if self.about {
            Modal::new(Id::new("about")).show(ctx, |ui| {
                ui.heading(format!("Rynthv Tracy {}", env!("CARGO_PKG_VERSION")));
                ui.label("Rust + egui 歌声合成引擎（Android 移植版）");
                ui.label("多音轨编辑、歌词与音高调整、MIDI 导入和 WAV 导出。");
                ui.label("支持 Android 8.0 – 17（API 26 – 37）。");
                if ui.button("关闭").clicked() {
                    self.about = false;
                }
            });
        }
        if self.settings {
            ui::settings::show(self, ctx);
        }
        ui::voice_library::dialogs(self, ctx);
    }
}
impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ui::piano::begin_keyboard_frame(self, &ctx);
        self.synthesis.poll();
        self.sync_voice_styles();
        self.poll_voice_install(&ctx);
        self.poll_audio_import(&ctx);
        self.poll_midi_import();
        #[cfg(target_os = "android")]
        if self.open_pending {
            ctx.request_repaint();
            if let Some(result) = crate::platform::permission::take_picked_file() {
                self.open_pending = false;
                match result {
                    Ok(path) => self.open_path(PathBuf::from(path)),
                    Err(error) => self.error = Some(error),
                }
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.request_file(FileAction::Close, &ctx);
        }
        let audio_seconds = self.synthesis.playback_clock(self.editor.transport.playing);
        let looped = self.editor.transport.update(
            &self.editor.project.time,
            self.editor.project.end().max(32 * QUARTER),
            audio_seconds,
        );
        let transport_position = self.editor.transport.position;
        if self.editor.transport.playing {
            // 直接要下一帧，由 vsync 定速；用 16ms 定时器会在每帧渲染时间上
            // 再叠加一次等待，实际掉到三四十帧，滚动就一顿一顿。
            ctx.request_repaint();
        }
        if self.pending.is_none()
            && self.error.is_none()
            && !self.settings
            && !self.voice_manager
            && self.synthesis.context_import.dialog.is_none()
            && !self.about
            && self.rename.is_none()
            && self.time_edit.is_none()
            && self.bpm_edit.is_none()
            && self.fill_lyrics.is_none()
            && self.midi_import.is_none()
            && !Popup::is_any_open(&ctx)
        {
            ui::chrome::shortcuts(self, &ctx);
        }
        let title = format!(
            "Rynthv Tracy - {}{}",
            self.path
                .as_ref()
                .and_then(|p| p.file_stem())
                .and_then(|p| p.to_str())
                .unwrap_or("未命名"),
            if self.editor.dirty() { " *" } else { "" }
        );
        ctx.send_viewport_cmd(ViewportCommand::Title(title));
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0, ui::theme::BACKGROUND);
        // 竖屏时菜单栏和走带条都比屏幕宽，套一层横向滚动，别把两端的按钮裁掉。
        let portrait = rect.width() < rect.height() * 1.05;
        let menu = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + 27.0));
        let mut menu_ui = ui::child(ui, menu, "menu");
        if portrait {
            ScrollArea::horizontal()
                .id_salt("menu-scroll")
                .show(&mut menu_ui, |menu_ui| ui::chrome::menus(self, menu_ui));
        } else {
            ui::chrome::menus(self, &mut menu_ui);
        }
        let transport = Rect::from_min_max(
            pos2(rect.left(), menu.bottom()),
            pos2(rect.right(), menu.bottom() + 44.0),
        );
        let mut transport_ui = ui::child(ui, transport, "transport");
        if portrait {
            ScrollArea::horizontal()
                .id_salt("transport-scroll")
                .show(&mut transport_ui, |transport_ui| ui::transport::show(self, transport_ui));
        } else {
            ui::transport::show(self, &mut transport_ui);
        }
        let status_height = if self.preferences.show_status_bar {
            23.0
        } else {
            0.0
        };
        let status = Rect::from_min_max(pos2(rect.left(), rect.bottom() - status_height), rect.max);
        let work = Rect::from_min_max(
            pos2(rect.left() + 5.0, transport.bottom()),
            pos2(rect.right() - 5.0, status.top() - 4.0),
        );
        ui::workspace::show(self, &mut ui::child(ui, work, "workspace"));
        ui::instrumental::update_drag(self, &ctx);
        if self.group_gesture.is_some()
            && ctx.input(|i| i.pointer.button_released(PointerButton::Primary))
        {
            ui::group_edit::finish(self);
        }
        if self.preferences.show_status_bar {
            let mut status_ui = ui::child(ui, status.shrink2(vec2(8.0, 1.0)), "status");
            status_ui.horizontal(|ui| {
                let hint = if self.status.is_empty() && self.piano_tool.is_pan() {
                    "滑动模式：拖动即平移钢琴窗 · Alt+1 回到编辑"
                } else if self.status.is_empty() && self.piano_tool == ui::piano::Tool::PitchAnchor {
                    "双击创建控制点 · 拖动框选 / 移动 · 四边手柄缩放 · Delete 删除 · Esc 取消 · Ctrl+Z 撤销"
                } else if self.status.is_empty() && self.piano_tool == ui::piano::Tool::PitchDraw {
                    "左键拖动绘制音高 · 右键拖动擦除 · Esc 取消本次绘制 · Ctrl+Z 撤销 · 中键拖动视野"
                } else if self.status.is_empty() {
                    "双击创建音符 · 拖动框选 · 中键拖动视野 · Shift+滚轮水平移动 · Ctrl+滚轮缩放"
                } else {
                    &self.status
                };
                ui.label(RichText::new(hint).size(11.0).color(ui::theme::MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let status = match self.synthesis.render_percent() {
                        Some(percent) => format!("{} {percent}%", self.synthesis.status()),
                        None => self.synthesis.status().to_owned(),
                    };
                    ui.label(RichText::new(status).size(11.0).color(ui::theme::MUTED));
                });
            });
        }
        self.dialogs(&ctx);
        ui::rename::show(self, &ctx);
        if self.pending.is_none() && self.error.is_none() {
            ui::time_edit::show(self, &ctx);
            ui::quantize::show(self, &ctx);
            ui::tempo_detect::show(self, &ctx);
            ui::audio_notes::show(self, &ctx);
            ui::ornament::show(self, &ctx);
            ui::export_dialog::show(self, &ctx);
            ui::fill_lyrics::show(self, &ctx);
            ui::lyric_studio::show(self, &ctx);
            ui::midi_import::show(self, &ctx);
            ui::guide::show(self, &ctx);
            ui::file_browser::show(self, &ctx);
        }
        self.view_pan.end_frame(&ctx);
        ui::piano::end_keyboard_frame(self, &ctx);
        ui::piano::end_pitch_frame(self, &ctx);
        ui::piano::end_anchor_frame(self, &ctx);
        ui::lanes::end_parameter_frame(self, &ctx);
        ui::phonemes::end_phoneme_frame(self, &ctx);
        ui::panels::end_performance_frame(self, &ctx);
        ui::voice_library::end_parameter_frame(self, &ctx);
        if !self.editor.is_editing() {
            self.synthesis
                .sync_project(&self.editor.project, self.editor.revision);
        }
        if self.editor.transport.playing {
            self.editor.transport.constrain_to_loop();
        }
        self.synthesis.set_loop_range(
            self.editor
                .transport
                .loop_seconds(&self.editor.project.time),
        );
        self.synthesis.sync_transport(
            self.editor.transport.playing,
            self.editor
                .project
                .time
                .seconds_at(self.editor.transport.position)
                .max(0.0),
            looped || self.editor.transport.position != transport_position,
        );
        if self.last_persist.elapsed() > Duration::from_secs(3) {
            self.persist_layout();
        }
    }
    fn on_exit(&mut self) {
        ui::piano::cancel_audition(self);
        self.persist_layout();
    }
}

/// 保存路径。桌面端弹系统对话框；Android 没有可用对话框，统一写到
/// 共享目录下的 RynthV 文件夹（/sdcard/RynthV）。
fn folder_name(folder: ui::file_browser::Folder) -> &'static str {
    match folder {
        ui::file_browser::Folder::Databases => "SV2 声库目录",
        ui::file_browser::Folder::Sv1Databases => "SV1 声库目录",
        ui::file_browser::Folder::Dictionaries => "词典目录",
        ui::file_browser::Folder::GameModel => "GAME 模型目录",
        ui::file_browser::Folder::Project => "默认工程文件夹",
        ui::file_browser::Folder::Export => "默认导出文件夹",
    }
}

fn file_label(path: &std::path::Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("文件")
        .to_string()
}

fn pick_save_path(name: &str) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        Some(crate::platform::android_save_path(name))
    }
    #[cfg(not(target_os = "android"))]
    {
        crate::platform::dialog::FileDialog::new()
            .add_filter("Synthesizer V 工程", &["svp"])
            .set_file_name(name)
            .save_file()
    }
}

/// 导出路径：桌面弹保存框，Android 统一写到 /sdcard/RynthV。
fn pick_export_path(name: &str, kind: crate::formats::Kind) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        let _ = kind;
        Some(crate::platform::android_save_path(name))
    }
    #[cfg(not(target_os = "android"))]
    {
        crate::platform::dialog::FileDialog::new()
            .add_filter(kind.label(), &[kind.extension()])
            .set_file_name(name)
            .save_file()
    }
}

/// 打开路径。Android 上列出共享目录里最近修改的工程。
fn pick_open_path() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        crate::platform::android_open_path()
    }
    #[cfg(not(target_os = "android"))]
    {
        crate::platform::dialog::FileDialog::new()
            .add_filter("Synthesizer V 工程", &["svp"])
            .pick_file()
    }
}

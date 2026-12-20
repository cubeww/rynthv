//! 内置文件浏览器：不依赖系统文件管理器，自己列目录、选文件、写文件名。
//!
//! Android 上 `ACTION_OPEN_DOCUMENT` 在部分 ROM（尤其 HarmonyOS 兼容层）里
//! 要么弹不出来，要么回来了拿不到可用路径；而应用本身对 `/sdcard` 的读权限
//! 是够的，所以干脆在应用内做浏览和读写，交互仍然是 RynthV 原来的模态框样式。

use crate::{
    app::App,
    formats::Kind,
    ui::theme::*,
};
use eframe::egui::*;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// 目录槽位：管理歌声里的三个资源目录。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    Databases,
    Sv1Databases,
    Dictionaries,
    /// 「从音频提取音符」的 GAME 模型目录（记在配置目录 game.json）。
    GameModel,
    /// 设置里的「默认工程文件夹」。
    Project,
    /// 设置里的「默认导出文件夹」。
    Export,
}

/// 选完文件之后要干什么。
pub enum Intent {
    /// 打开一个工程（svp/ust/ustx/vsqx/mid）。
    Open,
    /// 起一个文件名并保存（工程另存为、导出为…）。
    Save,
    /// 导入 MIDI 成音符。
    Midi(crate::app::MidiImportMode),
    /// 导入伴奏音频到某条音轨。
    Audio(Option<crate::model::EntityId>),
    /// 作为音轨导入：工程文件（svp/ust/ustx/vsqx/mid）或音频，可多选。
    Tracks,
    /// 选一个目录填到设置里。
    Folder(Folder),
    /// 安装声库包（.svpk / .sfpk / .zip）。
    VoicePackage,
    /// 选模型上下文 JSON（SV2 声库的 identity 条件）。
    ContextFile,
}

impl Intent {
    fn saving(&self) -> bool {
        matches!(self, Self::Save)
    }
    fn title(&self) -> String {
        match self {
            Self::Open => "打开工程".to_string(),
            Self::Save => "选择保存位置".to_string(),
            Self::Midi(_) => "导入 MIDI".to_string(),
            Self::Audio(_) => "导入伴奏".to_string(),
            Self::Tracks => "作为音轨导入".to_string(),
            Self::Folder(_) => "选择目录".to_string(),
            Self::VoicePackage => "安装声库包".to_string(),
            Self::ContextFile => "选择模型上下文".to_string(),
        }
    }
    fn folder(&self) -> bool {
        matches!(self, Self::Folder(_))
    }
    /// 手机上没有 Ctrl+A，多选靠逐条点选，所以这几种导入都允许一次选多个。
    fn multi(&self) -> bool {
        matches!(self, Self::Tracks | Self::Audio(_))
    }
    fn extensions(&self) -> Vec<String> {
        let list: &[&str] = match self {
            Self::Open => crate::formats::Kind::all_extensions(),
            Self::Save => &[],
            Self::Midi(_) => &["mid", "midi"],
            Self::Audio(_) => &["wav", "mp3", "flac", "ogg", "aif", "aiff", "m4a"],
            Self::Tracks => &[
                "svp", "ust", "ustx", "vsqx", "mid", "midi", "wav", "mp3", "flac", "ogg", "aif",
                "aiff", "m4a",
            ],
            Self::ContextFile => &["json"],
            Self::Folder(_) | Self::VoicePackage => &[],
        };
        list.iter().map(|item| item.to_string()).collect()
    }
}

pub struct FileBrowser {
    pub intent: Intent,
    pub dir: PathBuf,
    pub entries: Vec<Entry>,
    pub name: String,
    /// 保存时用的扩展名（导出为 UST 就是 ust，另存工程是 svp）。
    pub extension: String,
    /// 只在打开时过滤的扩展名；为空表示 svp + 全部外部格式。
    pub filter: Vec<String>,
    pub error: Option<String>,
    pub picked: Option<PathBuf>,
    /// 多选时的选择集合，顺序按点选先后。
    pub picks: Vec<PathBuf>,
    loaded: bool,
}

pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub directory: bool,
    pub size: u64,
}

impl FileBrowser {
    pub fn open() -> Self {
        Self {
            intent: Intent::Open,
            dir: start_directory(),
            entries: Vec::new(),
            name: String::new(),
            extension: String::new(),
            filter: Vec::new(),
            error: None,
            picked: None,
            picks: Vec::new(),
            loaded: false,
        }
    }

    pub fn save(name: &str, extension: &str) -> Self {
        Self {
            intent: Intent::Save,
            dir: start_directory(),
            entries: Vec::new(),
            name: name.to_string(),
            extension: extension.to_string(),
            filter: Vec::new(),
            error: None,
            picked: None,
            picks: Vec::new(),
            loaded: false,
        }
    }

    pub fn import_midi(mode: crate::app::MidiImportMode) -> Self {
        Self {
            intent: Intent::Midi(mode),
            dir: start_directory(),
            entries: Vec::new(),
            name: String::new(),
            extension: String::new(),
            filter: Vec::new(),
            error: None,
            picked: None,
            picks: Vec::new(),
            loaded: false,
        }
    }

    pub fn folder(folder: Folder) -> Self {
        Self {
            intent: Intent::Folder(folder),
            dir: start_directory(),
            entries: Vec::new(),
            name: String::new(),
            extension: String::new(),
            filter: Vec::new(),
            error: None,
            picked: None,
            picks: Vec::new(),
            loaded: false,
        }
    }

    /// 选模型上下文：只列 .json，选完填回「导入模型上下文」对话框。
    pub fn context_file() -> Self {
        Self {
            intent: Intent::ContextFile,
            dir: start_directory(),
            entries: Vec::new(),
            name: String::new(),
            extension: String::new(),
            filter: vec!["json".to_string()],
            error: None,
            picked: None,
            picks: Vec::new(),
            loaded: false,
        }
    }

    /// 安装声库包：只列 .svpk / .sfpk / .zip。
    pub fn voice_package() -> Self {
        Self {
            intent: Intent::VoicePackage,
            dir: start_directory(),
            entries: Vec::new(),
            name: String::new(),
            extension: String::new(),
            filter: ["svpk", "sfpk", "zip"]
                .iter()
                .map(|ext| ext.to_string())
                .collect(),
            error: None,
            picked: None,
            picks: Vec::new(),
            loaded: false,
        }
    }

    pub fn import_tracks() -> Self {
        Self {
            intent: Intent::Tracks,
            dir: start_directory(),
            entries: Vec::new(),
            name: String::new(),
            extension: String::new(),
            filter: Vec::new(),
            error: None,
            picked: None,
            picks: Vec::new(),
            loaded: false,
        }
    }

    pub fn import_audio(target: Option<crate::model::EntityId>) -> Self {
        Self {
            intent: Intent::Audio(target),
            dir: start_directory(),
            entries: Vec::new(),
            name: String::new(),
            extension: String::new(),
            filter: Vec::new(),
            error: None,
            picked: None,
            picks: Vec::new(),
            loaded: false,
        }
    }

    /// 起始目录：上次用过的目录还在就用它，否则 /sdcard/RynthV，再不行 /sdcard。
    fn reload(&mut self) {
        self.loaded = true;
        if self.filter.is_empty() && !matches!(self.intent, Intent::Save) {
            self.filter = self.intent.extensions();
        }
        let mut candidates = vec![self.dir.clone(), start_directory()];
        candidates.push(PathBuf::from("/sdcard/RynthV"));
        candidates.push(PathBuf::from("/sdcard"));
        candidates.push(PathBuf::from("/storage/emulated/0"));
        candidates.push(crate::platform::shared_storage_root());
        for candidate in candidates {
            if !candidate.is_dir() {
                continue;
            }
            match read_entries_with(&candidate, &self.filter, self.intent.folder()) {
                Ok(entries) => {
                    self.dir = candidate;
                    self.entries = entries;
                    self.error = None;
                    return;
                }
                Err(error) => self.error = Some(error),
            }
        }
        self.error = Some("打不开共享存储，换个目录试试".into());
        self.entries.clear();
    }

    fn enter(&mut self, path: PathBuf) {
        match read_entries_with(&path, &self.filter, self.intent.folder()) {
            Ok(entries) => {
                self.dir = path;
                self.entries = entries;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

/// 多选：已选中就取消，否则追加。
fn toggle(picks: &mut Vec<PathBuf>, path: &Path) {
    if let Some(index) = picks.iter().position(|item| item == path) {
        picks.remove(index);
    } else {
        picks.push(path.to_path_buf());
    }
}

/// 按“字符”截断，绝不能按字节切（中文路径会切在多字节中间直接 panic）。
fn shorten(text: &str, limit: usize) -> String {
    let characters: Vec<char> = text.chars().collect();
    if characters.len() <= limit {
        return text.to_string();
    }
    let tail: String = characters[characters.len() - (limit - 1)..].iter().collect();
    format!("…{tail}")
}

fn log(message: impl AsRef<str>) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message);
    #[cfg(not(target_os = "android"))]
    let _ = message;
}

fn start_directory() -> PathBuf {
    let root = crate::platform::shared_storage_root();
    let preferred = root.join("RynthV");
    if preferred.is_dir() {
        preferred
    } else if root.is_dir() {
        root
    } else {
        PathBuf::from("/sdcard")
    }
}

fn read_entries(dir: &Path, filter: &[String]) -> Result<Vec<Entry>, String> {
    read_entries_with(dir, filter, false)
}

fn read_entries_with(
    dir: &Path,
    filter: &[String],
    only_directories: bool,
) -> Result<Vec<Entry>, String> {
    let reader = fs::read_dir(dir).map_err(|error| match error.kind() {
        std::io::ErrorKind::PermissionDenied => {
            format!("没有读取权限：{}", dir.display())
        }
        _ => format!("打不开 {}：{error}", dir.display()),
    })?;
    let mut entries = Vec::new();
    for entry in reader.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let metadata = entry.metadata().ok();
        let directory = metadata.as_ref().map(|meta| meta.is_dir()).unwrap_or(false);
        if !directory && only_directories {
            continue;
        }
        if !directory {
            let extension = path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let allowed = if filter.is_empty() {
                Kind::all_extensions().contains(&extension.as_str())
            } else {
                filter.iter().any(|item| item == &extension)
            };
            if !allowed {
                continue;
            }
        }
        entries.push(Entry {
            name,
            path,
            directory,
            size: metadata.map(|meta| meta.len()).unwrap_or(0),
        });
    }
    entries.sort_by(|left, right| {
        right
            .directory
            .cmp(&left.directory)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    Ok(entries)
}

fn fallback_path(path: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        let name = path.file_name()?;
        Some(crate::platform::fallback_directory().join(name))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = path;
        None
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut browser) = app.browser.take() else {
        return;
    };
    if !browser.loaded {
        browser.reload();
    }
    let mut cancel = false;
    let mut confirm = false;
    let mut go_up = false;
    let mut enter: Option<PathBuf> = None;
    let mut pick: Option<PathBuf> = None;

    let width = (ctx.content_rect().width() - 72.0).clamp(260.0, 520.0);
    let height = (ctx.content_rect().height() - 380.0).clamp(120.0, 420.0);
    let modal = Modal::new(Id::new("file-browser"))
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
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.label(
                RichText::new(browser.intent.title())
                .font(FontId::new(18.0, FontFamily::Name("SectionTitle".into()))),
            );

            // 当前目录 + 上一级
            ui.horizontal(|ui| {
                if ui
                    .add(Button::new("◂ 上一级").fill(BUTTON_HOVER).min_size(vec2(74.0, 30.0)))
                    .clicked()
                {
                    go_up = true;
                }
                let shown = shorten(&browser.dir.display().to_string(), 34);
                ui.label(RichText::new(shown).size(11.0).color(MUTED))
                    .on_hover_text(browser.dir.display().to_string());
            });

            if let Some(error) = &browser.error {
                ui.label(RichText::new(error).size(11.0).color(Color32::from_rgb(232, 147, 127)));
            }

            Frame::new()
                .fill(Color32::from_rgb(45, 45, 47))
                .corner_radius(3)
                .inner_margin(4)
                .show(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt("file-browser-entries")
                        .max_height(height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if browser.entries.is_empty() {
                                ui.label(
                                    RichText::new("这里没有可用的文件，去别的目录看看")
                                        .size(11.0)
                                        .color(MUTED),
                                );
                            }
                            for entry in &browser.entries {
                                let multi = browser.intent.multi() && !entry.directory;
                                let selected = if multi {
                                    browser.picks.contains(&entry.path)
                                } else {
                                    browser
                                        .picked
                                        .as_ref()
                                        .map(|path| path == &entry.path)
                                        .unwrap_or(false)
                                };
                                let mark = if !multi {
                                    ""
                                } else if selected {
                                    "☑ "
                                } else {
                                    "☐ "
                                };
                                let label = if entry.directory {
                                    format!("📁 {}", entry.name)
                                } else {
                                    format!("{mark}🎵 {}   {}", entry.name, human_size(entry.size))
                                };
                                let text = if selected {
                                    RichText::new(label).color(GREEN)
                                } else {
                                    RichText::new(label)
                                };
                                if ui
                                    .add_sized(
                                        vec2(ui.available_width(), 30.0),
                                        Button::new(text)
                                            .fill(if selected {
                                                Color32::from_rgb(62, 62, 65)
                                            } else {
                                                Color32::TRANSPARENT
                                            })
                                            .frame(false),
                                    )
                                    .clicked()
                                {
                                    if entry.directory {
                                        enter = Some(entry.path.clone());
                                    } else if multi {
                                        toggle(&mut browser.picks, &entry.path);
                                    } else {
                                        pick = Some(entry.path.clone());
                                    }
                                }
                            }
                        });
                });

            if browser.intent.saving() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("文件名").size(11.0).color(MUTED));
                    ui.add(
                        TextEdit::singleline(&mut browser.name)
                            .desired_width(f32::INFINITY)
                            .hint_text("未命名"),
                    );
                });
                if !browser.extension.is_empty() {
                    let action = if browser.extension == "svp" {
                        "另存为 Synthesizer V 工程"
                    } else {
                        "导出为外部格式"
                    };
                    ui.label(
                        RichText::new(format!("{action}（.{}）", browser.extension))
                            .size(11.0)
                            .color(MUTED),
                    );
                }
            } else if browser.intent.folder() {
                ui.label(
                    RichText::new("点「选择此目录」把当前文件夹设为资源目录")
                        .size(11.0)
                        .color(MUTED),
                );
            } else if browser.intent.multi() {
                ui.label(
                    RichText::new(if browser.picks.is_empty() {
                        "点文件名可以勾选多个，再按「导入」".to_string()
                    } else {
                        format!(
                            "已选 {} 个文件：{}",
                            browser.picks.len(),
                            browser
                                .picks
                                .iter()
                                .filter_map(|path| path.file_name())
                                .map(|name| name.to_string_lossy().to_string())
                                .collect::<Vec<_>>()
                                .join("、")
                        )
                    })
                    .size(11.0)
                    .color(MUTED),
                );
            } else if let Some(path) = &browser.picked {
                ui.label(
                    RichText::new(format!(
                        "已选：{}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ))
                    .size(11.0)
                    .color(MUTED),
                );
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let size = vec2((ui.available_width() - 10.0) / 2.0, 34.0);
                cancel = ui
                    .add_sized(size, Button::new("取消").fill(BUTTON_HOVER))
                    .clicked();
                ui.add_space(2.0);
                let ready = if browser.intent.saving() {
                    !browser.name.trim().is_empty()
                } else if browser.intent.folder() {
                    browser.dir.is_dir()
                } else if browser.intent.multi() {
                    !browser.picks.is_empty()
                } else {
                    browser.picked.is_some()
                };
                let verb = if browser.intent.saving() {
                    "保存"
                } else {
                    match browser.intent {
                        Intent::Midi(_) => "导入",
                        Intent::Audio(_) => "导入",
                        Intent::Tracks => "导入",
                        Intent::Folder(_) => "选择此目录",
                        _ => "打开",
                    }
                };
                confirm = ui
                    .add_enabled(
                        ready,
                        Button::new(RichText::new(verb).color(CANVAS))
                            .fill(GREEN)
                            .min_size(size),
                    )
                    .clicked();
            });
        });

    let enter_key = modal.is_top_modal
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
    let escape_key = modal.is_top_modal
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    let submit =
        confirm || (enter_key && browser.intent.saving() && !browser.name.trim().is_empty());
    cancel |= escape_key;

    if let Some(path) = enter {
        browser.enter(path);
        app.browser = Some(browser);
        return;
    }
    if go_up {
        if let Some(parent) = browser.dir.parent().map(Path::to_path_buf) {
            browser.enter(parent);
        }
        app.browser = Some(browser);
        return;
    }
    if let Some(path) = pick {
        browser.picked = Some(path);
        app.browser = Some(browser);
        return;
    }
    if cancel {
        return;
    }
    if submit {
        if browser.intent.folder() {
            if let Intent::Folder(folder) = browser.intent {
                let dir = browser.dir.clone();
                log(format!("选择目录：{}", dir.display()));
                app.apply_folder(folder, dir);
            }
            return;
        }
        if !browser.intent.saving() {
            if browser.intent.multi() {
                let picks = browser.picks.clone();
                log(format!("内置浏览器多选导入：{} 个文件", picks.len()));
                match &browser.intent {
                    Intent::Tracks => app.import_tracks(picks, ctx),
                    Intent::Audio(target) => app.import_audio_many(*target, picks, ctx),
                    _ => {}
                }
                return;
            }
            if let Some(path) = browser.picked.clone() {
                log(format!("内置浏览器选择：{}", path.display()));
                match &browser.intent {
                    Intent::Open => app.open_path(path),
                    Intent::Midi(mode) => app.begin_midi_import_at(*mode, path, ctx),
                    Intent::Audio(target) => app.import_audio_at(*target, path, ctx),
                    Intent::Tracks => app.import_tracks(vec![path], ctx),
                    Intent::VoicePackage => app.install_voice_package(path, ctx),
                    Intent::ContextFile => {
                        if let Some(dialog) = &mut app.synthesis.context_import.dialog {
                            dialog.file_path = Some(path);
                            dialog.source =
                                crate::synthesis::runtime::ContextImportSource::File;
                        }
                    }
                    Intent::Folder(_) | Intent::Save => {}
                }
            }
            return;
        }
        let mut name = browser.name.trim().to_string();
        if name.is_empty() {
            app.browser = Some(browser);
            return;
        }
        if !browser.extension.is_empty()
            && !name.to_ascii_lowercase().ends_with(&format!(".{}", browser.extension))
        {
            name = format!("{name}.{}", browser.extension);
        }
        let path = browser.dir.join(name);
        match app.save_to(path.clone()) {
            Ok(()) => {
                log(format!("已写入：{}", path.display()));
                return;
            }
            Err(error) => {
                log(format!("写入失败：{}：{error}", path.display()));
                // 共享存储写不进去（HarmonyOS 上很常见），改存应用目录。
                if let Some(fallback) = fallback_path(&path) {
                    match app.save_to(fallback.clone()) {
                        Ok(()) => {
                            log(format!("已改存：{}", fallback.display()));
                            return;
                        }
                        Err(second) => {
                            browser.error = Some(format!(
                                "{error}；改存 {} 也失败：{second}",
                                fallback.display()
                            ));
                        }
                    }
                } else {
                    browser.error = Some(error);
                }
                app.browser = Some(browser);
                return;
            }
        }
    }
    app.browser = Some(browser);
}
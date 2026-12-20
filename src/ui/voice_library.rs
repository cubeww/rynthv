mod artwork;
mod context;
mod language;
mod management;
mod panel;
mod parameters;
mod paths;
mod selector;
mod widgets;

use super::theme::*;
use crate::{
    app::App,
    synthesis::voice::{VoiceCatalogEntry, VoiceFamily},
};
use eframe::egui::*;

pub use management::dialogs;
pub use panel::show;
pub(crate) use parameters::end_frame as end_parameter_frame;
pub use paths::settings;
pub use selector::popup;

fn selected_entry(app: &App) -> Option<&VoiceCatalogEntry> {
    app.synthesis.library.entry(&app.voice_selection()?)
}

/// 小图标：列表里用的 profile.png。
pub(crate) fn singer_icon(app: &App) -> Option<std::path::PathBuf> {
    let base = singer_directory(app)?;
    for name in ["profile.png", "profile.PNG"] {
        let candidate = base.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// 钢琴窗立绘：声库目录里的大图 background.png（不是 profile.png 那张小头像）。
/// 顺序：character.yaml 的 portrait → background.png → portrait.png → 其它大图。
/// 找不到就返回 None，宁可空着也不拿小头像顶替。
pub(crate) fn singer_portrait(app: &App) -> Option<std::path::PathBuf> {
    let base = singer_directory(app)?;
    if let Some(declared) = portrait_from_character_yaml(&base)
        && declared.is_file()
    {
        return Some(declared);
    }
    const NAMES: [&str; 8] = [
        "background.png",
        "background.PNG",
        "Background.png",
        "portrait.png",
        "portrait.PNG",
        "立绘.png",
        "background.jpg",
        "background.jpeg",
    ];
    for name in NAMES {
        let candidate = base.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // 兜底：目录里最大的那张 png（排除小图标 profile.png），通常就是立绘。
    let mut best: Option<(u64, std::path::PathBuf)> = None;
    if let Ok(entries) = std::fs::read_dir(&base) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name == "profile.png" || !name.ends_with(".png") {
                continue;
            }
            let len = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            if best.as_ref().is_none_or(|(size, _)| len > *size) {
                best = Some((len, entry.path()));
            }
        }
    }
    if let Some((size, path)) = best
        && size > 120_000
    {
        return Some(path);
    }
    log_missing(&base);
    None
}

/// 只在切换歌手时写一行日志，说明为什么没有立绘。
fn log_missing(base: &std::path::Path) {
    #[cfg(target_os = "android")]
    {
        use std::sync::Mutex;
        static LAST: Mutex<Option<String>> = Mutex::new(None);
        let key = base.display().to_string();
        let mut last = LAST.lock().unwrap_or_else(|error| error.into_inner());
        if last.as_deref() == Some(key.as_str()) {
            return;
        }
        let names: Vec<String> = std::fs::read_dir(base)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().to_string())
                    .filter(|name| {
                        let lower = name.to_lowercase();
                        lower.ends_with(".png")
                            || lower.ends_with(".jpg")
                            || lower.ends_with(".yaml")
                    })
                    .take(16)
                    .collect()
            })
            .unwrap_or_default();
        crate::android_entry::log(format!(
            "歌手立绘：{} 里没有 background.png，现有文件：{:?}",
            base.display(),
            names
        ));
        *last = Some(key);
    }
    #[cfg(not(target_os = "android"))]
    let _ = base;
}

fn singer_directory(app: &App) -> Option<std::path::PathBuf> {
    let entry = selected_entry(app)?;
    let base = if entry.directory.is_dir() {
        entry.directory.clone()
    } else {
        entry.directory.parent()?.to_path_buf()
    };
    Some(crate::platform::absolute(&base))
}

/// character.yaml 里 OpenUtau 约定的 `portrait: x.png` 字段。
fn portrait_from_character_yaml(base: &std::path::Path) -> Option<std::path::PathBuf> {
    for name in ["character.yaml", "character.yml"] {
        let Ok(text) = std::fs::read_to_string(base.join(name)) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix("portrait:") else {
                continue;
            };
            let value = rest.trim().trim_matches(|c| c == '"' || c == '\'');
            if value.is_empty() || value == "~" || value == "null" {
                continue;
            }
            return Some(base.join(value));
        }
    }
    None
}

pub(crate) fn paint_singer_watermark(app: &App, ui: &Ui, rect: Rect) {
    let path = singer_portrait(app);
    #[cfg(target_os = "android")]
    if let Some(path) = path.as_ref() {
        use std::sync::Mutex;
        static LAST: Mutex<Option<String>> = Mutex::new(None);
        let key = path.display().to_string();
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_deref() != Some(key.as_str()) {
            let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
            crate::android_entry::log(format!("歌手立绘：{}（{size} 字节）", key));
            *last = Some(key);
        }
    }
    artwork::paint_watermark(ui, rect, path.as_deref(), app.preferences.portrait_alpha());
}

fn family_name(entry: &VoiceCatalogEntry) -> &'static str {
    match entry.family {
        Some(VoiceFamily::Sv1) => "SV1 原生",
        Some(VoiceFamily::R1Std) => "SV1 标准版 R1",
        Some(VoiceFamily::R2Std) => "SV1 标准版 R2",
        Some(VoiceFamily::Sv2Compatible) => "SV2 · 版本 1 兼容",
        Some(VoiceFamily::Sv2) => "SV2",
        None => "未知格式",
    }
}

fn text(ui: &mut Ui, value: impl Into<WidgetText>) {
    ui.add(Label::new(value).selectable(false).wrap());
}

fn weak(ui: &mut Ui, value: impl Into<String>) {
    text(ui, RichText::new(value).color(MUTED));
}

fn error_label(ui: &mut Ui, value: impl Into<String>) {
    text(
        ui,
        RichText::new(value).color(Color32::from_rgb(218, 142, 126)),
    );
}

fn language_name(language: &str) -> &str {
    match language {
        "mandarin" | "mandarin-xsampa" | "zh" | "ZH" => "普通话",
        "english" | "english-arpabet" | "en" | "EN" => "英语",
        "japanese" | "japanese-romaji" | "ja" | "JA" => "日语",
        "spanish" | "spanish-xsampa" | "es" | "ES" => "西班牙语",
        "cantonese" | "cantonese-xsampa" | "yue" | "YUE" => "粤语",
        "korean" | "korean-xsampa" | "ko" | "KO" => "韩语",
        other => other,
    }
}

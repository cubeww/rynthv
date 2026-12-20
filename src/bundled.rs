//! 外部资源（发音词典）目录的定位。
//!
//! 从 0.12.35 起，词典（clf-data）与时长模型（.dnni）**不再随安装包内置**，
//! 安装包只带界面与合成引擎，体积更小、启动也不再需要在手机上空闲解压几十 MB。
//! 词典改从手机上的目录读取，按下面的顺序找：
//!   1. 设置里指定的词典目录（选 `clf-data` 本身或其上级 `Dictionaries` 都行）
//!   2. 标准文件夹 `RynthV/Dictionaries`（里面放一个 `clf-data` 文件夹即可）
//!   3. 旧版常见位置：`/sdcard/RynthV/Dictionaries`、`/sdcard/MySinger/clf-data`、
//!      `/sdcard/MySinger`、`/sdcard/Download/RynthMDict`、`/sdcard/Download/clf-data`
//!
//! 时长模型由 `synthesis::duration_models` 直接扫描用户目录（`RynthV/models/duration`、
//! `MySinger/models/duration` 与应用私有目录），这里不再处理。

use std::path::{Path, PathBuf};

/// 一个目录是不是发音词典目录（clf-data 的内容）。
fn is_dictionary_directory(directory: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        entry.path().is_file()
            && (name.ends_with("-dict.txt")
                || name == "cedict.txt"
                || name == "phoneme-table.tsv")
    })
}

/// 把用户选的目录解析成真正的词典目录：允许选 `Dictionaries` 本身（里面有
/// `clf-data`），也允许直接选 `clf-data`，甚至 `clf-data` 外面再套一层。
pub fn resolve_dictionary_directory(path: &Path) -> Option<PathBuf> {
    if !path.is_dir() {
        return None;
    }
    if is_dictionary_directory(path) {
        return Some(path.to_owned());
    }
    let direct = path.join("clf-data");
    if is_dictionary_directory(&direct) {
        return Some(direct);
    }
    let entries = std::fs::read_dir(path).ok()?;
    for entry in entries.flatten() {
        let child = entry.path();
        if !child.is_dir() {
            continue;
        }
        if is_dictionary_directory(&child) {
            return Some(child);
        }
        let nested = child.join("clf-data");
        if is_dictionary_directory(&nested) {
            return Some(nested);
        }
    }
    None
}

fn candidates() -> Vec<PathBuf> {
    let mut list = Vec::new();
    if let Ok(settings) = crate::synthesis::settings::SynthesisSettings::load()
        && let Some(path) = settings.dictionaries
    {
        list.push(path);
    }
    #[cfg(target_os = "android")]
    {
        list.push(crate::platform::builtin_dictionaries_directory());
        let shared = crate::platform::shared_storage_root();
        list.push(shared.join("RynthV").join("Dictionaries"));
        list.push(shared.join("MySinger").join("clf-data"));
        list.push(shared.join("MySinger"));
        list.push(shared.join("Download").join("RynthMDict"));
        list.push(shared.join("Download").join("clf-data"));
    }
    list
}

/// 查找可用的发音词典目录；没找到返回 `None`。
///
/// 每次调用都重新检查目录（只是几次 `read_dir`）：用户把词典拷进来后不必重启
/// 应用，重新合成就能用上。不再有解压步骤。
pub fn ensure_dictionaries() -> Option<PathBuf> {
    for candidate in candidates() {
        if let Some(found) = resolve_dictionary_directory(&candidate) {
            return Some(found);
        }
    }
    None
}

/// 安装包不再内置词典文本；保留这个入口供旧调用方判断「没有内置兜底」。
pub fn dictionary_text(_name: &str) -> Option<String> {
    None
}

/// 启动时把词典位置写进日志，不做任何解压，也不阻塞首帧。
pub fn warm_up() {
    std::thread::spawn(|| match ensure_dictionaries() {
        Some(directory) => crate::diagnostics::note(&format!("词典：使用 {}", directory.display())),
        None => {
            #[cfg(target_os = "android")]
            let hint = crate::platform::builtin_dictionaries_directory();
            #[cfg(not(target_os = "android"))]
            let hint = PathBuf::from("Dictionaries");
            crate::diagnostics::note(&format!(
                "词典：尚未找到发音词典。词典不再随安装包内置，请把 clf-data 文件夹放到 {} 里",
                hint.display()
            ));
        }
    });
}
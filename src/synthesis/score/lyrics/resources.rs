//! 词典资源的定位与格式适配。
//!
//! 词典包有两种发行形态：带 `-xsampa-` 字样、另配 `*-phones.txt` 的旧版，
//! 以及只提供 `<语言>-dict.txt` 与 `phoneme-table.tsv` 的新版。这里统一处理：
//! 词典不再随安装包内置：先读用户目录（设置 / RynthV/Dictionaries），缺文件
//! 时再查一次自动找到的词典目录；仍缺时按新形态换算，不再让整首歌因为少一个
//! 文件全部跳过。

use super::dictionary::{PhoneTable, read};
use crate::synthesis::voice::{Result, VoiceError};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// 依次在用户目录、自动找到的词典目录查找文件，返回第一份能读到的文本。
pub(super) fn read_first(directory: &Path, names: &[&str]) -> Option<(String, PathBuf)> {
    for name in names {
        let path = directory.join(name);
        if path.is_file()
            && let Ok(text) = read(&path)
        {
            return Some((text, path));
        }
    }
    // 词典不再随包内置：这里只再查一次标准词典目录（用户配置/标准文件夹）。
    if let Some(fallback) = crate::bundled::ensure_dictionaries()
        && fallback != directory
    {
        for name in names {
            let path = fallback.join(name);
            if path.is_file()
                && let Ok(text) = read(&path)
            {
                return Some((text, path));
            }
        }
    }
    None
}

/// 必需文件：找不到就报错，错误里带上找过的文件名。
pub(super) fn require(directory: &Path, names: &[&str]) -> Result<String> {
    read_first(directory, names)
        .map(|(text, _)| text)
        .ok_or_else(|| {
            VoiceError::new(format!(
                "无法读取发音词典 {}：目录 {} 里没有这个文件（词典不再随安装包内置，请把 clf-data 放到 RynthV/Dictionaries 里）",
                names.join(" / "),
                directory.display()
            ))
        })
}

/// `phoneme-table.tsv` 的一份快照：系统音素、XSAMPA 音素与类别。
pub(crate) struct PhonemeTable {
    rows: Vec<Row>,
}

#[derive(Clone)]
struct Row {
    language: String,
    system: String,
    xsampa: String,
    category: String,
}

impl PhonemeTable {
    /// 进程内共享的一份表：音素解析（score/types.rs）在遇到声库表里查不到的
    /// 符号时会用它换算另一种写法。
    pub(crate) fn shared() -> Option<&'static Self> {
        static SHARED: OnceLock<Option<PhonemeTable>> = OnceLock::new();
        SHARED
            .get_or_init(|| bundled_directory().and_then(|directory| Self::load(&directory)))
            .as_ref()
    }

    /// 同一音素在词典里与声库表里的另一种写法（系统音素 ↔ XSAMPA）。
    pub(crate) fn alternate(&self, language: &str, token: &str) -> Option<String> {
        let row = self.rows.iter().find(|row| {
            row.language.eq_ignore_ascii_case(language)
                && (row.xsampa == token || row.system == token)
        })?;
        let value = if row.xsampa == token {
            &row.system
        } else {
            &row.xsampa
        };
        (!value.is_empty() && value != token).then(|| value.clone())
    }

    pub(super) fn load(directory: &Path) -> Option<Self> {
        static CACHE: OnceLock<Option<PhonemeTable>> = OnceLock::new();
        // 目录切换后仍然复用同一份表：表内容与目录无关，读一次即可。
        CACHE
            .get_or_init(|| {
                let (text, _) = read_first(directory, &["phoneme-table.tsv"])?;
                Some(Self::parse(&text))
            })
            .as_ref()
            .map(|table| Self {
                rows: table.rows.clone(),
            })
    }

    fn parse(text: &str) -> Self {
        let mut rows = Vec::new();
        for line in text.lines().skip(1) {
            let mut fields = line.trim_end_matches('\r').split('\t');
            let (Some(language), Some(system), Some(xsampa), Some(category)) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                continue;
            };
            if system.is_empty() {
                continue;
            }
            rows.push(Row {
                language: language.trim().to_owned(),
                system: system.trim().to_owned(),
                xsampa: xsampa.trim().to_owned(),
                category: category.trim().to_owned(),
            });
        }
        Self { rows }
    }

    /// 该语言里属于元音或双元音的音素，按目标字母表输出。
    pub(super) fn nuclei(&self, language: &str, xsampa: bool) -> Vec<String> {
        self.rows
            .iter()
            .filter(|row| row.language.eq_ignore_ascii_case(language))
            .filter(|row| matches!(row.category.as_str(), "vowel" | "diphthong"))
            .filter_map(|row| {
                let value = if xsampa { &row.xsampa } else { &row.system };
                (!value.is_empty()).then(|| value.clone())
            })
            .collect()
    }

    /// 该语言里属于辅音类别的音素，按目标字母表输出。
    pub(super) fn consonants(&self, language: &str, xsampa: bool) -> Vec<String> {
        const CLASSES: [&str; 7] = [
            "stop",
            "fricative",
            "affricate",
            "aspirate",
            "liquid",
            "nasal",
            "semivowel",
        ];
        self.rows
            .iter()
            .filter(|row| row.language.eq_ignore_ascii_case(language))
            .filter(|row| CLASSES.contains(&row.category.as_str()))
            .filter_map(|row| {
                let value = if xsampa { &row.xsampa } else { &row.system };
                (!value.is_empty()).then(|| value.clone())
            })
            .collect()
    }

    /// 系统音素转 XSAMPA；本身就是 XSAMPA 时原样返回。
    pub(super) fn to_xsampa(&self, language: &str, phone: &str) -> String {
        if self
            .rows
            .iter()
            .any(|row| row.language.eq_ignore_ascii_case(language) && row.xsampa == phone)
        {
            return phone.to_owned();
        }
        self.rows
            .iter()
            .find(|row| {
                row.language.eq_ignore_ascii_case(language)
                    && row.system == phone
                    && !row.xsampa.is_empty()
            })
            .map(|row| row.xsampa.clone())
            .unwrap_or_else(|| phone.to_owned())
    }
}

/// 把词典文件里的音素统一成目标字母表。
pub(super) fn convert(table: &mut PhoneTable, phonemes: &PhonemeTable, language: &str) {
    table.remap(|phone| phonemes.to_xsampa(language, phone));
}

/// 发音词典目录（用户配置或标准文件夹；词典不再随安装包内置）。
pub(super) fn bundled_directory() -> Option<PathBuf> {
    crate::bundled::ensure_dictionaries()
}
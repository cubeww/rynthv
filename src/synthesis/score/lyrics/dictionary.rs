//! Exact installed dictionary lookups. This does not implement the editor's
//! statistical pronunciation models or choose between ambiguous word readings.

use crate::{
    model::Language,
    synthesis::voice::{Result, VoiceError},
};
use std::{collections::HashMap, fs, path::{Path, PathBuf}};

pub(super) type Phones = Vec<String>;

#[derive(Default)]
pub(super) struct PhoneTable {
    entries: HashMap<String, Vec<Phones>>,
    max_key_bytes: usize,
}

impl PhoneTable {
    pub(super) fn load(path: &Path, english: bool) -> Result<Self> {
        let source = read(path)?;
        Ok(Self::from_text(&source, english, &path.display().to_string()))
    }

    pub(super) fn from_text(source: &str, english: bool, label: &str) -> Self {
        let mut table = Self::default();
        for line in source
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with(['#', ';']))
        {
            let mut fields = line.trim_start_matches('\u{feff}').split_whitespace();
            let Some(key) = fields.next() else {
                continue;
            };
            let key = if english {
                key.split('(').next().unwrap_or(key)
            } else {
                key
            };
            let phones: Phones = fields
                .map(|phone| {
                    if english {
                        phone.trim_end_matches(['0', '1', '2']).to_lowercase()
                    } else {
                        phone.to_owned()
                    }
                })
                .collect();
            let key = key.to_lowercase();
            table.max_key_bytes = table.max_key_bytes.max(key.len());
            let alternatives = table.entries.entry(key).or_default();
            if !alternatives.contains(&phones) {
                alternatives.push(phones);
            }
        }
        if table.entries.is_empty() {
            crate::diagnostics::note(&format!("词典为空：{label}"));
        }
        table
    }

    /// 按音素映射重写整张表（系统音素转 XSAMPA 等）。
    pub(super) fn remap(&mut self, mut map: impl FnMut(&str) -> String) {
        let entries = std::mem::take(&mut self.entries);
        let mut rebuilt: HashMap<String, Vec<Phones>> = HashMap::new();
        let mut max_key_bytes = self.max_key_bytes;
        for (key, alternatives) in entries {
            let alternatives = alternatives
                .into_iter()
                .map(|phones| phones.into_iter().map(|phone| map(&phone)).collect())
                .collect();
            max_key_bytes = max_key_bytes.max(key.len());
            rebuilt.insert(key, alternatives);
        }
        self.entries = rebuilt;
        self.max_key_bytes = max_key_bytes;
    }

    pub(super) fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub(super) fn include_literal(&mut self, phone: &str) {
        let key = phone.to_lowercase();
        self.max_key_bytes = self.max_key_bytes.max(key.len());
        self.entries
            .entry(key)
            .or_insert_with(|| vec![vec![phone.to_owned()]]);
    }

    pub(super) fn get(&self, key: &str) -> Result<Phones> {
        let alternatives = self.entries.get(key).ok_or_else(|| unknown(key))?;
        // 一个词多条读音（new: n uw / n y uw）时不再报错，按词典里靠前的那条走，
        // 和 Synthesizer V 的默认取法一致；想指定就读显式音素。
        if alternatives.len() > 1 {
            note_multi(key, alternatives);
        }
        Ok(alternatives[0].clone())
    }

    /// Longest literal key matching, used by the supplied romanized syllable
    /// tables. Unknown spans are errors, never replaced with guessed phones.
    pub(super) fn segment(&self, token: &str) -> Result<Vec<Phones>> {
        let mut rest = token;
        let mut output = Vec::new();
        while !rest.is_empty() {
            let end = rest
                .char_indices()
                .map(|(index, _)| index)
                .chain(std::iter::once(rest.len()))
                .take_while(|&end| end <= self.max_key_bytes)
                .filter(|&end| end > 0 && self.contains(&rest[..end]))
                .max()
                .ok_or_else(|| unknown(rest))?;
            let phones = self.get(&rest[..end])?;
            if !phones.is_empty() {
                output.push(phones);
            }
            rest = &rest[end..];
        }
        Ok(output)
    }
}

pub(super) struct Dictionary {
    language: Language,
    phones: PhoneTable,
    words: WordReadings,
    nuclei: Vec<String>,
}

impl Dictionary {
    pub(super) fn load(directory: &Path, language: Language) -> Result<Self> {
        let english = language == Language::English;
        let set = language.phone_set();
        let xsampa = language.phoneme_alphabet() == "xsampa";
        // 旧版词典按发音字母表命名（mandarin-xsampa-dict.txt），新版只给
        // mandarin-dict.txt。两种都认，后者读入后按 phoneme-table.tsv 换字母表。
        let xsampa_name = format!("{set}-dict.txt");
        let plain_name = format!("{}-dict.txt", language.id());
        // 新版内置词典是 SV2 的系统音素版，优先读它；旧版才回退到带
        // `-xsampa-` 的文件。
        let names: Vec<&str> = if english {
            vec!["cmudict-07b.txt"]
        } else {
            vec![&plain_name, &xsampa_name]
        };
        let (source, path) = super::resources::read_first(directory, &names)
            .ok_or_else(|| VoiceError::new(format!(
                "无法读取发音词典 {}：目录 {} 里没有这个文件（词典不再随安装包内置，请把 clf-data 放到 RynthV/Dictionaries 里）",
                names.join(" / "),
                directory.display()
            )))?;
        let mut phones = PhoneTable::from_text(&source, english, &path.display().to_string());
        let table = super::resources::PhonemeTable::load(directory);
        if !english
            && xsampa
            && !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains("xsampa"))
            && let Some(phonemes) = &table
        {
            // 读的是系统音素版本，按表换算成声库使用的 XSAMPA。
            super::resources::convert(&mut phones, phonemes, language.id());
        }
        let words = if language == Language::Cantonese {
            let source = super::resources::require(directory, &["cedict-canto.txt"])?;
            WordReadings::from_text(&source, "cedict-canto.txt")?
        } else {
            WordReadings::default()
        };
        let nuclei = match super::resources::read_first(directory, &[&format!("{set}-phones.txt")]) {
            Some((text, _)) => text
                .lines()
                .filter_map(|line| {
                    let mut fields = line.split_whitespace();
                    let phone = fields.next()?;
                    matches!(fields.next()?, "vowel" | "diphthong").then(|| phone.to_owned())
                })
                .collect(),
            None => table
                .as_ref()
                .map(|table| table.nuclei(language_label(language.id()), xsampa))
                .unwrap_or_default(),
        };
        Ok(Self {
            language,
            phones,
            words,
            nuclei,
        })
    }

    pub(super) fn resolve(&self, lyrics: &str) -> Result<Vec<Phones>> {
        let mut result = Vec::new();
        for token in lyrics.split_whitespace() {
            if self.language == Language::Cantonese && !token.is_ascii() {
                for reading in self.words.resolve(token)? {
                    result.extend(self.romanized(&reading)?);
                }
            } else {
                result.extend(self.romanized(token)?);
            }
        }
        if result.is_empty() {
            return Err(unknown(lyrics));
        }
        Ok(result)
    }

    fn romanized(&self, token: &str) -> Result<Vec<Phones>> {
        let token = token.to_lowercase();
        match self.language {
            Language::English => Ok(split_nuclei(self.phones.get(&token)?, &self.nuclei)),
            Language::Cantonese => {
                Ok(vec![self.phones.get(
                    token.trim_end_matches(['1', '2', '3', '4', '5', '6']),
                )?])
            }
            // Korean dictionary entries are romanized syllables. The installed
            // korean-dict.txt contains placeholder readings, not usable G2P.
            Language::Korean => Ok(vec![self.phones.get(&token)?]),
            Language::Spanish => {
                let phones = self.phones.segment(&token)?.into_iter().flatten().collect();
                Ok(split_nuclei(phones, &self.nuclei))
            }
            _ => unreachable!("dedicated language adapters"),
        }
    }
}

fn split_nuclei(phones: Phones, nuclei: &[String]) -> Vec<Phones> {
    let positions: Vec<_> = phones
        .iter()
        .enumerate()
        .filter_map(|(i, phone)| nuclei.contains(phone).then_some(i))
        .collect();
    let mut start = 0;
    let mut result = Vec::new();
    for &index in positions.iter().take(positions.len().saturating_sub(1)) {
        result.push(phones[start..=index].to_vec());
        start = index + 1;
    }
    if start < phones.len() {
        result.push(phones[start..].to_vec());
    }
    result
}

#[derive(Default)]
pub(super) struct WordReadings {
    entries: HashMap<String, Vec<String>>,
    max_key_bytes: usize,
}

impl WordReadings {
    pub(super) fn load(path: &Path) -> Result<Self> {
        let source = read(path)?;
        Self::from_text(&source, &path.display().to_string())
    }

    pub(super) fn from_text(source: &str, label: &str) -> Result<Self> {
        let mut result = Self::default();
        for (index, line) in source.lines().enumerate() {
            let line = line.trim().trim_start_matches('\u{feff}');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (keys, reading) = line
                .split_once('[')
                .and_then(|(keys, rest)| Some((keys, rest.strip_suffix(']')?)))
                .ok_or_else(|| {
                    VoiceError::new(format!("{label}:{}: 词典读音格式错误", index + 1))
                })?;
            for key in keys.split_whitespace() {
                let values = result.entries.entry(key.to_owned()).or_default();
                // Ignore Cantonese tone-only alternatives in a sung score.
                let reading = reading
                    .split_whitespace()
                    .map(|s| s.trim_end_matches(['1', '2', '3', '4', '5', '6']))
                    .collect::<Vec<_>>()
                    .join(" ");
                if !values.contains(&reading) {
                    values.push(reading);
                }
                result.max_key_bytes = result.max_key_bytes.max(key.len());
            }
        }
        Ok(result)
    }

    pub(super) fn resolve(&self, text: &str) -> Result<Vec<String>> {
        let mut rest = text;
        let mut result = Vec::new();
        while !rest.is_empty() {
            let end = rest
                .char_indices()
                .map(|(index, _)| index)
                .chain(std::iter::once(rest.len()))
                .take_while(|&end| end <= self.max_key_bytes)
                .filter(|&end| end > 0 && self.entries.contains_key(&rest[..end]))
                .max()
                .ok_or_else(|| unknown(rest))?;
            let readings = &self.entries[&rest[..end]];
            if readings.len() > 1 {
                let first: Vec<Phones> = readings
                    .iter()
                    .map(|reading| reading.split_whitespace().map(str::to_owned).collect())
                    .collect();
                note_multi(&rest[..end], &first);
            }
            result.extend(readings[0].split_whitespace().map(str::to_owned));
            rest = &rest[end..];
        }
        Ok(result)
    }
}

/// `phoneme-table.tsv` 里的语言列写法（与 `Language::id()` 对应）。
pub(super) fn language_label(id: &str) -> &str {
    match id {
        "mandarin" => "Mandarin",
        "cantonese" => "Cantonese",
        "japanese" => "Japanese",
        "english" => "English",
        "spanish" => "Spanish",
        "korean" => "Korean",
        other => other,
    }
}

/// 词典文件定位：先用当前目录，缺文件时回退到自动找到的词典目录
/// （用户配置 / RynthV/Dictionaries / 旧版常见位置）。
fn locate(directory: &Path, name: &str) -> PathBuf {
    let primary = directory.join(name);
    if primary.is_file() {
        return primary;
    }
    if let Some(bundled) = crate::bundled::ensure_dictionaries() {
        let fallback = bundled.join(name);
        if fallback.is_file() {
            return fallback;
        }
    }
    primary
}

pub(super) fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path)
        .map_err(|error| VoiceError::new(format!("无法读取发音词典 {}：{error}", path.display())))
}

/// 词典里没有这条歌词时统一带这个前缀，上层据此把该音符当静音跳过。
pub(super) const MISSING_LYRIC: &str = "词典未覆盖歌词";

pub(super) fn unknown(text: &str) -> VoiceError {
    VoiceError::new(format!("{MISSING_LYRIC} {text:?}"))
}

/// 多读音只在日志里提示几条，放行时取第一条（避免刷屏）。
fn note_multi(key: &str, alternatives: &[Phones]) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static LEFT: AtomicUsize = AtomicUsize::new(8);
    if LEFT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(1))
        .is_err()
    {
        return;
    }
    let picked = alternatives
        .first()
        .map(|phones| phones.join(" "))
        .unwrap_or_default();
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!(
        "词典：{key:?} 有 {} 条读音，取第一条 {picked}",
        alternatives.len()
    ));
    #[cfg(not(target_os = "android"))]
    eprintln!("词典：{key:?} 有 {} 条读音，取第一条 {picked}", alternatives.len());
}

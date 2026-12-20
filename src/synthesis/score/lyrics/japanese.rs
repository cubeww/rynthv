use super::dictionary::{PhoneTable, Phones, WordReadings, unknown};
use crate::synthesis::voice::{Result, VoiceError};
use std::{collections::HashMap, path::Path};

pub(super) struct Japanese {
    phones: PhoneTable,
    kana: HashMap<char, String>,
    words: WordReadings,
}

impl Japanese {
    pub(super) fn load(directory: &Path) -> Result<Self> {
        let phones = romaji(directory)?;
        let mut kana = HashMap::new();
        for name in [
            "japanese-hira2romaji-dict.txt",
            "japanese-kata2romaji-dict.txt",
            "japanese-sute2romaji-dict.txt",
        ] {
            let source = super::resources::require(directory, &[name])?;
            for line in source.lines() {
                let mut fields = line.split_whitespace();
                if let (Some(key), Some(value)) = (fields.next(), fields.next()) {
                    let mut chars = key.chars();
                    if let Some(key) = chars.next()
                        && chars.next().is_none()
                    {
                        kana.insert(key, value.to_owned());
                    }
                }
            }
        }
        let source = super::resources::require(directory, &["edict.txt"])?;
        let words = WordReadings::from_text(&source, "edict.txt")?;
        Ok(Self {
            phones,
            kana,
            words,
        })
    }

    pub(super) fn resolve(&self, lyrics: &str) -> Result<Vec<Phones>> {
        let mut result = Vec::new();
        for token in lyrics
            .split(|ch: char| ch.is_whitespace() || ch == '\'' || ch == '’')
            .filter(|s| !s.is_empty())
        {
            if token.is_ascii() {
                result.extend(self.phones.segment(&token.to_lowercase())?);
            } else if token
                .chars()
                .all(|ch| self.kana.contains_key(&ch) || matches!(ch, 'ー' | 'っ' | 'ッ'))
            {
                result.extend(self.resolve_kana(token)?);
            } else {
                for reading in self.words.resolve(token)? {
                    result.extend(self.resolve_kana(&reading)?);
                }
            }
        }
        if result.is_empty() {
            return Err(unknown(lyrics));
        }
        Ok(result)
    }

    fn resolve_kana(&self, text: &str) -> Result<Vec<Phones>> {
        let mut result: Vec<Phones> = Vec::new();
        let mut pending = Vec::new();
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if matches!(ch, 'っ' | 'ッ') {
                pending.push("cl".to_owned());
                continue;
            }
            if ch == 'ー' {
                let vowel = result
                    .last()
                    .and_then(|phones| phones.last())
                    .filter(|phone| matches!(phone.as_str(), "a" | "i" | "u" | "e" | "o"))
                    .ok_or_else(|| VoiceError::new("日语长音前缺少元音，请填写罗马音或显式音素"))?;
                result.push(vec![vowel.clone()]);
                continue;
            }
            let mut romanized = self
                .kana
                .get(&ch)
                .cloned()
                .ok_or_else(|| unknown(&ch.to_string()))?;
            if let Some(&next) = chars.peek()
                && let Some(small) = small_kana(next)
            {
                let base = romanized.trim_end_matches(['a', 'i', 'u', 'e', 'o']);
                romanized = if let Some(vowel) = small.strip_prefix('y') {
                    if matches!(base, "sh" | "ch" | "j") {
                        format!("{base}{vowel}")
                    } else {
                        format!("{base}{small}")
                    }
                } else if romanized == "u" {
                    format!("w{small}")
                } else if matches!(romanized.as_str(), "ku" | "gu") {
                    format!("{base}w{small}")
                } else {
                    format!("{base}{small}")
                };
                chars.next();
            }
            pending.extend(self.phones.get(&romanized)?);
            result.push(std::mem::take(&mut pending));
        }
        if !pending.is_empty() {
            if let Some(last) = result.last_mut() {
                last.extend(pending);
            } else {
                result.push(pending);
            }
        }
        Ok(result)
    }
}

fn romaji(directory: &Path) -> Result<PhoneTable> {
    let source = super::resources::require(directory, &["japanese-romaji-dict.txt"])?;
    let mut table = PhoneTable::from_text(&source, false, "japanese-romaji-dict.txt");
    // 辅音按单音素也能唱：旧版词典列在 japanese-romaji-phones.txt，
    // 新版只给 phoneme-table.tsv，缺文件时按类别从表里生成。
    let consonants: Vec<String> =
        match super::resources::read_first(directory, &["japanese-romaji-phones.txt"]) {
            Some((text, _)) => text
                .lines()
                .filter_map(|line| {
                    let mut fields = line.trim_start_matches('\u{feff}').split_whitespace();
                    let phone = fields.next()?;
                    let class = fields.next()?;
                    matches!(
                        class,
                        "stop"
                            | "fricative"
                            | "affricate"
                            | "aspirate"
                            | "liquid"
                            | "nasal"
                            | "semivowel"
                    )
                    .then(|| phone.to_owned())
                })
                .collect(),
            None => super::resources::PhonemeTable::load(directory)
                .map(|table| table.consonants("Japanese", false))
                .unwrap_or_default(),
        };
    for phone in consonants {
        // Syllable readings such as n -> N keep priority over literal consonants.
        table.include_literal(&phone);
    }
    Ok(table)
}

fn small_kana(ch: char) -> Option<&'static str> {
    match ch {
        'ゃ' | 'ャ' => Some("ya"),
        'ゅ' | 'ュ' => Some("yu"),
        'ょ' | 'ョ' => Some("yo"),
        'ぁ' | 'ァ' => Some("a"),
        'ぃ' | 'ィ' => Some("i"),
        'ぅ' | 'ゥ' => Some("u"),
        'ぇ' | 'ェ' => Some("e"),
        'ぉ' | 'ォ' => Some("o"),
        _ => None,
    }
}

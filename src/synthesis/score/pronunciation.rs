use super::LyricFrontend;
use crate::{
    model::{Language, PronunciationDictionary},
    synthesis::{
        plan::NoteInput,
        voice::{PreparedTree, Result, VoiceError},
    },
};

pub(super) fn resolve_note(
    note: &NoteInput,
    language: Language,
    frontend: &LyricFrontend,
    dictionary: Option<&PronunciationDictionary>,
    tree: &PreparedTree,
) -> Result<Option<(Vec<Language>, Vec<Vec<String>>)>> {
    // USTX / VSQX 里的音节拆分写作「theo-」「-ry」：连字符只是拆音符的记号，
    // 查词典前要剥掉，否则整条歌词都查不到读音、声音被白白跳过。
    let lyric = lyric_key(&note.lyrics);
    // SV 用「br」（及其 `br1`…`br9` 力度变体）表示呼吸音。它不属于任何语言的
    // 词典读音，以前会被当成「词典里没有这条歌词」直接跳成静音，所以这里先把
    // 呼吸音认出来，交给声库的 Common 音素表。
    if let Some(token) = breath_token(&lyric, language, tree) {
        return Ok(Some((vec![language], vec![vec![token]])));
    }
    let explicit = (!note.phonemes.trim().is_empty())
        .then_some(note.phonemes.as_str())
        .or_else(|| {
            dictionary
                .filter(|dict| dict.language == language)
                .and_then(|dict| dictionary_lookup(dict, &lyric).map(String::as_str))
        });
    let (mut languages, mut syllables) = if let Some(phones) = explicit {
        let parts = split_syllables(phones, language, tree)?;
        (vec![language; parts.len()], parts)
    } else {
        let mut resolved = frontend.resolve(language, &lyric);
        if matches!(resolved, Err(ref error) if super::lyrics::missing_lyric(error)) {
            // 英文词典通常只收小写词形，「The」「THE」先转小写再查一次。
            let lowered = lyric.to_lowercase();
            if lowered != lyric {
                resolved = frontend.resolve(language, &lowered);
            }
        }
        match resolved {
            Ok(syllables) => (vec![language; syllables.len()], syllables),
            Err(error) if super::lyrics::missing_lyric(&error) => {
                // 声库默认语言读不出（典型情况：中文声库唱日文假名歌词）时，
                // 按歌词文字自动换用对应语言的词典/假名表再试一次，避免整首
                // 歌被当成「词典没有读音」全部静音。
                let mut fallback = None;
                for candidate in fallback_languages(&lyric) {
                    if candidate == language || !voice_has_language(tree, candidate) {
                        continue;
                    }
                    let mut attempt = frontend.resolve_cross(candidate, &lyric);
                    if matches!(attempt, Err(ref error) if super::lyrics::missing_lyric(error)) {
                        let lowered = lyric.to_lowercase();
                        if lowered != lyric {
                            attempt = frontend.resolve_cross(candidate, &lowered);
                        }
                    }
                    if let Ok(syllables) = attempt {
                        let languages = vec![candidate; syllables.len()];
                        fallback = Some((languages, syllables));
                        break;
                    }
                }
                // 汉字与假名混写的歌词（如「恋しくて」）：整句查不到时按文字
                // 分段解析，汉字用普通话音节、假名用日语音节，能唱出来而不
                // 是整条音符静音；每段音节各自记录实际生效的语言。
                if fallback.is_none() {
                    fallback = resolve_mixed_script(&lyric, frontend, tree);
                }
                match fallback {
                    Some(found) => found,
                    // 所有候选语言都没有这条歌词就跳过这个音符（当静音）。
                    None => return Ok(None),
                }
            }
            Err(error) => {
                return Err(VoiceError::new(format!(
                    "音符 {} · {}：{error}",
                    note.id,
                    language.label()
                )));
            }
        }
    };
    if note
        .attributes
        .get("evenSyllableDuration")
        .and_then(serde_json::Value::as_bool)
        == Some(false)
    {
        let first = languages.first().copied().unwrap_or(language);
        syllables = vec![syllables.into_iter().flatten().collect()];
        languages = vec![first];
    }
    if syllables.is_empty() {
        return Ok(None);
    }
    Ok(Some((languages, syllables)))
}

/// 声库是否真的自带该语言的独立音素表；没有的话即使词典能查出读音，
/// 音素解析阶段也会全部退回 `sil`，听起来就是「不发声」。
fn voice_has_language(tree: &PreparedTree, language: Language) -> bool {
    tree.supports_language(language.id()) || tree.supports_language(language.phone_set())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Kana,
    Han,
    Latin,
    Hangul,
}

fn script_of(ch: char) -> Option<Script> {
    match ch as u32 {
        0x3040..=0x30FF | 0x31F0..=0x31FF => Some(Script::Kana),
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF => Some(Script::Han),
        0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F => Some(Script::Hangul),
        _ if ch.is_ascii_alphabetic() => Some(Script::Latin),
        _ => None,
    }
}

/// 按文字所属脚本分段尝试解析混写歌词，返回「每段音节 + 该音节使用的
/// 实际语言」。不会引入声库没有音素表的语言。
fn resolve_mixed_script(
    lyric: &str,
    frontend: &LyricFrontend,
    tree: &PreparedTree,
) -> Option<(Vec<Language>, Vec<Vec<String>>)> {
    let mut segments: Vec<(Script, String)> = Vec::new();
    for ch in lyric.chars() {
        let Some(script) = script_of(ch) else {
            continue;
        };
        // 长音符「ー」、促音「っ」和片假名都在 Kana 范围里，跟着假名段走。
        match segments.last_mut() {
            Some((current, text)) if *current == script => text.push(ch),
            _ => segments.push((script, ch.to_string())),
        }
    }
    if segments.len() < 2 {
        return None;
    }
    let mut languages: Vec<Language> = Vec::new();
    let mut syllables: Vec<Vec<String>> = Vec::new();
    for (script, text) in segments {
        let candidates: &[Language] = match script {
            Script::Kana => &[Language::Japanese],
            Script::Han => &[
                Language::Mandarin,
                Language::Cantonese,
                Language::Japanese,
            ],
            Script::Latin => &[
                Language::Japanese,
                Language::English,
                Language::Spanish,
            ],
            Script::Hangul => &[Language::Korean],
        };
        for &candidate in candidates {
            if !voice_has_language(tree, candidate) {
                continue;
            }
            let mut attempt = frontend.resolve_cross(candidate, &text);
            if matches!(attempt, Err(ref error) if super::lyrics::missing_lyric(error)) {
                let lowered = text.to_lowercase();
                if lowered != text {
                    attempt = frontend.resolve_cross(candidate, &lowered);
                }
            }
            if let Ok(parts) = attempt {
                for part in parts {
                    languages.push(candidate);
                    syllables.push(part);
                }
                break;
            }
        }
    }
    (!syllables.is_empty()).then_some((languages, syllables))
}

/// 按歌词文字猜测可能的语言（用于声库默认语言查不到读音时的兜底）。
fn fallback_languages(lyric: &str) -> Vec<Language> {
    let mut languages = Vec::new();
    let mut push = |language: Language| {
        if !languages.contains(&language) {
            languages.push(language);
        }
    };
    let mut has_kana = false;
    let mut has_hangul = false;
    let mut has_han = false;
    let mut has_latin = false;
    for ch in lyric.chars() {
        match ch as u32 {
            0x3040..=0x30FF | 0x31F0..=0x31FF => has_kana = true,
            0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F => has_hangul = true,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF => has_han = true,
            _ if ch.is_ascii_alphabetic() => has_latin = true,
            _ => {}
        }
    }
    if has_kana {
        push(Language::Japanese);
    }
    if has_hangul {
        push(Language::Korean);
    }
    if has_han {
        push(Language::Mandarin);
        push(Language::Cantonese);
    }
    if has_latin && !has_han && !has_kana {
        push(Language::English);
    }
    languages
}

/// 歌词是不是呼吸音；是的话返回声库实际支持的音素名（查不到就用 sil）。
fn breath_token(lyric: &str, language: Language, tree: &PreparedTree) -> Option<String> {
    let lower = lyric.trim().to_lowercase();
    let is_breath = matches!(lower.as_str(), "br" | "breath" | "ap" | "呼吸")
        || (lower.starts_with("br")
            && lower.len() > 2
            && lower[2..].chars().all(|ch| ch.is_ascii_digit() || ch == 'l'));
    if !is_breath {
        return None;
    }
    let supported = |token: &str| {
        tree.resolve_phone(language.id(), token)
            .map(|resolved| !resolved.used_silence_fallback)
            .unwrap_or(false)
    };
    if supported(&lower) {
        return Some(lower);
    }
    if supported("br") {
        return Some("br".to_owned());
    }
    Some("sil".to_owned())
}

/// 去掉歌词首尾用于拆分音节的连字符（也接受 VSQX 的 `+`）。
fn lyric_key(text: &str) -> String {
    text.trim()
        .trim_matches(|ch| ch == '-' || ch == '+')
        .trim()
        .to_owned()
}

fn dictionary_lookup<'a>(
    dictionary: &'a crate::model::PronunciationDictionary,
    lyric: &str,
) -> Option<&'a String> {
    dictionary
        .entries
        .get(lyric)
        .or_else(|| dictionary.entries.get(&lyric.to_lowercase()))
}

fn split_syllables(
    phones: &str,
    language: Language,
    tree: &PreparedTree,
) -> Result<Vec<Vec<String>>> {
    let tokens: Vec<String> = phones.split_whitespace().map(str::to_owned).collect();
    let mut nuclei = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let phone = tree.resolve_phone(language.id(), token)?;
        if matches!(phone.source_class, Some("vowel" | "diphthong")) {
            nuclei.push(index);
        }
    }
    let mut parts = Vec::new();
    let mut start = 0;
    for &end in nuclei.iter().take(nuclei.len().saturating_sub(1)) {
        parts.push(tokens[start..=end].to_vec());
        start = end + 1;
    }
    parts.push(tokens[start..].to_vec());
    Ok(parts)
}

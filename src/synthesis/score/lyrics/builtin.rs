//! 没装发音词典时的内置兜底。日语音素直接按假名／罗马音拼，英语按字母规则拼。
//! 只保证「能唱出来」，不追求原版词典的准确度：装了词典就不会走这里。

use super::dictionary::{Phones, unknown};
use crate::{model::Language, synthesis::voice::Result};

pub(super) enum Builtin {
    Japanese,
    English,
}

impl Builtin {
    pub(super) fn for_language(language: Language) -> Option<Self> {
        match language {
            Language::Japanese => Some(Self::Japanese),
            Language::English => Some(Self::English),
            _ => None,
        }
    }

    pub(super) fn resolve(&self, lyrics: &str) -> Result<Vec<Phones>> {
        let result = match self {
            Self::Japanese => japanese(lyrics)?,
            Self::English => english(lyrics)?,
        };
        if result.is_empty() {
            return Err(unknown(lyrics));
        }
        Ok(result)
    }

    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Japanese => "内置罗马音表",
            Self::English => "内置英文字母规则",
        }
    }
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|ch: char| ch.is_whitespace() || ch == '\'' || ch == '’')
        .filter(|token| !token.is_empty())
}

// ── 日语 ────────────────────────────────────────────────────────────────

fn japanese(lyrics: &str) -> Result<Vec<Phones>> {
    let mut output = Vec::new();
    for token in tokens(lyrics) {
        let romaji = kana_to_romaji(token)?;
        output.extend(romaji_syllables(&romaji, token)?);
    }
    Ok(output)
}

fn normalize_kana(ch: char) -> char {
    match ch as u32 {
        0x30a1..=0x30f6 => char::from_u32(ch as u32 - 0x60).unwrap_or(ch),
        0x30fc => 'ー',
        _ => ch,
    }
}

fn pair_romaji(pair: &str) -> Option<&'static str> {
    Some(match pair {
        "きゃ" => "kya", "きゅ" => "kyu", "きょ" => "kyo",
        "ぎゃ" => "gya", "ぎゅ" => "gyu", "ぎょ" => "gyo",
        "しゃ" => "sha", "しゅ" => "shu", "しょ" => "sho", "しぇ" => "she",
        "じゃ" => "ja", "じゅ" => "ju", "じょ" => "jo", "じぇ" => "je",
        "ちゃ" => "cha", "ちゅ" => "chu", "ちょ" => "cho", "ちぇ" => "che",
        "ぢゃ" => "ja", "ぢゅ" => "ju", "ぢょ" => "jo",
        "にゃ" => "nya", "にゅ" => "nyu", "にょ" => "nyo",
        "ひゃ" => "hya", "ひゅ" => "hyu", "ひょ" => "hyo",
        "びゃ" => "bya", "びゅ" => "byu", "びょ" => "byo",
        "ぴゃ" => "pya", "ぴゅ" => "pyu", "ぴょ" => "pyo",
        "みゃ" => "mya", "みゅ" => "myu", "みょ" => "myo",
        "りゃ" => "rya", "りゅ" => "ryu", "りょ" => "ryo",
        "てゃ" => "tya", "てゅ" => "tyu", "てょ" => "tyo",
        "でゃ" => "dya", "でゅ" => "dyu", "でょ" => "dyo",
        "ふぁ" => "fa", "ふぃ" => "fi", "ふぇ" => "fe", "ふぉ" => "fo", "ふゅ" => "fyu",
        "うぁ" => "wa", "うぃ" => "wi", "うぇ" => "we", "うぉ" => "wo",
        "ゔぁ" => "va", "ゔぃ" => "vi", "ゔぇ" => "ve", "ゔぉ" => "vo",
        "くぁ" => "kwa", "くぃ" => "kwi", "くぇ" => "kwe", "くぉ" => "kwo",
        "ぐぁ" => "gwa", "ぐぃ" => "gwi", "ぐぇ" => "gwe", "ぐぉ" => "gwo",
        "つぁ" => "tsa", "つぃ" => "tsi", "つぇ" => "tse", "つぉ" => "tso",
        "とぅ" => "tu", "どぅ" => "du", "てぃ" => "ti", "でぃ" => "di",
        "すぃ" => "si", "ずぃ" => "zi", "いぇ" => "ye",
        "きぇ" => "kye", "ぎぇ" => "gye", "にぇ" => "nye", "りぇ" => "rye",
        "みぇ" => "mye", "びぇ" => "bye", "ぴぇ" => "pye", "ひぇ" => "hye",
        _ => return None,
    })
}

fn single_romaji(ch: char) -> Option<&'static str> {
    Some(match ch {
        'あ' => "a", 'い' => "i", 'う' => "u", 'え' => "e", 'お' => "o",
        'ぁ' => "a", 'ぃ' => "i", 'ぅ' => "u", 'ぇ' => "e", 'ぉ' => "o",
        'か' => "ka", 'き' => "ki", 'く' => "ku", 'け' => "ke", 'こ' => "ko",
        'が' => "ga", 'ぎ' => "gi", 'ぐ' => "gu", 'げ' => "ge", 'ご' => "go",
        'さ' => "sa", 'し' => "shi", 'す' => "su", 'せ' => "se", 'そ' => "so",
        'ざ' => "za", 'じ' => "ji", 'ず' => "zu", 'ぜ' => "ze", 'ぞ' => "zo",
        'た' => "ta", 'ち' => "chi", 'つ' => "tsu", 'て' => "te", 'と' => "to",
        'だ' => "da", 'ぢ' => "ji", 'づ' => "zu", 'で' => "de", 'ど' => "do",
        'な' => "na", 'に' => "ni", 'ぬ' => "nu", 'ね' => "ne", 'の' => "no",
        'は' => "ha", 'ひ' => "hi", 'ふ' => "fu", 'へ' => "he", 'ほ' => "ho",
        'ば' => "ba", 'び' => "bi", 'ぶ' => "bu", 'べ' => "be", 'ぼ' => "bo",
        'ぱ' => "pa", 'ぴ' => "pi", 'ぷ' => "pu", 'ぺ' => "pe", 'ぽ' => "po",
        'ま' => "ma", 'み' => "mi", 'む' => "mu", 'め' => "me", 'も' => "mo",
        'や' => "ya", 'ゆ' => "yu", 'よ' => "yo",
        'ゃ' => "ya", 'ゅ' => "yu", 'ょ' => "yo",
        'ら' => "ra", 'り' => "ri", 'る' => "ru", 'れ' => "re", 'ろ' => "ro",
        'わ' => "wa", 'ゐ' => "i", 'ゑ' => "e", 'を' => "o",
        'ゔ' => "vu", 'ん' => "N",
        _ => return None,
    })
}

fn kana_to_romaji(token: &str) -> Result<String> {
    let chars: Vec<char> = token.chars().map(normalize_kana).collect();
    let mut output = String::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if index + 1 < chars.len() {
            let mut pair = String::new();
            pair.push(ch);
            pair.push(chars[index + 1]);
            if let Some(romaji) = pair_romaji(&pair) {
                output.push_str(romaji);
                index += 2;
                continue;
            }
        }
        match ch {
            'ー' => output.push('~'),
            'っ' => output.push_str("cl"),
            _ => {
                if let Some(romaji) = single_romaji(ch) {
                    output.push_str(romaji);
                } else if ch.is_ascii_alphabetic() {
                    output.push(ch.to_ascii_lowercase());
                } else {
                    // 汉字、符号之类：内置表管不了，交给上层按「词典未覆盖」跳过。
                    return Err(unknown(token));
                }
            }
        }
        index += 1;
    }
    Ok(output)
}

const ONSETS: [&str; 35] = [
    "ky", "py", "dy", "ty", "ny", "hy", "my", "gy", "by", "ry", "sh", "ch", "ts", "kw", "gw",
    "cl", "k", "g", "s", "z", "t", "d", "n", "h", "b", "p", "m", "r", "w", "y", "v", "f", "j",
    "q", "x",
];

fn vowel(ch: char) -> Option<&'static str> {
    Some(match ch {
        'a' => "a",
        'i' => "i",
        'u' => "u",
        'e' => "e",
        'o' => "o",
        _ => return None,
    })
}

fn starts_with(chars: &[char], pattern: &str) -> bool {
    let mut iter = pattern.chars();
    for &ch in chars {
        match iter.next() {
            Some(expected) if expected == ch => {}
            _ => return false,
        }
    }
    iter.next().is_none()
}

fn romaji_syllables(romaji: &str, token: &str) -> Result<Vec<Phones>> {
    let chars: Vec<char> = romaji.chars().collect();
    let mut output: Vec<Phones> = Vec::new();
    let mut last_vowel: Option<String> = None;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '~' {
            if let Some(vowel) = last_vowel.clone() {
                output.push(vec![vowel]);
                index += 1;
                continue;
            }
            return Err(unknown(token));
        }
        if ch == 'N' {
            output.push(vec!["N".to_owned()]);
            index += 1;
            continue;
        }
        if let Some(onset) = ONSETS.iter().find(|onset| starts_with(&chars[index..], onset)) {
            let end = index + onset.chars().count();
            if *onset == "cl" {
                output.push(vec!["cl".to_owned()]);
                index = end;
                continue;
            }
            let next = chars.get(end).copied();
            if *onset == "n" && next.and_then(vowel).is_none() {
                // 拨音：ん 后面不是元音
                output.push(vec!["N".to_owned()]);
                index = end;
                continue;
            }
            match next.and_then(vowel) {
                Some(vowel) => {
                    output.push(vec![(*onset).to_owned(), vowel.to_owned()]);
                    last_vowel = Some(vowel.to_owned());
                    index = end + 1;
                }
                None => return Err(unknown(token)),
            }
            continue;
        }
        match vowel(ch) {
            Some(vowel) => {
                output.push(vec![vowel.to_owned()]);
                last_vowel = Some(vowel.to_owned());
                index += 1;
            }
            None => return Err(unknown(token)),
        }
    }
    Ok(output)
}

// ── 英语 ────────────────────────────────────────────────────────────────

/// 按字母顺序优先匹配的多字母组合，输出小写 ARPAbet。
const ENGLISH_PATTERNS: [(&str, &[&str]); 42] = [
    ("tion", &["sh", "ah", "n"]),
    ("sion", &["zh", "ah", "n"]),
    ("ture", &["ch", "er"]),
    ("eigh", &["ey"]),
    ("igh", &["ay"]),
    ("ough", &["ao"]),
    ("ch", &["ch"]),
    ("sh", &["sh"]),
    ("th", &["th"]),
    ("ph", &["f"]),
    ("wh", &["w"]),
    ("ck", &["k"]),
    ("ng", &["ng"]),
    ("qu", &["k", "w"]),
    ("ee", &["iy"]),
    ("ea", &["iy"]),
    ("ie", &["iy"]),
    ("ei", &["ey"]),
    ("oo", &["uw"]),
    ("ou", &["aw"]),
    ("ow", &["ow"]),
    ("oi", &["oy"]),
    ("oy", &["oy"]),
    ("ai", &["ey"]),
    ("ay", &["ey"]),
    ("au", &["ao"]),
    ("oa", &["ow"]),
    ("ue", &["uw"]),
    ("ui", &["uw"]),
    ("ar", &["aa", "r"]),
    ("er", &["er"]),
    ("ir", &["er"]),
    ("ur", &["er"]),
    ("or", &["ao", "r"]),
    ("ce", &["s"]),
    ("ci", &["s"]),
    ("cy", &["s"]),
    ("ge", &["j"]),
    ("gi", &["j"]),
    ("gy", &["j"]),
    ("kn", &["n"]),
    ("wr", &["r"]),
];

fn english(lyrics: &str) -> Result<Vec<Phones>> {
    let mut output = Vec::new();
    for token in tokens(lyrics) {
        let phones = english_word(token)?;
        if !phones.is_empty() {
            output.push(phones);
        }
    }
    Ok(output)
}

fn english_word(token: &str) -> Result<Phones> {
    let chars: Vec<char> = token.chars().filter(char::is_ascii_alphabetic).collect::<Vec<_>>();
    if chars.is_empty() {
        return Err(unknown(token));
    }
    let chars: Vec<char> = chars.into_iter().map(|ch| ch.to_ascii_lowercase()).collect();
    let mut phones: Phones = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        // 词尾不发音的 e
        if index + 1 == chars.len() && chars[index] == 'e' && !phones.is_empty() {
            break;
        }
        let mut matched = false;
        for (pattern, mapped) in ENGLISH_PATTERNS {
            if starts_with(&chars[index..], pattern) {
                phones.extend(mapped.iter().map(|phone| (*phone).to_owned()));
                index += pattern.chars().count();
                matched = true;
                break;
            }
        }
        if matched {
            continue;
        }
        match chars[index] {
            'a' => phones.push("ae".to_owned()),
            'e' => phones.push("eh".to_owned()),
            'i' => phones.push("ih".to_owned()),
            'o' => phones.push("aa".to_owned()),
            'u' => phones.push("ah".to_owned()),
            'y' if phones.is_empty() => phones.push("y".to_owned()),
            'y' => phones.push("iy".to_owned()),
            'b' => phones.push("b".to_owned()),
            'c' => phones.push("k".to_owned()),
            'd' => phones.push("d".to_owned()),
            'f' => phones.push("f".to_owned()),
            'g' => phones.push("g".to_owned()),
            'h' => phones.push("hh".to_owned()),
            'j' => phones.push("j".to_owned()),
            'k' => phones.push("k".to_owned()),
            'l' => phones.push("l".to_owned()),
            'm' => phones.push("m".to_owned()),
            'n' => phones.push("n".to_owned()),
            'p' => phones.push("p".to_owned()),
            'q' => phones.push("k".to_owned()),
            'r' => phones.push("r".to_owned()),
            's' => phones.push("s".to_owned()),
            't' => phones.push("t".to_owned()),
            'v' => phones.push("v".to_owned()),
            'w' => phones.push("w".to_owned()),
            'x' => {
                phones.push("k".to_owned());
                phones.push("s".to_owned());
            }
            'z' => phones.push("z".to_owned()),
            _ => return Err(unknown(token)),
        }
        index += 1;
    }
    if phones.is_empty() {
        return Err(unknown(token));
    }
    Ok(phones)
}
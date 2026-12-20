mod builtin;
mod dictionary;
mod japanese;
mod mandarin;
pub(crate) mod resources;

use crate::{
    model::Language,
    synthesis::{
        plan::{NoteInput, OwnerInput},
        voice::{Result, VoiceError},
    },
};
use dictionary::Dictionary;
use mandarin::MandarinLexicon;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// 词典装不上时只在日志里说一次，说清用的是什么兜底、哪些歌词会遇到限制。
fn note_fallback(language: Language, label: &str, error: &VoiceError) {
    let message = match language {
        Language::Japanese => format!(
            "{}词典不可用（{error}），改用{label}：假名和罗马音能唱，汉字歌词会跳过",
            language.label()
        ),
        _ => format!("{}词典不可用（{error}），改用{label}", language.label()),
    };
    #[cfg(target_os = "android")]
    crate::android_entry::log(message);
    #[cfg(not(target_os = "android"))]
    eprintln!("{message}");
}

/// 词典里没有这条歌词（不是声库损坏或文件读不出来），调用方可以把这个音符
/// 当静音跳过，而不是让整首歌合成失败。
pub(super) fn missing_lyric(error: &VoiceError) -> bool {
    error.to_string().starts_with(dictionary::MISSING_LYRIC)
}

/// Immutable resource dictionaries are loaded on first use of a language, not
/// on each edit and not all at application startup. They never cache rendered audio.
pub struct LyricFrontend {
    directory: PathBuf,
    default_language: Language,
    /// 声库声明的语言（用于显式语言选择与 languageOverride 校验）。
    supported: HashSet<Language>,
    /// 六种语言的词典都按需懒加载：声库语言读不出歌词时（例如中文声库唱
    /// 日文假名），可按歌词文字所属语言自动兜底。
    dictionaries: HashMap<Language, OnceLock<Result<Lexicon>>>,
}

enum Lexicon {
    Mandarin(MandarinLexicon),
    Japanese(japanese::Japanese),
    Dictionary(Dictionary),
    Builtin(builtin::Builtin),
}

impl LyricFrontend {
    pub fn new(
        directory: impl AsRef<Path>,
        default_language: &str,
        supported: &[String],
    ) -> Result<Self> {
        let parse = |id: &str| {
            Language::parse(id).ok_or_else(|| VoiceError::new(format!("无法识别声库语言：{id}")))
        };
        let default_language = parse(default_language)?;
        let mut declared = supported
            .iter()
            .map(|id| parse(id))
            .collect::<Result<Vec<_>>>()?;
        declared.push(default_language);
        let supported: HashSet<Language> = declared.into_iter().collect();
        let dictionaries = Language::ALL
            .into_iter()
            .map(|language| (language, OnceLock::new()))
            .collect::<HashMap<_, _>>();
        Ok(Self {
            directory: directory.as_ref().to_owned(),
            default_language,
            supported,
            dictionaries,
        })
    }

    pub(super) fn language(&self, input: &OwnerInput) -> Result<Language> {
        let language = super::options::language(input, self.default_language)?;
        if !self.supported.contains(&language) {
            return Err(VoiceError::new(format!(
                "当前声库不支持{}",
                language.label()
            )));
        }
        Ok(language)
    }

    pub(super) fn note_language(&self, note: &NoteInput, inherited: Language) -> Result<Language> {
        let language = super::options::note_language(note, inherited)?;
        if !self.supported.contains(&language) {
            return Err(VoiceError::new(format!(
                "当前声库不支持{}",
                language.label()
            )));
        }
        Ok(language)
    }

    /// 按声库声明的语言解析；未声明的语言报「当前声库不支持」。
    pub(super) fn resolve(&self, language: Language, lyrics: &str) -> Result<Vec<Vec<String>>> {
        if !self.supported.contains(&language) {
            return Err(VoiceError::new(format!(
                "当前声库不支持{}",
                language.label()
            )));
        }
        self.resolve_in(language, lyrics)
    }

    /// 跨语言兜底解析：不受声库声明语言限制（例如中文声库遇到日文假名时
    /// 用日文词典/假名表读音），音素表仍按声库自带的音素集合校验。
    pub(super) fn resolve_cross(&self, language: Language, lyrics: &str) -> Result<Vec<Vec<String>>> {
        self.resolve_in(language, lyrics)
    }

    fn resolve_in(&self, language: Language, lyrics: &str) -> Result<Vec<Vec<String>>> {
        let dictionary = self
            .dictionaries
            .get(&language)
            .ok_or_else(|| VoiceError::new(format!("当前声库不支持{}", language.label())))?
            .get_or_init(|| {
                let loaded = match language {
                    Language::Mandarin => MandarinLexicon::load(&self.directory).map(Lexicon::Mandarin),
                    Language::Japanese => {
                        japanese::Japanese::load(&self.directory).map(Lexicon::Japanese)
                    }
                    _ => Dictionary::load(&self.directory, language).map(Lexicon::Dictionary),
                };
                // 没装词典时不让整首歌停摆：日语走内置假名/罗马音表，英语走字母规则。
                loaded.or_else(|error| match builtin::Builtin::for_language(language) {
                    Some(builtin) => {
                        note_fallback(language, builtin.label(), &error);
                        Ok(Lexicon::Builtin(builtin))
                    }
                    None => Err(error),
                })
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let result = match dictionary {
            Lexicon::Mandarin(dictionary) => dictionary.resolve(lyrics),
            Lexicon::Japanese(dictionary) => dictionary.resolve(lyrics),
            Lexicon::Dictionary(dictionary) => dictionary.resolve(lyrics),
            Lexicon::Builtin(dictionary) => dictionary.resolve(lyrics),
        }?;
        if result.is_empty() || result.iter().any(Vec::is_empty) {
            return Err(dictionary::unknown(lyrics));
        }
        Ok(result)
    }
}

//! Stored phone vocabulary and explicit language-to-unified lookup.
//!
//! The third array maps local symbols to unified symbols. In `multiphone` it
//! includes an extra terminal empty string, which is retained without indexing it.

use serde::Serialize;

use super::{Result, VoiceError, array, range, sum, u32_at};

pub const PHONE_SET_TYPE_ID: [u8; 16] = [
    0x4f, 0x0a, 0xa7, 0x7c, 0x74, 0xf4, 0xea, 0x4f, 0x14, 0x5d, 0xf4, 0x36, 0xab, 0xa8, 0xcb, 0x04,
];

/// Four stored string arrays, in their original order. No normalization is done.
#[derive(Clone, Debug, Serialize)]
pub struct PhoneSet {
    pub name: String,
    pub symbols: Vec<String>,
    pub classes_by_symbol: Vec<String>,
    pub mapped_symbols: Vec<String>,
    pub classes: Vec<String>,
}

/// Exact token lookup within a stored table, not a prepared neural feature.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct PhoneLookup<'a> {
    pub stored_index: usize,
    pub symbol: &'a str,
    pub class_index: usize,
    pub class: &'a str,
    pub mapped_symbol: Option<&'a str>,
}

/// The two categorical indexes consumed by the duration frontend.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ResolvedPhone<'a> {
    pub language_index: usize,
    pub selected_phone_set: &'a str,
    pub local_stored_index: Option<usize>,
    /// Class from the selected language table, before unified-symbol mapping.
    /// None when the symbol is absent from the selected table.
    pub source_class: Option<&'a str>,
    pub unified_phone_index: usize,
    pub unified_symbol: &'a str,
    pub used_silence_fallback: bool,
}

/// 同一个音素在旧版词典与新版声库表里的两种写法。
fn alias(token: &str) -> Option<std::borrow::Cow<'_, str>> {
    use std::borrow::Cow;
    match token.strip_prefix(':') {
        Some(rest) if !rest.is_empty() => Some(Cow::Borrowed(rest)),
        Some(_) => None,
        None => Some(Cow::Owned(format!(":{token}"))),
    }
}

/// `languages` must keep the frontend's child order and `unified` must be its
/// separate default table. This performs no lyric splitting or pronunciation.
pub fn resolve_explicit<'a>(
    languages: &[&'a PhoneSet],
    unified: &'a PhoneSet,
    language_query: &str,
    token: &str,
) -> Result<ResolvedPhone<'a>> {
    let selected = (!language_query.is_empty())
        .then(|| {
            languages
                .iter()
                .position(|table| table.name.contains(language_query))
        })
        .flatten();
    let source = selected.map_or(unified, |index| languages[index]);
    // 词典里的 XSAMPA 与声库表偶尔只差一个前导冒号（普通话 ng 写作 `:N` 或 `N`，
    // 鼻化元音 `:n` 与 `n` 同理）。查不到时按别名再试一次，避免整条音轨因为
    // 一个字母表差异失败、或者整个音节被当成静音吞掉。
    let local = source
        .lookup(token)
        .or_else(|| alias(token).and_then(|alternative| source.lookup(alternative.as_ref())));
    // The local mapper passes an unknown token through unchanged.
    let mapped = local.and_then(|phone| phone.mapped_symbol).unwrap_or(token);
    let found = unified.lookup(mapped);
    let output = found.or_else(|| unified.lookup("sil")).ok_or_else(|| {
        VoiceError::new("Unified phone table has neither the mapped symbol nor sil")
    })?;
    Ok(ResolvedPhone {
        language_index: selected.unwrap_or(0),
        selected_phone_set: &source.name,
        local_stored_index: local.map(|phone| phone.stored_index),
        source_class: local.map(|phone| phone.class),
        unified_phone_index: output.stored_index,
        unified_symbol: output.symbol,
        used_silence_fallback: found.is_none(),
    })
}

impl PhoneSet {
    /// Parse the complete resource, including its 16-byte type prefix.
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        if array::<16>(bytes, 0)? != PHONE_SET_TYPE_ID {
            return Err(VoiceError::new("Resource is not a phone set"));
        }
        let mut reader = Reader { bytes, offset: 16 };
        let name = reader.string()?;
        let symbols = reader.strings()?;
        let classes_by_symbol = reader.strings()?;
        let mapped_symbols = reader.strings()?;
        let classes = reader.strings()?;
        if reader.offset != bytes.len() {
            return Err(VoiceError::new("Phone set has trailing bytes"));
        }
        if name.is_empty() || symbols.is_empty() || classes.is_empty() {
            return Err(VoiceError::new(
                "Phone set name and vocabulary must be nonempty",
            ));
        }
        if symbols.len() != classes_by_symbol.len() {
            return Err(VoiceError::new(
                "Phone set class count differs from symbol count",
            ));
        }
        validate_unique(&symbols, "symbols")?;
        validate_unique(&classes, "classes")?;
        if classes_by_symbol
            .iter()
            .any(|class| !classes.contains(class))
        {
            return Err(VoiceError::new("Phone set references an absent class"));
        }
        if mapped_symbols.len() < symbols.len() {
            return Err(VoiceError::new("Phone set is missing mapped symbols"));
        }
        // Do not impose equal length on mapped_symbols: the shared multiphone
        // table stores 111 symbols and 112 entries in this array.
        Ok(Self {
            name,
            symbols,
            classes_by_symbol,
            mapped_symbols,
            classes,
        })
    }

    pub fn lookup(&self, token: &str) -> Option<PhoneLookup<'_>> {
        let index = self.symbols.iter().position(|symbol| symbol == token)?;
        let class = self.classes_by_symbol.get(index)?;
        Some(PhoneLookup {
            stored_index: index,
            symbol: &self.symbols[index],
            class_index: self.classes.iter().position(|value| value == class)?,
            class,
            mapped_symbol: self.mapped_symbols.get(index).map(String::as_str),
        })
    }
}

fn validate_unique(values: &[String], field: &str) -> Result<()> {
    for (index, value) in values.iter().enumerate() {
        if value.is_empty() || values[..index].contains(value) {
            return Err(VoiceError::new(format!(
                "Phone set {field} contain an empty or duplicate entry"
            )));
        }
    }
    Ok(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl Reader<'_> {
    fn count(&mut self) -> Result<usize> {
        let value = u32_at(self.bytes, self.offset)? as usize;
        self.offset = sum(self.offset, 4)?;
        Ok(value)
    }

    fn string(&mut self) -> Result<String> {
        let length = self.count()?;
        let bounds = range(self.offset, length, self.bytes.len())?;
        let value = std::str::from_utf8(&self.bytes[bounds.clone()])
            .map_err(|_| VoiceError::new("Phone set contains invalid UTF-8"))?;
        self.offset = bounds.end;
        Ok(value.to_owned())
    }

    fn strings(&mut self) -> Result<Vec<String>> {
        let count = self.count()?;
        if count > (self.bytes.len() - self.offset) / 4 {
            return Err(VoiceError::new(
                "Phone set string count exceeds remaining bytes",
            ));
        }
        // Read each bounded string before growing, not from an unchecked count.
        let mut values = Vec::new();
        for _ in 0..count {
            values.push(self.string()?);
        }
        Ok(values)
    }
}

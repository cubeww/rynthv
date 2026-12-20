use super::{PreparedModule, PreparedTree};
use crate::synthesis::voice::{ResolvedPhone, Result, VoiceError};

impl PreparedTree {
    /// 声库是否自带该语言的独立音素表（`multiphone` 只是兜底总表，不算）。
    /// 跨语言读音兜底前用它确认音素表真的存在，避免整条歌词被替换成静音。
    pub fn supports_language(&self, query: &str) -> bool {
        self.nodes.iter().any(|node| match &node.module {
            PreparedModule::PhoneSet(table) => {
                table.name != "multiphone" && table.name.contains(query)
            }
            _ => false,
        })
    }

    /// Keep the language table child order, separate from the unified
    /// table. Configuration's supported-language display order is not this order.
    pub fn resolve_phone(&self, language: &str, token: &str) -> Result<ResolvedPhone<'_>> {
        let tables: Vec<_> = self
            .nodes
            .iter()
            .filter_map(|node| match &node.module {
                PreparedModule::PhoneSet(table) => Some(table),
                _ => None,
            })
            .collect();
        let mut unified = tables.iter().filter(|table| table.name == "multiphone");
        let unified_table = *unified
            .next()
            .ok_or_else(|| VoiceError::new("Model has no unified phone table"))?;
        if unified.next().is_some() {
            return Err(VoiceError::new(
                "Model has multiple unified phone tables; routing is unresolved",
            ));
        }
        let languages: Vec<_> = tables
            .into_iter()
            .filter(|table| table.name != "multiphone")
            .collect();
        let resolved =
            crate::synthesis::voice::resolve_explicit(&languages, unified_table, language, token)?;
        if resolved.used_silence_fallback {
            report_unknown(language, token, resolved.selected_phone_set);
        }
        Ok(resolved)
    }
}

/// 声库表里没有这个音素时会按静音处理，声音直接消失。这类问题只看歌听不出来，
/// 所以把出现过的符号记进日志（每种语言最多几条），便于定位词典字母表不匹配。
fn report_unknown(language: &str, token: &str, phone_set: &str) {
    use std::{collections::HashSet, sync::Mutex};
    static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let mut guard = match SEEN.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let seen = guard.get_or_insert_with(HashSet::new);
    let key = format!("{language}/{token}");
    if !seen.insert(key) || seen.len() > 12 {
        return;
    }
    crate::diagnostics::note(&format!(
        "音素：{token} 不在声库的{phone_set}表里，按静音处理（语言 {language}）"
    ));
}

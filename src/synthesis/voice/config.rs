use std::collections::BTreeMap;

use serde::Serialize;

use super::{Result, VoiceError, VoiceFamily, archive::ResourceId};

pub(super) const CONFIGURATION_ID: ResourceId = ResourceId([
    0x21, 0x19, 0x4a, 0xe9, 0x56, 0x77, 0x3e, 0x78, 0x8d, 0x0e, 0x8c, 0xe2, 0xd3, 0x26, 0xbc, 0x44,
]);

#[derive(Serialize)]
pub struct VoiceConfiguration {
    pub family: VoiceFamily,
    pub model_version: u8,
    pub f0_enhancement: Option<f32>,
    /// 转换来的 SV2 声库用「兼容音色」契约（固定采样控制值），
    /// 原生 SV1 声库用 native 契约。由 NOFS 里的 `.contract compatible` 指定。
    pub compatible: bool,
    pub name: String,
    pub version: String,
    pub vendor: String,
    pub default_language: String,
    pub supported_languages: Vec<String>,
    pub styles: Vec<String>,
    /// 新版 R3 声库的扩展唱法参数（每唱法的音高/音色缩放与增益等）。
    #[serde(skip)]
    pub(crate) r3: super::r3_config::Settings,
    pub additional_fields: usize,
    pub parser_scope: &'static str,
    #[serde(skip)]
    _uninterpreted: BTreeMap<String, String>,
}

impl VoiceConfiguration {
    /// 从外部描述（Flat 的 info.nofs）直接构造一份配置。
    pub(super) fn materialized(
        family: VoiceFamily,
        name: String,
        version: String,
        vendor: String,
        default_language: String,
        supported_languages: Vec<String>,
        f0_enhancement: Option<f32>,
        styles: Vec<String>,
    ) -> Self {
        Self {
            family,
            model_version: family.model_version(),
            f0_enhancement,
            compatible: false,
            name,
            version,
            vendor,
            default_language,
            supported_languages,
            styles,
            r3: Default::default(),
            additional_fields: 0,
            parser_scope: "Flat voice manifest",
            _uninterpreted: BTreeMap::new(),
        }
    }

    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| VoiceError::new("Voice configuration is not UTF-8"))?;
        let mut fields = BTreeMap::new();
        // Both model generations use `key value\n`. Values are kept literally;
        // reject duplicate keys so configuration values remain unambiguous.
        for line in text.lines() {
            // 新版 R3 声库可能把 style_config 声明成空值（末尾只有空格），
            // 这在官方配置里合法，不能按缺值拒绝。
            let (key, value) = line
                .split_once(' ')
                .filter(|(key, value)| !key.is_empty() && (!value.is_empty() || *key == "style_config"))
                .ok_or_else(|| VoiceError::new("Unsupported voice configuration line grammar"))?;
            if fields.insert(key.to_owned(), value.to_owned()).is_some() {
                return Err(VoiceError::new(
                    "Duplicate voice configuration field is unsupported",
                ));
            }
        }
        let model_version = match fields.remove("model-version").as_deref() {
            None | Some("1") => 1,
            Some("2") => 2,
            _ => return Err(VoiceError::new("Unsupported voice model-version")),
        };
        let name = take(&mut fields, "name")?;
        let version = take(&mut fields, "version")?;
        let vendor = take(&mut fields, "vendor")?;
        let default_language = take(&mut fields, "default_language")?;
        let supported_languages = take(&mut fields, "supported_languages")?
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        // 新版 SV2 声库（例如 v201）可能完全不声明 style_config；
        // 缺省视为「没有唱法」，不能当成配置损坏。
        let mut styles = match fields.remove("style_config") {
            Some(text) if model_version == 2 && text.is_empty() => Vec::new(),
            Some(text) => text.split(',').map(str::to_owned).collect::<Vec<_>>(),
            None => Vec::new(),
        };
        if !supported_languages.contains(&default_language) || styles.iter().any(String::is_empty) {
            return Err(VoiceError::new("Invalid voice language or style metadata"));
        }
        // R3（SV2 2.3.x 新声库）的唱法声明形如
        // `Soft:name=Air:scale_f0=0.5:gain=-3`，需要解析成显示名和参数。
        let mut r3 = super::r3_config::Settings::default();
        if model_version == 2 {
            r3 = super::r3_config::Settings::parse(&fields)?;
            r3.parse_modes(&mut styles)?;
        } else if styles.iter().any(|style| style.contains('=')) {
            return Err(VoiceError::new(
                "Extended voice style configuration grammar is not implemented",
            ));
        }
        if model_version == 2
            && styles
                .iter()
                .enumerate()
                .any(|(index, name)| styles[..index].contains(name))
        {
            return Err(VoiceError::new("Duplicate declared vocal-mode name"));
        }
        Ok(Self {
            family: if model_version == 1 {
                VoiceFamily::Sv2Compatible
            } else {
                VoiceFamily::Sv2
            },
            model_version,
            f0_enhancement: None,
            compatible: false,
            name,
            version,
            vendor,
            default_language,
            supported_languages,
            styles,
            r3,
            additional_fields: fields.len(),
            parser_scope: "model-version 1/2 key-space-value grammar with R3 vocal-mode overrides",
            _uninterpreted: fields,
        })
    }

    pub(super) fn from_nofs(mut fields: BTreeMap<String, String>) -> Result<Self> {
        if take(&mut fields, ".type")? != "mu" {
            return Err(VoiceError::new(
                "暂不支持该 SV1 声库类型，仅支持 DDS AI 声库",
            ));
        }
        if take(&mut fields, "f0model-configs")? != "_ _ _ _ _ _ _ _" {
            return Err(VoiceError::new("暂不支持该 SV1 声库的自定义 F0 模型配置"));
        }
        let name = take(&mut fields, ".name")?;
        let version = take(&mut fields, ".version")?;
        let vendor = take(&mut fields, ".vendor")?;
        let default_language = take(&mut fields, ".language")?;
        let supported_languages = match fields.remove(".multi") {
            Some(value) => value.split_whitespace().map(str::to_owned).collect(),
            None => vec![default_language.clone()],
        };
        let styles = fields
            .remove(".timbre_styles")
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let compatible = fields
            .remove(".contract")
            .is_some_and(|value| value.eq_ignore_ascii_case("compatible"));
        let f0_enhancement = fields
            .remove(".feature_f0_enhancement")
            .map(|value| {
                if value.is_empty() {
                    Ok(1.0)
                } else {
                    value
                        .parse::<f32>()
                        .map_err(|_| VoiceError::new("SV1 F0 enhancement is invalid"))
                }
            })
            .transpose()?;
        if name.is_empty()
            || vendor.is_empty()
            || version.parse::<u32>().is_err()
            || !supported_languages.contains(&default_language)
            || f0_enhancement.is_some_and(|value| !value.is_finite() || value < 0.0)
        {
            return Err(VoiceError::new("SV1 voice configuration is invalid"));
        }
        Ok(Self {
            family: VoiceFamily::Sv1,
            model_version: 1,
            f0_enhancement,
            compatible,
            name,
            version,
            vendor,
            default_language,
            supported_languages,
            styles,
            r3: Default::default(),
            additional_fields: fields.len(),
            parser_scope: "SV1 AI NOFS public metadata; DDS model family",
            _uninterpreted: fields,
        })
    }
}

fn take(fields: &mut BTreeMap<String, String>, key: &str) -> Result<String> {
    fields
        .remove(key)
        .ok_or_else(|| VoiceError::new(format!("Missing voice configuration field: {key}")))
}

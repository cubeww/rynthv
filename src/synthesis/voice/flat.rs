//! R2 AI Flat 声库：`info.nofs` 是 JSON 描述，四个模型是各自独立的 DNNI 文件。
//!
//! 这种包在结构上就是 SV1 AI（R2 AI）的模型拆开放：时长 / F0 / 音色 / 声码器
//! 四个内联模型树，所以直接交给现成的 SV1 阶段执行，不需要新引擎。
//!
//! 只接受明文描述文件与明文/本工程已支持的容器；加密包（SVDB）不做解密。

use super::{
    PreparedTree, PreparedVoice, Result, VoiceError, VoiceFamily,
    archive::Archive,
    config::VoiceConfiguration,
    embedded::{self, types},
    format::FormatContext,
    preparation::{PreparedFile, PreparedModel},
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Flat 声库目录里的描述文件名。
pub(super) const MANIFEST_NAME: &str = "info.nofs";

const LANGUAGE: &str = "japanese";
const LANGUAGES: [&str; 5] = ["japanese", "english", "mandarin", "cantonese", "spanish"];

const ACOUSTIC_MODEL: &str = "2c233d8e9b19f1f4dc0276ba3a5542c1";
const VOCODER_MODEL: &str = "35222088c37134c7629d6873c0386d8d";
const DURATION_MODEL: &str = "7b0ea690ada94b4484b50d9d64a21cae";
const F0_MODEL: &str = "dcee89442f69984189a5b2aedbf9f090";

/// 描述文件没写时长 / 音高条件向量时用的默认值（取自上游 Flat 钩子）。
const PITCH_VECTOR: &str = concat!(
    "122401BE77023FBE2077153E85489FBDD27D26BDBF8399BDF55A363E1E2AC4BC6EEC0E3D04F9F23DC2963FBDD4FB863D",
    "2B8D2B3EE14D6B3C4FF08FBC22F78ABDD477A13DCB32363D182E513EBC05E63DD0D5B93E701602BE1B14243E948C283D",
    "F1FF683E56DCC73CE607D03CDA146D3D104A46BCA012233D9936AC3D6FE4FBBB",
);
const DURATION_VECTOR: &str = concat!(
    "4F0C0CBBCEB7813DC2954CBD434BC9BC8BB9863CA9FED4BC614C543B424AA73C17E8A03BDF6FD13CC0F3CD3CA7982F3B",
    "08BCF93CEEECE43CD2032F3DF5D7213C213AF13C0547C8BD884011BB61DD273DEEA4D7BC13D1D4BC7C7D2BBC6EF15F3C",
    "EC85CA3CF60BBD3CECF3FC3CC799C2BD325918BD2800F33CA386593BBE3908BC99F80BBD544C6CBD80B054BDBC18E1BB",
    "74A3D5BCC82E69BC1714543D0BC9EF39710383BC5F442F3DCA751D3DD8128C3B7E70623CFE1A85BBB02DA23CE50076BD",
    "EC3A433D281EC93C7BD29ABA7FFEC6BBBCA80B3C01F8413BF8C72ABC19E2C13C0F91BD3CD4DDE33CE01D3ABDE3DDC83D",
    "6485C33BF2BAE43C542A0DBC3FF6C83C952304BD3E3E31BD1BBE7BBCA76FE1BC043A09BE915FB83D5D949ABD794EFC3C",
    "497B573C89E8143C12F9D33C7346E5BCE1C7153D516FF6BBA79363BD52EE3CBDCBD344BCFE2BA13CCE3D2F39FB43BABC",
    "BF2570BCFB0D013E52DC2A3C1CCFD63A82A4AB3D44C465BC756D3E3CBE8DF03C2151CABBDEA9E63C43E2CC3BDA4CA73B",
    "1A6F08BBD7AE42BD35387EBD5D0B1CBC1EB68E3C2C58C2BD4242F5BCEA13043C82F429BCD322FF3C3AFA4ABD0E5F57BD",
    "87057F3BB373B93D9D43593C0214A7BCC4AB9FBD55D1EB3B88FC3DBC4BD07DBC689CBE3CDDAB3ABBC5E7053D1E5723BD",
    "8C3CE1BC61EADBBD8A50963C745B4B3DE5B3893CFC200FBCA506E53D66A79BBD",
);

fn first_bytes(path: &Path, count: usize) -> Vec<u8> {
    use std::io::Read;
    let mut bytes = Vec::new();
    if let Ok(file) = fs::File::open(path) {
        let _ = file.take(count as u64).read_to_end(&mut bytes);
    }
    bytes
}

/// 这个文件是不是 Flat 描述文件（`info.nofs` 且内容是 JSON）。
pub(super) fn is_manifest(path: &Path) -> bool {
    let named = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(MANIFEST_NAME));
    if !named || !path.is_file() {
        return false;
    }
    let bytes = first_bytes(path, 256);
    let bytes = bytes
        .strip_prefix(&[0xef, 0xbb, 0xbf])
        .unwrap_or(&bytes);
    bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{')
}

pub(super) struct Manifest {
    json: Value,
    path: PathBuf,
}

impl Manifest {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let bytes = fs::read(path)?;
        if bytes.get(192..196) == Some(b"SVDB") {
            return Err(VoiceError::new(
                "这是加密的 SVDB Flat 声库描述文件，需要先转换成明文描述才能在本机读取",
            ));
        }
        let bytes = bytes
            .strip_prefix(&[0xef, 0xbb, 0xbf])
            .unwrap_or(&bytes);
        let json: Value = serde_json::from_slice(bytes)
            .map_err(|error| VoiceError::new(format!("Flat 描述文件不是合法 JSON：{error}")))?;
        if json.get("enable").and_then(Value::as_bool) == Some(false) {
            return Err(VoiceError::new("该 Flat 声库在描述文件里被禁用"));
        }
        Ok(Self {
            json,
            path: path.to_owned(),
        })
    }

    fn text(&self, keys: &[&str]) -> Option<String> {
        keys.iter()
            .find_map(|key| self.json.get(*key).and_then(Value::as_str))
            .map(str::to_owned)
    }

    fn normalize(text: &str) -> String {
        match text.to_ascii_lowercase().as_str() {
            "ja" | "jp" => "japanese",
            "zh" | "cn" => "mandarin",
            "en" => "english",
            "ko" | "kr" => "korean",
            "yue" => "cantonese",
            "es" => "spanish",
            _ => text,
        }
        .to_owned()
    }

    fn directory(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    fn name(&self) -> String {
        self.text(&["name"])
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| {
                self.directory()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Flat 声库".to_owned())
            })
    }

    fn version(&self) -> String {
        self.text(&["version"])
            .filter(|version| !version.trim().is_empty())
            .unwrap_or_else(|| "0".to_owned())
    }

    fn vendor(&self) -> String {
        self.text(&["vendor"]).unwrap_or_default()
    }

    fn language(&self) -> String {
        self.text(&["language"])
            .map(|language| Self::normalize(&language))
            .unwrap_or_else(|| LANGUAGE.to_owned())
    }

    fn languages(&self) -> Vec<String> {
        let default = self.language();
        match self.json.get("support_languages") {
            None => LANGUAGES.iter().map(|value| (*value).to_owned()).collect(),
            Some(Value::Array(rows)) => {
                let mut languages = rows
                    .iter()
                    .filter_map(Value::as_str)
                    .map(Self::normalize)
                    .collect::<Vec<_>>();
                if languages.is_empty() {
                    languages.push(default.clone());
                }
                if !languages.contains(&default) {
                    languages.push(default);
                }
                languages
            }
            Some(_) => vec![default],
        }
    }

    fn f0_enhancement(&self) -> f32 {
        self.json
            .get("f0_enhancement")
            .and_then(Value::as_f64)
            .map(|value| value as f32)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .unwrap_or(1.0)
    }

    fn styles(&self) -> Vec<String> {
        self.json
            .get("styles")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| row.get("name").and_then(Value::as_str))
                    .filter(|name| !matches!(*name, "(base)" | "(default)"))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 某个角色对应的模型文件。找不到就是缺失，由上层报中文原因。
    pub(super) fn model(&self, role: &str) -> Result<PathBuf> {
        let (current, legacy, folders, default): (&str, &str, &[&str], &str) = match role {
            "timbre" => ("acoustic", "base_model", &["acoustic", "base"], ACOUSTIC_MODEL),
            "duration" => ("duration", "timing_model", &["duration", "timing"], DURATION_MODEL),
            "f0" => ("f0", "f0_model", &["f0"], F0_MODEL),
            "vocoder" => ("vocoder", "pitch_model", &["vocoder", "sing"], VOCODER_MODEL),
            _ => return Err(VoiceError::new("未知的 Flat 模型角色")),
        };
        let reference = self
            .text(&[current])
            .or_else(|| self.text(&[legacy]))
            .unwrap_or_else(|| default.to_owned());
        if reference.trim().is_empty() {
            return Err(VoiceError::new(format!(
                "Flat 描述文件没有选定{role}模型"
            )));
        }
        let file = if reference.to_ascii_lowercase().ends_with(".dnni") {
            reference.clone()
        } else {
            format!("{reference}.dnni")
        };
        if Path::new(&file)
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(VoiceError::new("Flat 模型路径不合法"));
        }
        let directory = self.directory();
        let bundled = directory.join("models");
        let mut choices = vec![bundled.join(&file), directory.join(&file)];
        for folder in folders {
            choices.push(bundled.join(folder).join(&file));
            choices.push(directory.join(folder).join(&file));
        }
        // 统一模型目录（本应用数据根下的 models）也找一遍。
        choices.push(crate::synthesis::duration_models::primary_directory().join(&file));
        choices
            .into_iter()
            .find(|path| path.is_file())
            .ok_or_else(|| {
                VoiceError::new(format!(
                    "Flat 声库缺少{role}模型（{file}）：把这个包自带的 models 文件夹一起复制进来"
                ))
            })
    }
}

pub(super) struct Description {
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub language: String,
    pub languages: Vec<String>,
    pub styles: Vec<String>,
    /// 缺哪个模型；空表示四个都在。
    pub missing: Vec<&'static str>,
}

/// 只读描述文件，不加载权重（列表用）。
pub(super) fn describe(path: &Path) -> Result<Description> {
    let manifest = Manifest::open(path)?;
    let mut missing = Vec::new();
    for role in ["duration", "f0", "timbre", "vocoder"] {
        if manifest.model(role).is_err() {
            missing.push(role);
        }
    }
    Ok(Description {
        name: manifest.name(),
        vendor: manifest.vendor(),
        version: manifest.version(),
        language: manifest.language(),
        languages: manifest.languages(),
        styles: manifest.styles(),
        missing,
    })
}

fn configuration(manifest: &Manifest) -> VoiceConfiguration {
    VoiceConfiguration::materialized(
        VoiceFamily::Sv1,
        manifest.name(),
        manifest.version(),
        manifest.vendor(),
        manifest.language(),
        manifest.languages(),
        Some(manifest.f0_enhancement()),
        manifest.styles(),
    )
}

/// 读一个模型文件，取出内联模型树字节。
fn payload(path: &Path) -> Result<Vec<u8>> {
    let bytes = fs::read(path)?;
    if bytes.len() >= 8 && bytes[..8] == [0xff, 0, 0xca, 0x7f, 3, 0, 0, 0] {
        let encrypted = || {
            VoiceError::new(
                "这个 Flat 模型是加密容器，本机不做解密：请先换成明文的 DNNI 模型再放进来",
            )
        };
        let archive = Archive::load(path, &FormatContext::dnni_v3()).map_err(|_| encrypted())?;
        if archive.resources.len() != 1 {
            return Err(encrypted());
        }
        return Ok(archive.read(0, None).map_err(|_| encrypted())?.into_owned());
    }
    Ok(bytes)
}

fn log(text: &str) {
    crate::android_entry::log(format!("Flat：{text}"));
}

fn hex_bytes(text: &str) -> Result<Vec<u8>> {
    if !text.len().is_multiple_of(2) || text.len() > 256 * 1024 {
        return Err(VoiceError::new("Flat 条件向量长度不合法"));
    }
    (0..text.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&text[index..index + 2], 16)
                .map_err(|_| VoiceError::new("Flat 条件向量不是十六进制"))
        })
        .collect()
}

fn vector(template: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    if template.len() < 20
        || !data.len().is_multiple_of(4)
        || !data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|chunk| f32::from_le_bytes(*chunk).is_finite())
    {
        return Err(VoiceError::new("Flat 条件向量数据无效"));
    }
    let mut bytes = template[..16].to_vec();
    bytes.extend_from_slice(&(data.len() as u32 / 4).to_le_bytes());
    bytes.extend_from_slice(data);
    Ok(bytes)
}

fn push_string(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend_from_slice(&(text.len() as u32).to_le_bytes());
    bytes.extend_from_slice(text.as_bytes());
}

/// 把条件向量写进指定张量：manifest 里给了就用它的，没给就用该代默认值。
fn set_condition(records: &mut [embedded::Record], node: usize, data: &[u8]) -> Result<()> {
    let template = records
        .get(node)
        .ok_or_else(|| VoiceError::new("Flat 条件张量缺失"))?
        .bytes
        .clone();
    records[node].bytes = vector(&template, data)?;
    Ok(())
}

/// Flat 的风格表是运行期拼出来的：中性向量 + 每个风格一行向量。
fn apply_styles(manifest: &Manifest, records: &mut Vec<embedded::Record>, root: usize) -> Result<()> {
    let Some(styles) = manifest.json.get("styles").and_then(Value::as_array) else {
        return Ok(());
    };
    let network = *records[root]
        .children
        .first()
        .ok_or_else(|| VoiceError::new("Flat 音色模型是空的"))?;
    let bank = *records[network]
        .children
        .get(1)
        .ok_or_else(|| VoiceError::new("Flat 缺少说话人向量"))?;
    let book = *records[root]
        .children
        .get(1)
        .ok_or_else(|| VoiceError::new("Flat 缺少风格表"))?;
    let list = *records[book]
        .children
        .first()
        .ok_or_else(|| VoiceError::new("Flat 缺少风格向量"))?;
    let neutral = *records[list]
        .children
        .first()
        .ok_or_else(|| VoiceError::new("Flat 缺少默认风格"))?;
    let extras = *records[book]
        .children
        .get(1)
        .ok_or_else(|| VoiceError::new("Flat 缺少风格系数"))?;
    let template = records[neutral].bytes.clone();
    let width = template.len().checked_sub(20).unwrap_or(0);
    let mut rows = Vec::new();
    let mut names = Vec::new();
    let mut coefficients = Vec::new();
    let mut default = None;
    let mut seen = std::collections::BTreeSet::new();
    for style in styles {
        let name = style
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| VoiceError::new("Flat 风格缺少名字"))?;
        if name.is_empty() || !seen.insert(name.to_owned()) {
            return Err(VoiceError::new("Flat 风格名重复或为空"));
        }
        let data = hex_bytes(
            style
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(|| VoiceError::new("Flat 风格缺少向量"))?,
        )?;
        if data.len() != width {
            return Err(VoiceError::new("Flat 风格向量宽度不一致"));
        }
        if name == "(base)" {
            records[bank].bytes = vector(&records[bank].bytes, &data)?;
            continue;
        }
        if name == "(default)" {
            default = Some(data);
            continue;
        }
        names.push(name.to_owned());
        rows.push(data);
        let extra = style
            .get("extra")
            .and_then(Value::as_str)
            .map(hex_bytes)
            .transpose()?
            .unwrap_or_else(|| 0.0f32.to_le_bytes().to_vec());
        if extra.len() != 4 {
            return Err(VoiceError::new("Flat 风格系数无效"));
        }
        coefficients.extend_from_slice(&extra);
    }
    if !seen.contains("(base)") && width > 0 {
        records[bank].bytes = vector(&records[bank].bytes, &vec![0; width])?;
    }
    let default = default.unwrap_or_else(|| vec![0; width]);
    let mut children = Vec::new();
    for data in std::iter::once(&default).chain(rows.iter()) {
        children.push(records.len());
        records.push(embedded::Record {
            bytes: vector(&template, data)?,
            children: Vec::new(),
        });
    }
    records[list].children = children;
    let mut payload = records[book].bytes[..16].to_vec();
    payload.extend_from_slice(&(names.len() as u32).to_le_bytes());
    for name in names {
        push_string(&mut payload, &name);
    }
    records[book].bytes = payload;
    records[extras].bytes = vector(&records[extras].bytes, &coefficients)?;
    Ok(())
}

/// Flat 的音素表只是占位，真正的音节表在 `phonesets/<名字>.data` 里。
fn apply_phonemes(records: &mut [embedded::Record], voice_directory: &Path) {
    let dictionaries = crate::bundled::ensure_dictionaries();
    for record in records.iter_mut() {
        if record.bytes.get(..16) != Some(super::PHONE_SET_TYPE_ID.as_slice()) {
            continue;
        }
        let Some(length) = record.bytes.get(16..20) else {
            continue;
        };
        let Ok(length) = <[u8; 4]>::try_from(length) else {
            continue;
        };
        let length = u32::from_le_bytes(length) as usize;
        let Some(name) = record.bytes.get(20..20 + length) else {
            continue;
        };
        let Ok(name) = std::str::from_utf8(name) else {
            continue;
        };
        if !name.contains("phones")
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            continue;
        }
        let file = format!("{name}.data");
        let bundled = voice_directory.join("phonesets").join(&file);
        let external = dictionaries.as_ref().map(|root| root.join(&file));
        let Some(source) = [Some(bundled), external]
            .into_iter()
            .flatten()
            .find(|path| path.is_file())
        else {
            log(&format!("Flat 音素表 {name}：没找到 {file}，沿用内嵌表"));
            continue;
        };
        let Ok(data) = fs::read(&source) else {
            continue;
        };
        let mut replacement = record.bytes[..16].to_vec();
        replacement.extend_from_slice(&data);
        const CLASSES: [&str; 13] = [
            "vowel",
            "diphthong",
            "coda",
            "stop",
            "affricate",
            "aspirate",
            "fricative",
            "nasal",
            "liquid",
            "semivowel",
            "silence",
            "breath",
            "trill",
        ];
        replacement.extend_from_slice(&(CLASSES.len() as u32).to_le_bytes());
        for class in CLASSES {
            push_string(&mut replacement, class);
        }
        if super::PhoneSet::parse(&replacement).is_ok() {
            log(&format!("Flat 音素表 {name}：已用 {} 替换", source.display()));
            record.bytes = replacement;
        } else {
            log(&format!("Flat 音素表 {name}：{} 解析失败，沿用内嵌表", source.display()));
        }
    }
}

/// 把记录按后序重排（新增的风格行会打乱原有顺序）。
fn order(records: &[embedded::Record], root: usize) -> Result<Vec<embedded::Record>> {
    fn visit(
        index: usize,
        records: &[embedded::Record],
        state: &mut std::collections::BTreeMap<usize, Option<usize>>,
        out: &mut Vec<embedded::Record>,
    ) -> Result<usize> {
        if let Some(value) = state.get(&index) {
            return value.ok_or_else(|| VoiceError::new("Flat 模型存在环"));
        }
        let record = records
            .get(index)
            .ok_or_else(|| VoiceError::new("Flat 模型的子节点不存在"))?;
        state.insert(index, None);
        let mut children = Vec::with_capacity(record.children.len());
        for child in record.children.clone() {
            children.push(visit(child, records, state, out)?);
        }
        let target = out.len();
        out.push(embedded::Record {
            bytes: record.bytes.clone(),
            children,
        });
        state.insert(index, Some(target));
        Ok(target)
    }
    let mut out = Vec::new();
    visit(root, records, &mut std::collections::BTreeMap::new(), &mut out)?;
    Ok(out)
}

/// 加载整份 Flat 声库：四个模型各自成树，合成走 SV1 阶段。
pub(super) fn load(path: &Path) -> Result<(Arc<PreparedVoice>, VoiceConfiguration)> {
    let manifest = Manifest::open(path)?;
    let voice_directory = manifest.directory().to_owned();
    let mut files = Vec::with_capacity(4);
    for (role, expected) in [
        ("duration", types::DURATION_TYPE_ID),
        ("f0", types::F0_WRAPPER_TYPE_ID),
        ("timbre", types::TIMBRE_TYPE_ID),
        ("vocoder", types::VOCODER_TYPE_ID),
    ] {
        let model = manifest.model(role)?;
        let bytes = payload(&model)?;
        let root_type = embedded::root_type(&bytes)?;
        if root_type != expected {
            return Err(VoiceError::new(format!(
                "Flat 的{role}模型结构与该角色不符（可能是别的代际模型）"
            )));
        }
        let mut records = embedded::parse_flat(&bytes)?;
        let root = records.len() - 1;
        match role {
            "duration" => {
                let node = *records[root]
                    .children
                    .get(5)
                    .ok_or_else(|| VoiceError::new("Flat 时长模型缺少条件输入"))?;
                let data = match manifest
                    .text(&["duration_style", "timing"])
                    .filter(|text| !text.is_empty())
                {
                    Some(text) => hex_bytes(&text)?,
                    None => hex_bytes(DURATION_VECTOR)?,
                };
                set_condition(&mut records, node, &data)?;
            }
            "f0" => {
                let network = *records[root]
                    .children
                    .first()
                    .ok_or_else(|| VoiceError::new("Flat 音高模型是空的"))?;
                let node = *records[network]
                    .children
                    .get(1)
                    .ok_or_else(|| VoiceError::new("Flat 音高模型缺少条件输入"))?;
                let data = match manifest
                    .text(&["f0_style", "pitch"])
                    .filter(|text| !text.is_empty())
                {
                    Some(text) => hex_bytes(&text)?,
                    None => hex_bytes(PITCH_VECTOR)?,
                };
                set_condition(&mut records, node, &data)?;
            }
            "timbre" => apply_styles(&manifest, &mut records, root)?,
            _ => {}
        }
        if role != "vocoder" {
            apply_phonemes(&mut records, &voice_directory);
        }
        let ordered = order(&records, root)?;
        let tree = PreparedTree::prepare_records(ordered)?;
        files.push(PreparedFile {
            name: model
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| role.to_owned()),
            trees: vec![PreparedModel {
                role,
                tree: Arc::new(tree),
            }],
        });
    }
    let configuration = configuration(&manifest);
    let voice = PreparedVoice::new(
        files,
        VoiceFamily::Sv1,
        configuration.f0_enhancement,
        false,
        configuration.styles.clone(),
    );
    if let Some(error) = &voice.summary().stage_preparation_error {
        return Err(VoiceError::new(error.clone()));
    }
    Ok((Arc::new(voice), configuration))
}

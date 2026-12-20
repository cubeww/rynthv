//! 单元合成（Standard）声库的识别。
//!
//! 这两类声库不是神经网络模型：R1 是 `master.s5l` + `master.s5d`，
//! R2 是 NOFS 容器里的 LCOD72 单元源。合成它们需要原版单元合成引擎
//! （R1 是一个原生渲染库，R2 需要 std-resources 里的共享 F0 模型与音素词典），
//! 安卓端不包含这些二进制资源，所以这里只负责**认出来并说清缺什么**，
//! 不让它们掉进「格式不支持 / 加载失败」的黑洞。

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use super::{Result, VoiceError, VoiceFamily};

pub(super) struct StdBank {
    pub family: VoiceFamily,
    pub name: String,
    pub vendor: String,
    pub language: String,
    pub version: String,
    pub path: PathBuf,
    /// 为什么本机不能合成。
    pub reason: String,
    /// 自检信息（配置块里读到的关键字段），只用于日志与排查。
    pub detail: String,
}

/// NOFS 成员名的 32 位键（FNV-1a，带符号字节扩展）。
fn name_key(name: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in name {
        hash = (hash ^ (*byte as i8 as i32 as u32)).wrapping_mul(0x0100_0193);
    }
    if hash == 0 { 1 } else { hash }
}

struct Metadata {
    file: File,
    length: u64,
    members: BTreeMap<u32, u64>,
}

impl Metadata {
    fn bytes(&mut self, offset: u64, count: usize) -> Result<Vec<u8>> {
        if offset > self.length || count as u64 > self.length - offset {
            return Err(VoiceError::new("NOFS 元数据越界"));
        }
        self.file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0u8; count];
        self.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn block(&mut self, offset: u64, kind: u16) -> Result<Vec<u8>> {
        let head = self.bytes(offset, 6)?;
        let size = u32::from_le_bytes(head[..4].try_into().unwrap()) as usize;
        if !(10..=1_048_576).contains(&size)
            || u16::from_le_bytes(head[4..].try_into().unwrap()) != kind
        {
            return Err(VoiceError::new("NOFS 元数据块无效"));
        }
        let bytes = self.bytes(offset, size)?;
        if u32::from_le_bytes(bytes[size - 4..].try_into().unwrap()) as usize != size {
            return Err(VoiceError::new("NOFS 元数据块尾部不一致"));
        }
        Ok(bytes)
    }

    fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let length = file.metadata()?.len();
        if !(16..=512 * 1024 * 1024).contains(&length) {
            return Err(VoiceError::new("NOFS 文件大小不受支持"));
        }
        let mut this = Self {
            file,
            length,
            members: BTreeMap::new(),
        };
        let head = this.bytes(0, 16)?;
        if u32::from_le_bytes(head[..4].try_into().unwrap()) != 0xf580 {
            return Err(VoiceError::new("NOFS 头无效"));
        }
        let version = u32::from_le_bytes(head[4..8].try_into().unwrap());
        if !(1..=0x13).contains(&version) {
            return Err(VoiceError::new("NOFS 版本不受支持"));
        }
        let extent = u64::from_le_bytes(head[8..16].try_into().unwrap());
        if extent != 0 && extent != length {
            return Err(VoiceError::new("NOFS 声明长度与实际不符"));
        }
        let mut offset = 16u64;
        let mut visited = std::collections::HashSet::new();
        for chain in 0..64 {
            if !visited.insert(offset) {
                return Err(VoiceError::new("NOFS 元数据索引成环"));
            }
            let block = this.block(offset, if chain == 0 { 0x1000 } else { 0x2000 })?;
            if block.len() < 18 {
                return Err(VoiceError::new("NOFS 元数据索引被截断"));
            }
            let end = block.len() - 12;
            let mut cursor = 6;
            while cursor + 12 <= end {
                let key = u32::from_le_bytes(block[cursor..cursor + 4].try_into().unwrap());
                let target =
                    u64::from_le_bytes(block[cursor + 4..cursor + 12].try_into().unwrap());
                if target != 0 {
                    if !(16..length).contains(&target) {
                        return Err(VoiceError::new("NOFS 成员偏移无效"));
                    }
                    this.members.insert(key, target);
                }
                cursor += 12;
            }
            offset = u64::from_le_bytes(block[end..end + 8].try_into().unwrap());
            if offset == 0 {
                return Ok(this);
            }
        }
        Err(VoiceError::new("NOFS 元数据索引块过多"))
    }

    fn member(&mut self, name: &[u8]) -> Result<Option<Vec<u8>>> {
        let Some(&offset) = self.members.get(&name_key(name)) else {
            return Ok(None);
        };
        let block = self.block(offset, 1)?;
        let body = &block[6..block.len() - 4];
        let mut cursor = 0usize;
        let name_length = u16::from_le_bytes(
            body.get(..2)
                .ok_or_else(|| VoiceError::new("NOFS 成员名被截断"))?
                .try_into()
                .unwrap(),
        ) as usize;
        cursor += 2;
        let stored = body
            .get(cursor..cursor + name_length)
            .ok_or_else(|| VoiceError::new("NOFS 成员名被截断"))?;
        if stored != name {
            return Err(VoiceError::new("NOFS 成员名与索引不一致"));
        }
        cursor += name_length;
        let count = u32::from_le_bytes(
            body.get(cursor..cursor + 4)
                .ok_or_else(|| VoiceError::new("NOFS 成员长度被截断"))?
                .try_into()
                .unwrap(),
        ) as usize;
        cursor += 4;
        let bytes = body
            .get(cursor..cursor + count)
            .ok_or_else(|| VoiceError::new("NOFS 成员内容被截断"))?;
        Ok(Some(bytes.to_vec()))
    }

    fn text(&mut self, name: &[u8]) -> String {
        self.member(name)
            .ok()
            .flatten()
            .map(|bytes| {
                String::from_utf8_lossy(&bytes)
                    .trim_end_matches('\0')
                    .trim()
                    .to_owned()
            })
            .unwrap_or_default()
    }
}

/// STD 配置块（0x91 成员）里的键值。键名是异或混淆过的，值按类型排布：
/// 0 = 字符串、1 = f64、2 = u32 标志位。
pub(super) enum StdValue {
    Text(Vec<String>),
    Numbers(Vec<f64>),
    Flags(Vec<u32>),
}

pub(super) struct StdConfiguration {
    values: BTreeMap<String, StdValue>,
}

impl StdConfiguration {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let mut cursor = 0usize;
        let u16_at = |cursor: &mut usize| -> Option<u16> {
            let end = cursor.checked_add(2)?;
            let value = u16::from_le_bytes(bytes.get(*cursor..end)?.try_into().ok()?);
            *cursor = end;
            Some(value)
        };
        let u32_at = |cursor: &mut usize| -> Option<u32> {
            let end = cursor.checked_add(4)?;
            let value = u32::from_le_bytes(bytes.get(*cursor..end)?.try_into().ok()?);
            *cursor = end;
            Some(value)
        };
        let f64_at = |cursor: &mut usize| -> Option<f64> {
            let end = cursor.checked_add(8)?;
            let value = f64::from_le_bytes(bytes.get(*cursor..end)?.try_into().ok()?);
            *cursor = end;
            Some(value)
        };
        let string_at = |cursor: &mut usize| -> Option<Vec<u8>> {
            let length = usize::from(u16_at(cursor)?);
            let end = cursor.checked_add(length)?;
            let value = bytes.get(*cursor..end)?.to_vec();
            *cursor = end;
            Some(value)
        };
        if u32_at(&mut cursor)? != 0xfeff {
            return None;
        }
        let rows = u32_at(&mut cursor)?;
        if rows > 4096 {
            return None;
        }
        let mut values = BTreeMap::new();
        for row in 0..rows {
            let kind = u32_at(&mut cursor)?;
            if kind > 2 || u32_at(&mut cursor)? != row {
                return None;
            }
            let mut state: u32 = 0xbefc_b5e0;
            let clear: Vec<u8> = string_at(&mut cursor)?
                .into_iter()
                .map(|byte| {
                    let value = byte ^ (state as u8);
                    state = state.wrapping_mul(0x41c6_4e6d).wrapping_add(0x3039);
                    value
                })
                .collect();
            let key = String::from_utf8(clear).ok()?;
            let count = u32_at(&mut cursor)?;
            if count > 4096 {
                return None;
            }
            match kind {
                0 => {
                    let mut list = Vec::with_capacity(count as usize);
                    for _ in 0..count {
                        let value = string_at(&mut cursor)?;
                        list.push(
                            String::from_utf8_lossy(&value)
                                .trim_end_matches('\0')
                                .to_owned(),
                        );
                    }
                    values.insert(key, StdValue::Text(list));
                }
                1 => {
                    let mut list = Vec::with_capacity(count as usize);
                    for _ in 0..count {
                        list.push(f64_at(&mut cursor)?);
                    }
                    values.insert(key, StdValue::Numbers(list));
                }
                _ => {
                    let mut list = Vec::with_capacity(count as usize);
                    for _ in 0..count {
                        list.push(u32_at(&mut cursor)?);
                    }
                    values.insert(key, StdValue::Flags(list));
                }
            }
        }
        if cursor != bytes.len() {
            return None;
        }
        Some(Self { values })
    }

    fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    fn text(&self, key: &str) -> Option<&str> {
        match self.values.get(key) {
            Some(StdValue::Text(list)) => list.first().map(String::as_str),
            _ => None,
        }
    }

    fn strings(&self, key: &str) -> &[String] {
        match self.values.get(key) {
            Some(StdValue::Text(list)) => list,
            _ => &[],
        }
    }

    fn numbers(&self, key: &str) -> &[f64] {
        match self.values.get(key) {
            Some(StdValue::Numbers(list)) => list,
            _ => &[],
        }
    }

    fn flag(&self, key: &str) -> Option<bool> {
        match self.values.get(key) {
            Some(StdValue::Flags(list)) => list.first().map(|value| value & 1 != 0),
            _ => None,
        }
    }

    /// 一行自检文本：声库是单元源还是定向模型、语言/音素表、帧步长、单元组。
    fn describe(&self) -> String {
        let language = self.text("language").unwrap_or("?");
        let phoneset = self.text("phoneset").unwrap_or("?");
        let encoder_only = self.flag("use_enc_only").unwrap_or(false);
        let order = self
            .numbers("ac_order")
            .first()
            .map(|value| format!("{value:.0}"))
            .unwrap_or_else(|| "?".to_owned());
        let hop = match self.numbers("ac_thop") {
            [numerator, denominator, ..] if *denominator != 0.0 => {
                format!("{:.4}s", numerator / denominator)
            }
            _ => "?".to_owned(),
        };
        let models = self
            .strings("unitsynth")
            .iter()
            .filter(|name| !name.is_empty())
            .count();
        let groups = self.strings("group_mapdir").len() / 3;
        format!(
            "语言 {language}/{phoneset} · {} · ac_order {order} · 帧步长 {hop} · 单元组 {groups} · 定向模型 {models}",
            if encoder_only { "定向合成" } else { "存储单元" }
        )
    }
}

/// 读 R2 STD 的 `0x91` 配置块，只看它是不是单元源。
fn r2_source(path: &Path) -> Option<(Metadata, StdConfiguration)> {
    let mut metadata = Metadata::open(path).ok()?;
    let raw = metadata.member(&[0x91]).ok().flatten()?;
    let configuration = StdConfiguration::parse(&raw)?;
    let unit_source = ["group_mapdir", "ac_ext", "voc_ext"]
        .iter()
        .all(|key| configuration.contains(key));
    if unit_source { Some((metadata, configuration)) } else { None }
}

/// 读 R1 的 `settings.xml` 属性（只取几个展示字段，不处理 DTD/实体）。
fn settings(folder: &Path) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    let Ok(bytes) = fs::read(folder.join("settings.xml")) else {
        return result;
    };
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return result;
    };
    if text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
        return result;
    }
    let Some(start) = text.find("<Database") else {
        return result;
    };
    let rest = &text[start + "<Database".len()..];
    let mut rest = rest.trim_start();
    for _ in 0..64 {
        if rest.starts_with('>') || rest.starts_with("/>") {
            break;
        }
        let Some(end) = rest.find(|character: char| character.is_whitespace() || character == '=')
        else {
            break;
        };
        let key = &rest[..end];
        rest = rest[end..].trim_start();
        let Some(after) = rest.strip_prefix('=') else {
            break;
        };
        rest = after.trim_start();
        let Some(quote) = rest.chars().next().filter(|value| *value == '"' || *value == '\'') else {
            break;
        };
        rest = &rest[1..];
        let Some(end) = rest.find(quote) else {
            break;
        };
        let value = rest[..end]
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'");
        if !key.is_empty() {
            result.insert(key.to_owned(), value);
        }
        rest = &rest[end + 1..];
        rest = rest.trim_start();
    }
    result
}

fn read_name(file: &mut File) -> Option<String> {
    let mut bytes = Vec::new();
    for _ in 0..256 {
        let mut byte = [0u8; 1];
        file.read_exact(&mut byte).ok()?;
        if byte[0] == 0 {
            return String::from_utf8(bytes).ok();
        }
        if !(32..=126).contains(&byte[0]) {
            return None;
        }
        bytes.push(byte[0]);
    }
    None
}

fn r1(path: &Path) -> Option<StdBank> {
    let folder = if path.is_dir() {
        path.to_owned()
    } else {
        path.parent()?.to_owned()
    };
    let metadata_path = folder.join("master.s5l");
    if !metadata_path.is_file() {
        return None;
    }
    let mut file = File::open(&metadata_path).ok()?;
    let mut header = [0u8; 40];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"s5l " || u32::from_le_bytes(header[4..8].try_into().unwrap()) != 3 {
        return None;
    }
    let language = read_name(&mut file)?;
    let _phoneset = read_name(&mut file)?;
    let fields = settings(&folder);
    let name = fields
        .get("name")
        .filter(|value| !value.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| {
            folder
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
    // 引擎第一步：读出 s5l 头与 s5d 几何参数（单元数、帧步长、谐波、噪声配置、
    // 采样率），显示在声库卡片与日志里，方便确认声库是否完整。
    let detail = crate::synthesis::r1_std::inspect(&folder).unwrap_or_default();
    Some(StdBank {
        family: VoiceFamily::R1Std,
        name,
        vendor: fields.get("vendor").cloned().unwrap_or_default(),
        language,
        version: fields.get("version").cloned().unwrap_or_else(|| "0".to_owned()),
        path: folder,
        reason: "R1 标准版是 LLSM2 单元合成声库，本机已能读取声库与存储单元，LLSM2 渲染还在移植中，暂时无法合成".to_owned(),
        detail,
    })
}

fn r2(path: &Path) -> Option<StdBank> {
    if !path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("nofs"))
    {
        return None;
    }
    if super::flat::is_manifest(path) {
        return None;
    }
    let (mut metadata, configuration) = r2_source(path)?;
    let name = {
        let value = metadata.text(b".name");
        if value.is_empty() {
            path.parent()
                .and_then(Path::file_name)
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            value
        }
    };
    let version = {
        let value = metadata.text(b".version");
        if value.is_empty() {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.strip_prefix("voice."))
                .unwrap_or("0")
                .to_owned()
        } else {
            value
        }
    };
    let language = {
        let value = metadata.text(b".language");
        if value.is_empty() {
            configuration.text("language").unwrap_or_default().to_owned()
        } else {
            value
        }
    };
    let mut pitch_models = Vec::new();
    for name in [
        "f0model", "f0model-g2a", "f0model-g2b", "f0model-g3", "f0model-g4", "f0model-g5",
        "f0model-g5d", "f0model-dds", "f0model-dds2", "f0model-dds3",
    ] {
        if metadata.member(name.as_bytes()).ok().flatten().is_some() {
            pitch_models.push(name);
        }
    }
    let mut detail = configuration.describe();
    detail.push_str(if pitch_models.is_empty() {
        " · 无内嵌音高模型"
    } else {
        " · 内嵌音高模型（原版也不支持）"
    });
    Some(StdBank {
        family: VoiceFamily::R2Std,
        name,
        vendor: metadata.text(b".vendor"),
        language,
        version,
        path: path.to_owned(),
        reason: "R2 标准版是单元合成声库，需要 std-resources 里的共享 F0 模型与音素词典，本机未包含这些资源，无法合成".to_owned(),
        detail,
    })
}

/// 只认得出来、但排不进 R1/R2 的标准版容器（老 Lite/FLT 或结构不同的一代）。
/// 用来把「声库坏了」的误判换成一张说明清楚的卡片。
pub(super) fn describe_container(path: &Path) -> Option<StdBank> {
    let mut metadata = Metadata::open(path).ok()?;
    let name = {
        let value = metadata.text(b".name");
        if value.is_empty() {
            path.parent()
                .and_then(Path::file_name)
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            value
        }
    };
    let language = metadata.text(b".language");
    Some(StdBank {
        family: VoiceFamily::R2Std,
        name,
        vendor: metadata.text(b".vendor"),
        language,
        version: metadata.text(b".version"),
        path: path.to_owned(),
        reason: "标准版（采样拼接）声库：安卓端没有原版单元合成引擎，目前只能识别、不能合成".to_owned(),
        detail: String::new(),
    })
}

/// 认出这是不是标准版声库；是就返回展示信息和不支持的原因。
pub(super) fn inspect(path: &Path) -> Option<StdBank> {
    if path.is_dir() || path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("master.s5l")) {
        if let Some(bank) = r1(path) {
            return Some(bank);
        }
    }
    r2(path)
}

/// 标准版共享资源（音素表 + 词典 + 可选共享 F0 模型）在手机上的候选目录。
pub const RESOURCE_DIRS: [&str; 4] = [
    "/storage/emulated/0/Download/RynthMDict",
    "/sdcard/Download/RynthMDict",
    "/sdcard/MySinger/std-resources",
    "/storage/emulated/0/MySinger/std-resources",
];

/// 按语言列出标准版必需的文件（设备上只需要纯文本词典与音素表）。
fn required_files(language: &str) -> Vec<&'static str> {
    if language.starts_with("english") {
        vec![
            "english-arpabet-phones.txt",
            "cmudict-07b.txt",
        ]
    } else if language.starts_with("japanese") || language == "romaji" {
        vec![
            "japanese-romaji-phones.txt",
            "japanese-romaji-dict.txt",
            "japanese-hira2romaji-dict.txt",
            "japanese-kata2romaji-dict.txt",
        ]
    } else {
        vec![
            "mandarin-xsampa-phones.txt",
            "mandarin-xsampa-dict.txt",
            "cedict.txt",
        ]
    }
}

/// 标准版声库的展示信息，供合成线程构造清单对象。
pub struct StandardInfo {
    pub family: VoiceFamily,
    pub name: String,
    pub version: String,
    pub vendor: String,
    pub language: String,
    pub path: PathBuf,
}

/// 识别一个标准版声库文件/目录。
pub fn identify(path: &Path) -> Option<StandardInfo> {
    let bank = inspect(path)?;
    Some(StandardInfo {
        family: bank.family,
        name: bank.name,
        version: bank.version,
        vendor: bank.vendor,
        language: bank.language,
        path: bank.path,
    })
}

#[derive(Debug, Clone)]
pub struct StdResources {
    pub directory: Option<std::path::PathBuf>,
    pub missing: Vec<&'static str>,
}

/// 找一个已经放齐必需文件的目录；找不到就返回第一个候选中缺哪些文件。
pub fn locate_resources(language: &str) -> StdResources {
    let required = required_files(language);
    let mut closest: Option<(std::path::PathBuf, Vec<&'static str>)> = None;
    // 词典不再随包内置：先查用户词典目录（设置 / RynthV/Dictionaries），
    // 再查旧版的标准版资源目录（Download/RynthMDict、MySinger/std-resources）。
    let mut candidates: Vec<std::path::PathBuf> = Vec::with_capacity(RESOURCE_DIRS.len() + 1);
    if let Some(found) = crate::bundled::ensure_dictionaries() {
        candidates.push(found);
    }
    candidates.extend(RESOURCE_DIRS.iter().map(std::path::PathBuf::from));
    for directory in &candidates {
        let directory = directory.as_path();
        if !directory.is_dir() {
            continue;
        }
        let missing = required
            .iter()
            .copied()
            .filter(|name| !directory.join(name).is_file())
            .collect::<Vec<_>>();
        if missing.is_empty() {
            return StdResources {
                directory: Some(directory.to_owned()),
                missing,
            };
        }
        if closest
            .as_ref()
            .is_none_or(|(_, existing)| missing.len() < existing.len())
        {
            closest = Some((directory.to_owned(), missing));
        }
    }
    match closest {
        Some((directory, missing)) => StdResources {
            directory: Some(directory),
            missing,
        },
        None => StdResources {
            directory: None,
            missing: required,
        },
    }
}

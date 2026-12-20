//! 把「DNNI 声库」转成单文件 NOFS 声库。
//!
//! DNNI 声库的形态是 `info.nofs`（一份 JSON 元数据）+ `models/<id>.dnni`（四个模型
//! 权重文件）；RynthV 的 SV1 引擎只认一个 `voice.nofs`（NOFS 键值容器）里装同一批
//! 权重。这里把 JSON 里的文字信息写成 `.name` / `.multi` 这类文本记录，把四个 dnni
//! 按记录链原样搬进容器，得到可以直接加载的 SV1 声库。
//!
//! 转换是只读源文件、只新增 `voice.nofs` 的原地操作：失败不留半截文件，原来的 dnni
//! 也不会被改动。

use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use serde_json::Value;

const MAGIC: [u8; 8] = [0x80, 0xf5, 0, 0, 0x0a, 0, 0, 0];
const INDEX_BYTES: u32 = 4096;
const RECORDS_START: u64 = 16 + INDEX_BYTES as u64;
/// 模型记录的键：8 字节前缀 + 16 字节名字 + 5 字节后缀，共 29 字节，
/// 与 SV1 标准声库里的写法一致（`nofs::model_key` 按这个形状认模型）。
const KEY_PREFIX: [u8; 8] = [0xb3, 0xd8, 0x12, 0x6b, 0x21, 0x18, 0x3f, 0x76];
const KEY_SUFFIX: [u8; 5] = [0x06, 0x25, 0x88, 0x49, 0xbd];

/// 一个模型角色（SV2 里的字段名 → SV1 里的用途）。
const ROLES: [(&str, &str); 4] = [
    ("acoustic", "timbre"),
    ("vocoder", "vocoder"),
    ("duration", "duration"),
    ("f0", "f0"),
];

enum Payload {
    Bytes(Vec<u8>),
    File(PathBuf, u64),
}

pub struct Converted {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
}

/// 这个目录是不是待转换的 DNNI 声库（有 JSON 版 info.nofs、有 models 目录、还没有 voice.nofs）。
pub fn is_dnni_package(directory: &Path) -> bool {
    let info = directory.join("info.nofs");
    info.is_file()
        && !directory.join("voice.nofs").exists()
        && directory.join("models").is_dir()
        && !has_nofs_magic(&info)
}

/// 需要时把目录里的 DNNI 声库转成 voice.nofs；不是 DNNI 声库就返回 `Ok(None)`。
pub fn convert_if_needed(directory: &Path) -> Result<Option<Converted>, String> {
    if !is_dnni_package(directory) {
        return Ok(None);
    }
    convert(directory).map(Some)
}

pub fn convert(directory: &Path) -> Result<Converted, String> {
    log(format!("DNNI 转换：开始处理 {}", directory.display()));
    let raw = fs::read(directory.join("info.nofs"))
        .map_err(|error| format!("读不了 info.nofs：{error}"))?;
    let json: Value = serde_json::from_slice(&raw)
        .map_err(|error| format!("info.nofs 不是可解析的 JSON：{error}"))?;
    let meta = Metadata::read(&json)?;
    let models = directory.join("models");
    let mut records = meta.records();
    let mut missing = Vec::new();
    for (field, role) in ROLES {
        let Some(id) = meta.model(field) else {
            missing.push(field);
            continue;
        };
        let path = models.join(format!("{id}.dnni"));
        if !path.is_file() {
            missing.push(field);
            continue;
        }
        let length = fs::metadata(&path)
            .map_err(|error| format!("读不了模型文件：{error}"))?
            .len();
        let key = if role == "f0" {
            b"f0model-dds".to_vec()
        } else {
            model_key(id)
        };
        records.push((key, Payload::File(path, length)));
    }
    if !missing.is_empty() {
        return Err(format!(
            "声库里缺少这些模型：{}，无法转换",
            missing.join("、")
        ));
    }
    let output = directory.join("voice.nofs");
    let bytes = write(&output, &records)?;
    log(format!(
        "DNNI 转换：已写出 {}（{:.1} MB）",
        output.display(),
        bytes as f64 / (1024.0 * 1024.0)
    ));
    Ok(Converted {
        path: output,
        name: meta.name,
        bytes,
    })
}

fn has_nofs_magic(path: &Path) -> bool {
    let mut head = [0u8; 8];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut head))
        .is_ok()
        && head == MAGIC
}

struct Metadata {
    name: String,
    version: String,
    vendor: String,
    language: String,
    phoneset: String,
    languages: Vec<String>,
    styles: Vec<String>,
    models: std::collections::BTreeMap<String, String>,
}

impl Metadata {
    fn read(json: &Value) -> Result<Self, String> {
        let text = |key: &str| {
            json.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let name = text("name").ok_or("info.nofs 里没有声库名称")?;
        let version = text("version").unwrap_or_else(|| "1".to_owned());
        let vendor = text("vendor").unwrap_or_else(|| "未知厂商".to_owned());
        let language = text("language").unwrap_or_else(|| "japanese".to_owned());
        let phoneset = text("phoneset").unwrap_or_default();
        let mut languages: Vec<String> = json
            .get("support_languages")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if !languages.iter().any(|item| item == &language) {
            languages.push(language.clone());
        }
        let styles: Vec<String> = json
            .get("styles")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|style| style.get("name").and_then(Value::as_str))
                    .map(|name| name.trim().replace(' ', "_"))
                    .filter(|name| !name.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let mut models = std::collections::BTreeMap::new();
        for (field, _) in ROLES {
            if let Some(id) = text(field) {
                models.insert(field.to_owned(), id);
            }
        }
        Ok(Self {
            name,
            version,
            vendor,
            language,
            phoneset,
            languages,
            styles,
            models,
        })
    }

    fn model(&self, field: &str) -> Option<&str> {
        self.models.get(field).map(String::as_str)
    }

    /// SV1 标准声库里的那批文本键；缺了 `.type` / `f0model-configs` 会被判成不支持的声库。
    fn records(&self) -> Vec<(Vec<u8>, Payload)> {
        let version = if !self.version.is_empty() && self.version.chars().all(|c| c.is_ascii_digit())
        {
            self.version.clone()
        } else {
            "1".to_owned()
        };
        let items = [
            (".name", self.name.clone()),
            (".version", version),
            (".vendor", self.vendor.clone()),
            (".multi", self.languages.join(" ")),
            (
                ".feature_rap_languages",
                "english mandarin japanese".to_owned(),
            ),
            (".musical_preference", "sing".to_owned()),
            (".timbre_styles", self.styles.join(" ")),
            (".hdvm", "true".to_owned()),
            (".feature_f0_vibmod", String::new()),
            (".feature_f0_orn", String::new()),
            (".feature_f0_enhancement", "1.0".to_owned()),
            ("f0model-configs", "_ _ _ _ _ _ _ _".to_owned()),
            (".language", self.language.clone()),
            (".phoneset", self.phoneset.clone()),
            (".type", "mu".to_owned()),
            // 这些权重来自 SV2 声库：原生 SV1 契约会套上 SV1 的采样控制值，
            // 音色明显发飘；兼容契约用固定的 1.0/1.0/0.0，音色更接近原声库。
            (".contract", "compatible".to_owned()),
        ];
        items
            .into_iter()
            .map(|(key, value)| (key.as_bytes().to_vec(), Payload::Bytes(value.into_bytes())))
            .collect()
    }
}

/// 29 字节模型键：前缀 + 由模型 id 派生的 16 字节 + 后缀。
fn model_key(id: &str) -> Vec<u8> {
    let mut state = 0xcbf2_9ce4_8422_2325u64;
    let mut bytes = [0u8; 16];
    for (index, byte) in id.bytes().enumerate() {
        state ^= u64::from(byte) ^ (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        state = state.wrapping_mul(0x0000_0100_0000_01b3);
        bytes[index % 16] = (state >> ((index % 8) * 8)) as u8;
    }
    let mut key = Vec::with_capacity(29);
    key.extend_from_slice(&KEY_PREFIX);
    key.extend_from_slice(&bytes);
    key.extend_from_slice(&KEY_SUFFIX);
    key
}

fn write(output: &Path, records: &[(Vec<u8>, Payload)]) -> Result<u64, String> {
    let temp = output.with_extension("nofs.tmp");
    let file = File::create(&temp).map_err(|error| format!("建不了临时文件：{error}"))?;
    let mut writer = BufWriter::new(file);
    writer
        .write_all(&[0u8; RECORDS_START as usize])
        .map_err(|error| format!("写文件头失败：{error}"))?;
    let mut offset = RECORDS_START;
    let mut offsets = Vec::with_capacity(records.len());
    for (key, payload) in records {
        let length = match payload {
            Payload::Bytes(bytes) => bytes.len() as u64,
            Payload::File(_, length) => *length,
        };
        let record_bytes = 16 + key.len() as u64 + length;
        let mut head = Vec::with_capacity(8);
        head.extend_from_slice(&(record_bytes as u32).to_le_bytes());
        head.extend_from_slice(&1u16.to_le_bytes());
        head.extend_from_slice(&(key.len() as u16).to_le_bytes());
        writer
            .write_all(&head)
            .and_then(|()| writer.write_all(key))
            .and_then(|()| writer.write_all(&(length as u32).to_le_bytes()))
            .map_err(|error| format!("写记录头失败：{error}"))?;
        match payload {
            Payload::Bytes(bytes) => writer
                .write_all(bytes)
                .map_err(|error| format!("写记录失败：{error}"))?,
            Payload::File(path, length) => {
                let file = File::open(path).map_err(|error| format!("打开模型失败：{error}"))?;
                let mut reader = BufReader::new(file).take(*length);
                let copied = std::io::copy(&mut reader, &mut writer)
                    .map_err(|error| format!("复制模型失败：{error}"))?;
                if copied != *length {
                    return Err("模型文件读取长度不符，转换中止".to_owned());
                }
            }
        }
        writer
            .write_all(&(record_bytes as u32).to_le_bytes())
            .map_err(|error| format!("写记录尾失败：{error}"))?;
        offsets.push(offset);
        offset += record_bytes;
    }
    let total = offset;
    // 索引块：前 4 字节块大小、再 2 字节 = 0x1000、逐条 12 字节（哈希 + 偏移）、
    // 末尾 4 字节重复块大小。RynthV 只用它当断链恢复点，哈希值不参与判定。
    let mut block = vec![0u8; INDEX_BYTES as usize];
    block[..4].copy_from_slice(&INDEX_BYTES.to_le_bytes());
    block[4..6].copy_from_slice(&0x1000u16.to_le_bytes());
    for (index, at) in offsets.iter().enumerate() {
        let start = 6 + index * 12;
        if start + 12 > block.len() - 4 {
            break;
        }
        block[start + 4..start + 12].copy_from_slice(&at.to_le_bytes());
    }
    block[INDEX_BYTES as usize - 4..].copy_from_slice(&INDEX_BYTES.to_le_bytes());
    writer
        .seek(SeekFrom::Start(0))
        .and_then(|_| writer.write_all(&MAGIC))
        .and_then(|_| writer.write_all(&total.to_le_bytes()))
        .and_then(|_| writer.write_all(&block))
        .map_err(|error| format!("写文件头失败：{error}"))?;
    writer
        .flush()
        .map_err(|error| format!("落盘失败：{error}"))?;
    drop(writer);
    fs::rename(&temp, output).map_err(|error| format!("改名失败：{error}"))?;
    Ok(total)
}

fn log(message: String) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message);
    #[cfg(not(target_os = "android"))]
    let _ = message;
}
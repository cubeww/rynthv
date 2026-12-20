//! Original SV1 AI database resources. Only public metadata and model payloads
//! are accessed; unrelated registration records have no synthesis role.

mod container;

pub(super) use container::NofsArchive;

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

use super::{
    Result, VoiceError,
    config::VoiceConfiguration,
    embedded::{self, types},
};

const MAX_METADATA_BYTES: usize = 64 * 1024;
pub(super) const MAX_MODEL_BYTES: usize = 512 * 1024 * 1024;

pub(super) struct Description {
    pub configuration: VoiceConfiguration,
    pub models: Vec<(usize, &'static str)>,
}

pub(super) fn paths(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.retain(|path| is_file(path));
    paths.sort();
    Ok(paths)
}

/// 目录里的「声库文件」：优先 `voice.nofs`；没有时只留带 NOFS 魔数的，
/// 免得把 `info.nofs` 这类元数据文件当成损坏的声库列出来。
pub(super) fn voice_files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = paths(directory)?;
    paths.retain(|path| is_file(path));
    if let Some(voice) = paths.iter().find(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("voice.nofs"))
    }) {
        return Ok(vec![voice.clone()]);
    }
    let magic = [0x80u8, 0xf5, 0, 0, 0x0a, 0, 0, 0];
    paths.retain(|path| {
        File::open(path)
            .and_then(|mut file| {
                let mut head = [0u8; 8];
                file.read_exact(&mut head)?;
                Ok(head == magic)
            })
            .unwrap_or(false)
    });
    Ok(paths)
}

pub(super) fn is_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("nofs"))
}

pub(super) fn database_id(path: &Path) -> Result<String> {
    let resolved = fs::canonicalize(path)?;
    let directory = resolved
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| VoiceError::new("SV1 voice path has no valid database directory"))?;
    Ok(format!("sv1:{directory}"))
}

pub(super) fn describe(archive: &mut NofsArchive) -> Result<Description> {
    let mut metadata = BTreeMap::new();
    let mut metadata_bytes = 0usize;
    let mut models = BTreeMap::new();
    for index in 0..archive.records.len() {
        let key = archive.records[index].key.clone();
        if key.starts_with(b".") || key == b"f0model-configs" {
            let name = std::str::from_utf8(&key)
                .map_err(|_| VoiceError::new("SV1 public metadata key is not UTF-8"))?;
            let value = archive.read(index, MAX_METADATA_BYTES - metadata_bytes)?;
            metadata_bytes += value.len();
            metadata.insert(
                name.to_owned(),
                String::from_utf8(value)
                    .map_err(|_| VoiceError::new("SV1 public metadata value is not UTF-8"))?,
            );
        } else if key == b"f0model-dds" || model_key(&key) {
            let header = archive.prefix(index, 28)?;
            let role = match embedded::root_type(&header)? {
                types::DURATION_TYPE_ID => "duration",
                types::F0_WRAPPER_TYPE_ID => "f0",
                types::TIMBRE_TYPE_ID => "timbre",
                types::VOCODER_TYPE_ID => "vocoder",
                _ => return Err(VoiceError::new("不支持的 SV1 模型类型")),
            };
            if (key == b"f0model-dds") != (role == "f0") || models.insert(role, index).is_some() {
                return Err(VoiceError::new(
                    "SV1 model resources have ambiguous stage roles",
                ));
            }
        }
    }
    let missing = ["duration", "f0", "timbre", "vocoder"]
        .into_iter()
        .filter(|role| !models.contains_key(role))
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        // 一条模型记录都没有，通常是采样拼接的 Standard 版或 Lite/FLT 精简版：
        // 这类声库不是神经网络模型，任何基于 NOFS 模型的引擎都推不动。
        if models.is_empty() {
            return Err(VoiceError::new(
                "这个声库是标准版（采样拼接，Standard / Lite / FLT）：不含神经网络模型，安卓端没有原版单元合成引擎，暂时唱不了",
            ));
        }
        return Err(VoiceError::new(format!(
            "SV1 声库缺少受支持的本地模型：{}",
            missing.join("、")
        )));
    }
    Ok(Description {
        configuration: VoiceConfiguration::from_nofs(metadata)?,
        models: models
            .into_iter()
            .map(|(role, index)| (index, role))
            .collect(),
    })
}

fn model_key(key: &[u8]) -> bool {
    key.len() == 29
        && key.starts_with(&[0xb3, 0xd8, 0x12, 0x6b, 0x21, 0x18, 0x3f, 0x76])
        && key.ends_with(&[0x06, 0x25, 0x88, 0x49, 0xbd])
}

//! Lightweight discovery of installed voice revisions, without loading model weights.

mod dnni;
mod metadata;
mod nofs;
mod resource;

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::Serialize;

use super::{Result, VoiceFamily};
use metadata::MetadataIndex;

#[derive(Clone, Debug, Serialize)]
pub enum VoiceAvailability {
    /// The revision uses a supported format; full model validation happens on load.
    Loadable,
    Unsupported(String),
}

impl VoiceAvailability {
    pub fn is_loadable(&self) -> bool {
        matches!(self, Self::Loadable)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct VoiceCatalogEntry {
    pub database_id: String,
    pub revision: u32,
    pub model_version: Option<u8>,
    pub family: Option<VoiceFamily>,
    pub directory: PathBuf,
    pub display_name: String,
    pub vendor: String,
    pub genres: Vec<String>,
    pub pitch_range: Option<String>,
    pub languages: Vec<String>,
    /// 声库自带唱法名，用来在切换歌声时清掉它不支持的唱法。
    pub styles: Vec<String>,
    pub icon_path: Option<PathBuf>,
    pub availability: VoiceAvailability,
}

/// 声库目录里自带的头像：优先 profile.png，其次 background.png（立绘），
/// 再退到 icon.png。SV2 / 标准版声库不一定写在 product metadata 里，
/// 只能靠目录探测，否则卡片上只剩一个麦克风图标。
pub fn directory_icon(directory: &std::path::Path) -> Option<std::path::PathBuf> {
    ["profile.png", "background.png", "icon.png"]
        .into_iter()
        .map(|name| directory.join(name))
        .find(|path| path.is_file())
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct VoiceCatalog {
    pub entries: Vec<VoiceCatalogEntry>,
    pub warnings: Vec<String>,
}

fn note(message: &str) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message.to_owned());
    #[cfg(not(target_os = "android"))]
    eprintln!("{message}");
}

/// SV2 声库最外层目录的 database id。
///
/// 正常安装时目录名就是声库 UUID；用户把目录改成易读的名字（如「星尘 Infinity」）后，
/// 从版本目录里的 `.dnni` 文件名找回原 UUID（形如 `<uuid>.dnni` 或
/// `<uuid>_51584_main.dnni` 的旧格式），这样已有工程里记录的选择仍然对得上。
/// 文件名里也找不到时，按目录名散列出一个固定的 UUID（改回原名或改别的名字都会变），
/// 只为让它在列表里可用。目录里根本没有版本子目录和 `.dnni` 模型时返回 `None`。
pub(crate) fn database_id(directory: &Path) -> Option<uuid::Uuid> {
    let name = directory.file_name()?.to_string_lossy();
    if let Ok(id) = uuid::Uuid::parse_str(&name) {
        return Some(id);
    }
    let mut revisions: Vec<PathBuf> = fs::read_dir(directory)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    revisions.sort();
    let mut has_model = false;
    for revision in revisions {
        let Ok(files) = fs::read_dir(&revision) else {
            continue;
        };
        for file in files.filter_map(|file| file.ok()) {
            let path = file.path();
            if !path.is_file()
                || !path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("dnni"))
            {
                continue;
            }
            has_model = true;
            if let Some(id) = uuid_from_model_file(&path) {
                return Some(id);
            }
        }
    }
    if !has_model {
        return None;
    }
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"rynthv-sv2-database:");
    hasher.update(name.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Some(uuid::Uuid::from_bytes(bytes))
}

/// 从 `.dnni` 文件名里取 UUID：`<uuid>.dnni` 或 `<uuid>_51584_main.dnni`。
fn uuid_from_model_file(path: &Path) -> Option<uuid::Uuid> {
    let stem = path.file_stem()?.to_str()?;
    let head = stem.get(..36)?;
    let bytes = head.as_bytes();
    if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
        return None;
    }
    if stem.len() != 36 && stem.as_bytes().get(36) != Some(&b'_') {
        return None;
    }
    uuid::Uuid::parse_str(head).ok()
}

impl VoiceCatalog {
    /// Discover supported DNNI revisions and original SV1 AI NOFS files without
    /// reading weights. A root can also be one SV1 voice folder or NOFS file.
    /// 添加一个 SV1 声库文件。单个库解析失败或直接 panic 都只记一条警告，
    /// 不能把整个声库目录连带废掉。
    fn push_nofs(&mut self, path: &Path) {
        // 单元合成声库也是 NOFS 容器，必须先分流，否则会被当成坏掉的神经网络声库。
        if let Some(bank) = super::standard::inspect(path) {
            self.push_std(bank);
            return;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| nofs::entry(path)));
        match result {
            Ok(Ok(entry)) => self.entries.push(entry),
            Ok(Err(error)) => {
                // 标准版容器：认出来做成卡片，别当成损坏的神经网络声库。
                if error.to_string().starts_with("这个声库是标准版")
                    && let Some(bank) = super::standard::describe_container(path)
                {
                    self.push_std(bank);
                    return;
                }
                let message = format!("声库不可用：{}：{error}", path.display());
                #[cfg(target_os = "android")]
                crate::android_entry::log(message.clone());
                self.warnings.push(message);
            }
            Err(payload) => {
                let message = format!(
                    "声库解析崩溃：{}：{}",
                    path.display(),
                    super::panic_message(&payload)
                );
                #[cfg(target_os = "android")]
                crate::android_entry::log(message.clone());
                self.warnings.push(message);
            }
        }
    }

    /// 标准版（单元合成）声库：认出来，标清缺什么。
    fn push_std(&mut self, bank: super::standard::StdBank) -> bool {
        note(&format!(
            "标准版声库：{} [{}] {} · 自检（{}）",
            bank.name,
            match bank.family {
                VoiceFamily::R1Std => "R1",
                _ => "R2",
            },
            bank.path.display(),
            if bank.detail.is_empty() {
                "无配置块"
            } else {
                &bank.detail
            }
        ));
        let revision = bank.version.parse::<u32>().unwrap_or(0);
        let database_id = format!("std:{}", bank.path.display());
        let std_status = if bank.family == VoiceFamily::R2Std {
            let status = super::standard::locate_resources(&bank.language);
            crate::diagnostics::note(&format!(
                "标准版资源：{} 缺少 {:?}",
                status
                    .directory
                    .as_ref()
                    .map(|directory| directory.display().to_string())
                    .unwrap_or_else(|| "（没有候选目录）".to_owned()),
                status.missing
            ));
            Some(status)
        } else {
            None
        };
    let std_icon = bank.path.parent().and_then(directory_icon);
        self.entries.push(VoiceCatalogEntry {
            database_id,
            revision,
            model_version: Some(bank.family.model_version()),
            family: Some(bank.family),
            directory: bank.path,
            display_name: bank.name,
            vendor: bank.vendor,
            genres: Vec::new(),
            pitch_range: None,
            languages: if bank.language.is_empty() {
                Vec::new()
            } else {
                vec![bank.language]
            },
            styles: Vec::new(),
            icon_path: std_icon,
            availability: match &std_status {
                // 资源齐了就直接放开：标准版走整句单元拼接，不需要神经网络节点。
                Some(status) if status.directory.is_some() && status.missing.is_empty() => {
                    VoiceAvailability::Loadable
                }
                _ => VoiceAvailability::Unsupported(match std_status {
                Some(status) => match (&status.directory, status.missing.is_empty()) {
                    (Some(directory), true) => format!(
                        "R2 标准版引擎正在接入：资源已就位（{}），本条构建尚未启用合成",
                        directory.display()
                    ),
                    (Some(directory), false) => format!(
                        "{}；{} 下缺少 {}",
                        bank.reason,
                        directory.display(),
                        status.missing.join("、")
                    ),
                    (None, _) => format!(
                        "{}；候选目录都不存在（可放到 /storage/emulated/0/Download/RynthMDict）",
                        bank.reason
                    ),
                },
                None => bank.reason,
            }),
            },
        });
        true
    }

    /// R2 AI Flat 声库：`info.nofs` 是描述文件，四个模型分开放。
    fn push_flat(&mut self, manifest: &Path) -> bool {
        let directory = manifest
            .parent()
            .map(Path::to_owned)
            .unwrap_or_else(|| manifest.to_owned());
        match super::flat::describe(manifest) {
            Ok(description) => {
                let revision = description.version.parse::<u32>().unwrap_or(0);
                let availability = if description.missing.is_empty() {
                    VoiceAvailability::Loadable
                } else {
                    VoiceAvailability::Unsupported(format!(
                        "缺少{}模型，这个包不完整",
                        description.missing.join("、")
                    ))
                };
                self.entries.push(VoiceCatalogEntry {
                    database_id: format!("flat:{}", directory.display()),
                    revision,
                    model_version: Some(1),
                    family: Some(VoiceFamily::Sv1),
                    icon_path: directory.join("profile.png").is_file().then(|| directory.join("profile.png")),
                    directory,
                    display_name: description.name,
                    vendor: description.vendor,
                    genres: Vec::new(),
                    pitch_range: None,
                    languages: description.languages,
                    styles: description.styles,
                    availability,
                });
            }
            Err(error) => {
                let name = directory
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Flat 声库".to_owned());
                self.entries.push(VoiceCatalogEntry {
                    database_id: format!("flat:{}", directory.display()),
                    revision: 0,
                    model_version: Some(1),
                    family: Some(VoiceFamily::Sv1),
                    directory,
                    display_name: name,
                    vendor: String::new(),
                    genres: Vec::new(),
                    pitch_range: None,
                    languages: Vec::new(),
                    styles: Vec::new(),
                    icon_path: None,
                    availability: VoiceAvailability::Unsupported(error.to_string()),
                });
            }
        }
        true
    }

    pub fn scan(root: &Path) -> Result<Self> {
        let mut catalog = Self::default();
        let root_manifest = root.join(super::flat::MANIFEST_NAME);
        if super::flat::is_manifest(&root_manifest) {
            catalog.push_flat(&root_manifest);
            return Ok(catalog);
        }
        if super::nofs::is_file(root) {
            catalog.push_nofs(root);
            return Ok(catalog);
        }
        for path in super::nofs::voice_files(root)? {
            catalog.push_nofs(&path);
        }
        let metadata = MetadataIndex::load(root);
        for database in fs::read_dir(root)? {
            let database = database?;
            if !database.file_type()?.is_dir() {
                continue;
            }
            let manifest = database.path().join(super::flat::MANIFEST_NAME);
            if super::flat::is_manifest(&manifest) {
                catalog.push_flat(&manifest);
                continue;
            }
            // 目录名不一定是 UUID：用户改成易读名字后仍按内容识别（见 database_id）。
            if let Some(database_id) = database_id(&database.path()) {
                dnni::scan(&database.path(), database_id, &mut catalog, &metadata)?;
            }
            match super::nofs::voice_files(&database.path()) {
                Ok(paths) => {
                    for path in paths {
                        catalog.push_nofs(&path);
                    }
                }
                Err(error) => catalog.warnings.push(format!(
                    "无法读取声库目录 {}：{error}",
                    database.path().display()
                )),
            }
        }
        let mut counts = std::collections::BTreeMap::new();
        for entry in &catalog.entries {
            *counts
                .entry((entry.database_id.clone(), entry.revision))
                .or_insert(0usize) += 1;
        }
        for entry in &mut catalog.entries {
            if counts[&(entry.database_id.clone(), entry.revision)] > 1 {
                entry.availability = VoiceAvailability::Unsupported(
                    "相同声库版本存在多个文件，请移除重复项后刷新".to_owned(),
                );
            }
        }
        // 扫描结果打进日志：出了问题时能直接看出每个声库被认成了哪一类。
        for entry in &catalog.entries {
            let family = match entry.family {
                Some(VoiceFamily::Sv2) => "SV2",
                Some(VoiceFamily::Sv1) => "SV1",
                Some(VoiceFamily::Sv2Compatible) => "SV2 兼容",
                Some(VoiceFamily::R1Std) => "SV1 标准版 R1",
                Some(VoiceFamily::R2Std) => "SV1 标准版 R2",
                None => "未知",
            };
            let state = match &entry.availability {
                VoiceAvailability::Loadable => "可加载".to_owned(),
                VoiceAvailability::Unsupported(reason) => format!("不可用：{reason}"),
            };
            note(&format!(
                "声库：{} [{}] {} · {state}",
                entry.display_name,
                family,
                entry.directory.display()
            ));
        }
        catalog.entries.sort_by(|left, right| {
            left.display_name
                .cmp(&right.display_name)
                .then_with(|| left.database_id.cmp(&right.database_id))
                .then_with(|| right.revision.cmp(&left.revision))
        });
        Ok(catalog)
    }
}

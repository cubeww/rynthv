//! 共享时长模型的识别：把目录里的 `.dnni` 解析成可执行树，挑出与声库兼容的那一个。
//!
//! SV2 声库本来应该自带 `duration` 角色模型；很多散装包没有。
//! 这里允许从共享目录补一个：判断依据是根节点类型、十四个子节点、
//! 以及 `DurationStage::prepare` 能不能真的建起来（张量形状、投影宽度都对得上）。

use super::{
    DURATION_ROOT_TYPE_ID, PhoneSet, PreparedModule, PreparedTree, Result, VoiceError, VoiceFamily,
    archive::Archive,
    format::FormatContext,
    inventory::{LoadedTree, inspect},
    preparation::{PreparedFile, PreparedModel},
};
use crate::synthesis::duration_models;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

#[derive(Clone)]
pub(crate) struct Candidate {
    pub path: PathBuf,
    pub tree: Arc<PreparedTree>,
}

static CACHE: OnceLock<Mutex<HashMap<PathBuf, Cached>>> = OnceLock::new();

/// 每个 `.dnni` 的识别结果与不可用原因（给设置页显示，带缓存，界面每帧调用也不卡）。
#[derive(Clone)]
pub struct FileReport {
    pub path: PathBuf,
    pub usable: usize,
    pub error: Option<String>,
}

static REPORT: OnceLock<Mutex<Option<(std::time::Instant, Vec<FileReport>)>>> = OnceLock::new();

/// 缓存有效期：目录内容变了最多 1 秒就能反映出来，同时避免每帧重解析几十 MB 的模型。
const REPORT_TTL: std::time::Duration = std::time::Duration::from_millis(900);

struct Cached {
    modified: Option<SystemTime>,
    bytes: u64,
    models: Vec<Candidate>,
    error: Option<String>,
}

/// 按 mtime + 大小缓存单文件解析结果：界面每帧调用也不会重复解析几十 MB 的模型。
fn load_cached(path: &Path) -> Option<(Vec<Candidate>, Option<String>)> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata.modified().ok();
    let bytes = metadata.len();
    let mut cache = CACHE.get_or_init(Default::default).lock().ok()?;
    if let Some(cached) = cache.get(path)
        && cached.modified == modified
        && cached.bytes == bytes
    {
        return Some((cached.models.clone(), cached.error.clone()));
    }
    let (models, error) = match read(path) {
        Ok(models) => (models, None),
        Err(error) => (Vec::new(), Some(error.to_string())),
    };
    cache.insert(
        path.to_owned(),
        Cached {
            modified,
            bytes,
            models: models.clone(),
            error: error.clone(),
        },
    );
    Some((models, error))
}

/// 扫描所有共享目录，返回可用的时长树（按路径缓存，文件没变就不重解析）。
pub(crate) fn candidates() -> Vec<Candidate> {
    let mut paths = Vec::new();
    for root in duration_models::directories() {
        if let Ok(found) = duration_models::model_files(&root) {
            paths.extend(found);
        }
    }
    if paths.is_empty() {
        return Vec::new();
    }
    {
        let Ok(mut cache) = CACHE.get_or_init(Default::default).lock() else {
            return Vec::new();
        };
        cache.retain(|path, _| paths.contains(path));
    }
    let mut models = Vec::new();
    for path in paths {
        if let Some((prepared, _)) = load_cached(&path) {
            models.extend(prepared);
        }
    }
    models
}

/// 解析单个 `.dnni`，只留 duration 角色且能建起执行树的条目。
pub(crate) fn read(path: &Path) -> Result<Vec<Candidate>> {
    let archive = Arc::new(Archive::load(path, &FormatContext::dnni_v3())?);
    let (file, trees) = inspect::file(path, &archive)?;
    let mut prepared = Vec::new();
    let mut saw_duration = false;
    let mut rejected = None;
    for (summary, source) in file.graphs.iter().zip(&trees) {
        if summary.role != "duration" {
            continue;
        }
        saw_duration = true;
        let tree = match source {
            LoadedTree::Indexed(graph) => PreparedTree::prepare(Arc::clone(&archive), graph)?,
            LoadedTree::Embedded { resource_index } => {
                PreparedTree::prepare_embedded(&archive.read(*resource_index, None)?)?
            }
        };
        let ok = crate::synthesis::stages::duration::DurationStage::prepare(&tree, 0).is_ok()
            || crate::synthesis::stages::compatible_duration::CompatibleDurationStage::validate(&tree)
                .is_ok();
        if !ok {
            rejected = Some(match tree.node(tree.root_index()) {
                Ok(root) => format!(
                    "时长模型结构不受支持（根节点 {} 个子节点，已支持的 SV2 时长模型是 14 个）",
                    root.children.len()
                ),
                Err(_) => "时长模型结构不受支持".to_owned(),
            });
            continue;
        }
        prepared.push(Candidate {
            path: path.to_owned(),
            tree: Arc::new(tree),
        });
    }
    if prepared.is_empty() && saw_duration {
        return Err(VoiceError::new(
            rejected.unwrap_or_else(|| "时长模型结构与已支持版本不符".to_owned()),
        ));
    }
    Ok(prepared)
}

fn tables(tree: &PreparedTree) -> Vec<&PhoneSet> {
    tree.nodes()
        .iter()
        .filter_map(|node| match &node.module {
            PreparedModule::PhoneSet(table) => Some(table),
            _ => None,
        })
        .collect()
}

/// 共享模型的音素表必须覆盖声库自带 f0 表里的每个符号，否则唱到生字就掉回静音。
fn covers_pitch_tables(pitch: &PreparedTree, duration: &PreparedTree) -> bool {
    let required = tables(pitch);
    let available = tables(duration);
    if required.is_empty() {
        return true;
    }
    required.iter().all(|source| {
        available
            .iter()
            .find(|target| target.name == source.name)
            .is_some_and(|target| {
                source.symbols.iter().all(|symbol| {
                    source
                        .lookup(symbol)
                        .zip(target.lookup(symbol))
                        .is_some_and(|(left, right)| {
                            left.class == right.class
                                && left.mapped_symbol == right.mapped_symbol
                        })
                })
            })
    })
}

/// 这个时长树能不能给这个声库用。
pub(crate) fn matches(family: VoiceFamily, pitch: &PreparedTree, duration: &PreparedTree) -> bool {
    let Ok(root) = duration.node(duration.root_index()) else {
        return false;
    };
    match family {
        VoiceFamily::Sv2 => {
            if root.type_id != DURATION_ROOT_TYPE_ID || root.children.len() != 14 {
                return false;
            }
            if crate::synthesis::stages::duration::DurationStage::prepare(duration, 0).is_err() {
                return false;
            }
        }
        VoiceFamily::Sv2Compatible => {
            if crate::synthesis::stages::compatible_duration::CompatibleDurationStage::validate(
                duration,
            )
            .is_err()
            {
                return false;
            }
        }
        _ => return false,
    }
    covers_pitch_tables(pitch, duration)
}

fn has_local_duration(files: &[PreparedFile], pitch: &PreparedTree, family: VoiceFamily) -> bool {
    files.iter().any(|file| {
        file.trees.iter().any(|model| {
            model.role == "duration"
                && matches(
                    family,
                    pitch,
                    model.tree.as_ref(),
                )
        })
    })
}

/// 在建立 `PreparedVoice` 之前补时长模型：本地有合法的就跳过，没有就从共享目录装一个。
/// 返回装载进来的模型名。
pub(super) fn attach(files: &mut Vec<PreparedFile>, family: VoiceFamily) -> Option<String> {
    if !matches!(family, VoiceFamily::Sv2 | VoiceFamily::Sv2Compatible) {
        return None;
    }
    let pitch = files
        .iter()
        .flat_map(|file| &file.trees)
        .find(|model| model.role == "f0")
        .map(|model| Arc::clone(&model.tree))?;
    // 本地不合法（缺子节点、张量形状不符）的 duration 要先摘掉，
    // 否则补进来的那个会和它一起被当成“多个 duration 模型”而报错。
    for file in files.iter_mut() {
        file.trees.retain(|model| {
            model.role != "duration" || matches(family, pitch.as_ref(), model.tree.as_ref())
        });
    }
    if has_local_duration(files, pitch.as_ref(), family) {
        return None;
    }
    let chosen = candidates()
        .into_iter()
        .find(|candidate| matches(family, pitch.as_ref(), candidate.tree.as_ref()))?;
    let name = chosen.path.display().to_string();
    files.push(PreparedFile {
        name: name.clone(),
        trees: vec![PreparedModel {
            role: "duration",
            tree: chosen.tree,
        }],
    });
    Some(name)
}

/// 清掉解析缓存，重新读一遍磁盘（界面上的“重新扫描”）。
pub fn rescan() -> usize {
    if let Ok(mut cache) = CACHE.get_or_init(Default::default).lock() {
        cache.clear();
    }
    if let Ok(mut report) = REPORT.get_or_init(Default::default).lock() {
        *report = None;
    }
    candidates().len()
}

/// 所有扫描点里每个 `.dnni` 的识别明细（带短缓存，可安全在绘制里调用）。
pub fn report() -> Vec<FileReport> {
    let cache = REPORT.get_or_init(Default::default);
    let Ok(mut guard) = cache.lock() else {
        return Vec::new();
    };
    if let Some((at, rows)) = guard.as_ref()
        && at.elapsed() < REPORT_TTL
    {
        return rows.clone();
    }
    let mut rows = Vec::new();
    for root in duration_models::directories() {
        let Ok(paths) = duration_models::model_files(&root) else {
            continue;
        };
        for path in paths {
            if rows.iter().any(|row: &FileReport| row.path == path) {
                continue;
            }
            let (usable, error) = match load_cached(&path) {
                Some((models, error)) if !models.is_empty() => (models.len(), error),
                Some((_, error)) => (0, error),
                None => (0, Some("读不到文件".to_owned())),
            };
            rows.push(FileReport {
                path,
                usable,
                error,
            });
        }
    }
    *guard = Some((std::time::Instant::now(), rows.clone()));
    rows
}

/// 每个扫描点里有几个可用模型（由 [`report`] 汇总，同样带缓存）。
pub fn inventory() -> Vec<(PathBuf, usize)> {
    let rows = report();
    duration_models::directories()
        .into_iter()
        .map(|root| {
            let usable = rows
                .iter()
                .filter(|row| row.path.starts_with(&root))
                .filter(|row| row.usable > 0)
                .count();
            (root, usable)
        })
        .collect()
}


/// 让错误在多一处上下文时更好读。
pub(crate) fn unavailable() -> VoiceError {
    VoiceError::new(duration_models::MISSING)
}
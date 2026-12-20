//! 共享时长模型（`.dnni`）目录：SV2 声库自己不带时长模型时，从这里取。
//!
//! 安卓上放两个位置都会扫：
//!   1. `/sdcard/MySinger/models/duration`（用户可直接用文件管理器往里丢）
//!   2. 应用私有配置目录 `…/files/RynthV/models/duration`（转换器/自动复制用）

use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub const MISSING: &str = "没有找到时长模型";

/// 内置的共享目录（主目录），跟随 RynthV 数据根：
/// 安卓上就是 `…/Android/data/com.rynthv.mobile/files/RynthV/models/duration`，
/// 和 Voices / Projects / Export 三个文件夹并排。子目录会被递归扫描。
pub fn primary_directory() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        crate::platform::data_root().join("models").join("duration")
    }
    #[cfg(not(target_os = "android"))]
    {
        crate::platform::config_directory()
            .map(|root| root.join("models").join("duration"))
            .unwrap_or_else(|_| PathBuf::from("models").join("duration"))
    }
}

/// 老版本用过的 `MySinger/models/duration`，继续扫，避免用户白放一次。
pub fn legacy_directory() -> PathBuf {
    crate::platform::shared_storage_root()
        .join("MySinger")
        .join("models")
        .join("duration")
}

/// 应用私有目录，作为第三个扫描点。
pub fn private_directory() -> Option<PathBuf> {
    crate::platform::config_directory()
        .ok()
        .map(|root| root.join("models").join("duration"))
}

/// 建立目录（存在就跳过）。返回是否可用。
pub fn ensure() -> bool {
    let primary = primary_directory();
    let created = fs::create_dir_all(&primary).is_ok();
    let _ = fs::create_dir_all(legacy_directory());
    if let Some(private) = private_directory() {
        let _ = fs::create_dir_all(private);
    }
    created
}

/// 所有扫描点，已存在的排前面。
pub fn directories() -> Vec<PathBuf> {
    // 路径在一次运行里不会变，缓存住，避免界面每帧都去扫目录。
    static CACHED: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    if let Some(paths) = CACHED.get() {
        return paths.clone();
    }
    let paths = scan_directories();
    let _ = CACHED.set(paths.clone());
    paths
}

fn scan_directories() -> Vec<PathBuf> {
    // 时长模型不再随安装包内置：只扫描用户目录。
    let mut dirs = Vec::new();
    for candidate in [
        Some(primary_directory()),
        Some(legacy_directory()),
        private_directory(),
    ]
    .into_iter()
    .flatten()
    {
        if !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

/// 是否至少有一个 `.dnni` 或可选预测器模块。
pub fn available() -> bool {
    directories().iter().any(|root| {
        root.join("duration_predictor.wasm").is_file()
            || model_files(root).is_ok_and(|files| !files.is_empty())
    })
}

/// 递归收集 `root` 下所有 `.dnni`。目录不存在时返回空。
pub fn model_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    collect(root, &mut paths)?;
    paths.sort();
    Ok(paths)
}

fn collect(folder: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect(&path, paths)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dnni"))
        {
            paths.push(path);
        }
    }
    Ok(())
}

/// 把 `source` 复制进 `directory`，按内容去重，返回 (落盘路径, 是否新建)。
pub fn copy_into(source: &Path, directory: &Path) -> Result<(PathBuf, bool), String> {
    let bytes = fs::read(source)
        .map_err(|error| format!("读不到时长模型 {}：{error}", source.display()))?;
    fs::create_dir_all(directory).map_err(|error| {
        format!(
            "建不了时长模型目录 {}：{error}",
            directory.display()
        )
    })?;
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("dnni"))
            && entry.metadata().map_err(|error| error.to_string())?.len() == bytes.len() as u64
            && fs::read(&path).map_err(|error| error.to_string())? == bytes
        {
            return Ok((path, false));
        }
    }
    let identity = crate::synthesis::voice::content_hash_hex(&bytes);
    for suffix in 0_u64.. {
        let name = if suffix == 0 {
            format!("duration-{identity}.dnni")
        } else {
            format!("duration-{identity}-{suffix}.dnni")
        };
        let target = directory.join(name);
        match fs::read(&target) {
            Ok(existing) if existing == bytes => return Ok((target, false)),
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let temporary = target.with_extension("dnni.part");
                fs::write(&temporary, &bytes).map_err(|error| {
                    format!("写不进时长模型 {}：{error}", target.display())
                })?;
                fs::rename(&temporary, &target).map_err(|error| error.to_string())?;
                return Ok((target, true));
            }
            Err(error) => {
                return Err(format!(
                    "读不到时长模型 {}：{error}",
                    target.display()
                ));
            }
        }
    }
    unreachable!()
}

/// 把某个声库目录里散装的 `.dnni` 收进共享目录，返回新增数量。
pub fn import_from(root: &Path) -> Result<usize, String> {
    let target = primary_directory();
    let mut copied = 0;
    for path in model_files(root).map_err(|error| error.to_string())? {
        if crate::synthesis::voice::shared_duration::read(&path)
            .map(|models| models.is_empty())
            .unwrap_or(true)
        {
            continue;
        }
        copied += usize::from(copy_into(&path, &target)?.1);
    }
    Ok(copied)
}
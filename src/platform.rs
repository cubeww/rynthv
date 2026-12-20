//! Platform-specific locations for RynthV's persistent user configuration.

use std::path::{Path, PathBuf};

#[cfg(windows)]
mod windows;

/// 系统输入法桥（Android 用透明 EditText 接输入法，桌面端是空实现）。
pub mod ime;

/// 文件/消息对话框。桌面端直接用 rfd，Android 用本地垫片（见 android_dialog.rs）。
#[cfg(not(target_os = "android"))]
pub mod dialog {
    pub use rfd::*;
}

/// Android 存储权限：查询状态、跳系统授权页。
#[cfg(target_os = "android")]
pub mod permission {
    #[path = "android_permission.rs"]
    mod imp;
    pub use imp::*;
}

#[cfg(target_os = "android")]
pub mod dialog {
    #[path = "android_dialog.rs"]
    mod imp;
    pub use imp::*;
}

/// RynthV's saved model contexts use the user's roaming directory on Windows.
///
/// 安卓放在可见的数据根（`…/Android/data/com.rynthv.mobile/files/RynthV`），
/// 这样 `context.json` 能用文件管理器直接丢进去 / 拷出来，方便核对。
pub fn context_directory() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        windows::roaming_directory().map(|root| root.join("RynthV"))
    }
    #[cfg(target_os = "android")]
    {
        Ok(data_root())
    }
    #[cfg(all(not(windows), not(target_os = "android")))]
    {
        config_directory()
    }
}

/// The current user's configuration directory. Resource libraries are selected
/// separately and are never inferred from another platform's environment.
pub fn config_directory() -> Result<PathBuf, String> {
    config_root().map(|root| root.join("RynthV"))
}

#[cfg(windows)]
fn config_root() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "LOCALAPPDATA 未设置，无法定位用户配置目录。".into())
}

#[cfg(target_os = "linux")]
fn config_root() -> Result<PathBuf, String> {
    // XDG specifies that unset, empty, and relative values use $HOME/.config.
    if let Some(root) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Ok(root);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|home| home.join(".config"))
        .ok_or_else(|| "XDG_CONFIG_HOME 和 HOME 未设置为绝对路径，无法定位用户配置目录。".into())
}

// ---------------------------------------------------------------- Android
// Android 没有 $HOME / $XDG_CONFIG_HOME，配置目录取应用私有目录
// （Context.getFilesDir()），由启动时的 AndroidApp 提供。
#[cfg(target_os = "android")]
static ANDROID_FILES_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// 记录 Android 应用私有目录；必须在创建 App 之前调用一次。
#[cfg(target_os = "android")]
pub fn init_android(app: &android_activity::AndroidApp) {
    if let Some(path) = app.internal_data_path() {
        let _ = ANDROID_FILES_DIR.set(path.to_path_buf());
    }
    // 记下 JavaVM 与 Activity 指针：ndk-context 在某些 ROM 上没有初始化，
    // 直接问 AndroidApp 要最可靠（系统键盘桥就靠这两个指针）。
    ANDROID_VM.store(app.vm_as_ptr(), std::sync::atomic::Ordering::Relaxed);
    ANDROID_ACTIVITY.store(
        app.activity_as_ptr(),
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// JavaVM / Activity 的原始指针，由 `init_android` 填入。
#[cfg(target_os = "android")]
static ANDROID_VM: std::sync::atomic::AtomicPtr<std::ffi::c_void> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
#[cfg(target_os = "android")]
static ANDROID_ACTIVITY: std::sync::atomic::AtomicPtr<std::ffi::c_void> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// 取 (JavaVM, Activity) 原始指针，优先用启动时记下的那一份。
#[cfg(target_os = "android")]
pub fn android_handles() -> Option<(*mut std::ffi::c_void, *mut std::ffi::c_void)> {
    let vm = ANDROID_VM.load(std::sync::atomic::Ordering::Relaxed);
    let activity = ANDROID_ACTIVITY.load(std::sync::atomic::Ordering::Relaxed);
    if !vm.is_null() && !activity.is_null() {
        return Some((vm, activity));
    }
    let context = std::panic::catch_unwind(ndk_context::android_context).ok()?;
    Some((context.vm(), context.context()))
}

#[cfg(target_os = "android")]
fn config_root() -> Result<PathBuf, String> {
    ANDROID_FILES_DIR
        .get()
        .cloned()
        .ok_or_else(|| "Android 应用目录尚未初始化。".to_string())
}

/// Android 上的共享存储根目录，用于放声库、工程与导出结果。
#[cfg(target_os = "android")]
pub fn shared_storage_root() -> PathBuf {
    let external = PathBuf::from("/sdcard");
    if external.is_dir() {
        external
    } else {
        PathBuf::from("/storage/emulated/0")
    }
}

/// 把用户/历史遗留的相对路径补成绝对路径（手机上 CWD 是 `/`，
/// `storage/emulated/0/...` 少了开头的斜杠，后面拼 URI 就会失败）。
pub fn absolute(path: &std::path::Path) -> std::path::PathBuf {
    #[cfg(target_os = "android")]
    if !path.is_absolute() {
        let text = path.to_string_lossy().replace('\\', "/");
        return std::path::PathBuf::from(format!("/{}", text.trim_start_matches('/')));
    }
    path.to_path_buf()
}

/// 兜底写入目录：共享存储写不进去时改存这里（文件管理器仍可访问）。
#[cfg(target_os = "android")]
pub fn fallback_directory() -> PathBuf {
    let root = config_directory().unwrap_or_else(|_| PathBuf::from("/data/local/tmp"));
    let directory = root.join("export");
    let _ = std::fs::create_dir_all(&directory);
    directory
}

/// 设置里指定的「默认工程文件夹 / 默认保存文件夹」，启动时由偏好同步进来。
static PROJECT_OVERRIDE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
static EXPORT_OVERRIDE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// 同步设置里的两个默认文件夹（空字符串表示用内置默认）。
pub fn set_directory_overrides(project: Option<PathBuf>, export: Option<PathBuf>) {
    let normalize = |value: Option<PathBuf>| {
        value.filter(|path| !path.as_os_str().is_empty()).map(|path| {
            let path = absolute(&path);
            let _ = std::fs::create_dir_all(&path);
            path
        })
    };
    if let Ok(mut slot) = PROJECT_OVERRIDE.lock() {
        *slot = normalize(project);
    }
    if let Ok(mut slot) = EXPORT_OVERRIDE.lock() {
        *slot = normalize(export);
    }
}

/// 用户在设置里挑的默认工程文件夹。
pub fn project_override() -> Option<PathBuf> {
    PROJECT_OVERRIDE
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
}

/// 用户在设置里挑的默认导出文件夹。
pub fn export_override() -> Option<PathBuf> {
    EXPORT_OVERRIDE.lock().ok().and_then(|slot| slot.clone())
}

/// RynthV 数据根目录（Voices / Dictionaries / Projects / Export 的父目录）。
///
/// 优先用共享存储 `/sdcard/RynthV`；鸿蒙等系统上没给「所有文件访问」时那里
/// 建不了也写不进，就往应用外部目录退（`Android/data/.../files/RynthV`），
/// 再不行退到应用私有目录。探测结果带缓存，但每次会先验证还能不能写。
#[cfg(target_os = "android")]
static DATA_ROOT: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// 真正写一个探针文件来判断目录可用（`create_dir_all` 成功不代表能写）。
#[cfg(target_os = "android")]
fn writable_directory(directory: &Path) -> bool {
    if std::fs::create_dir_all(directory).is_err() {
        return false;
    }
    let probe = directory.join(".rynthv-write-test");
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "android")]
fn detect_data_root() -> PathBuf {
    // 鸿蒙上 `/sdcard` 这个符号链接常常能读不能写，但真实路径
    // `/storage/emulated/0` 是好的，所以两条都试。
    let mut candidates = vec![PathBuf::from("/sdcard/RynthV")];
    const REAL: &str = "/storage/emulated/0/RynthV";
    if !candidates.iter().any(|path| path == Path::new(REAL)) {
        candidates.push(PathBuf::from(REAL));
    }
    candidates.push(shared_storage_root().join("RynthV"));
    if let Some(log) = crate::android_entry::log_path() {
        if let Some(parent) = log.parent() {
            candidates.push(parent.join("RynthV"));
        }
    }
    if let Ok(config) = config_directory() {
        candidates.push(config.join("RynthV"));
    }
    candidates.push(PathBuf::from("/data/local/tmp/RynthV"));
    for candidate in candidates {
        if writable_directory(&candidate) {
            if candidate != shared_storage_root().join("RynthV") {
                crate::android_entry::log(format!(
                    "共享存储 RynthV 目录不可写，声库与工程改用：{}",
                    candidate.display()
                ));
            }
            return candidate;
        }
        crate::android_entry::log(format!("数据目录不可用：{}", candidate.display()));
    }
    PathBuf::from("/data/local/tmp/RynthV")
}

/// 取可用的数据根目录（带缓存 + 可用性复检）。
#[cfg(target_os = "android")]
pub fn data_root() -> PathBuf {
    if let Ok(slot) = DATA_ROOT.lock() {
        if let Some(cached) = slot.as_ref() {
            if writable_directory(cached) {
                return cached.clone();
            }
        }
    }
    let found = detect_data_root();
    if let Ok(mut slot) = DATA_ROOT.lock() {
        *slot = Some(found.clone());
    }
    found
}

/// 强制重新探测（用户刚在设置里给了「所有文件访问」时调用）。
#[cfg(target_os = "android")]
pub fn refresh_data_root() -> PathBuf {
    if let Ok(mut slot) = DATA_ROOT.lock() {
        *slot = None;
    }
    data_root()
}

/// 内置的标准文件夹（首次启动就建好，用户直接往里丢文件）。
#[cfg(target_os = "android")]
pub fn standard_folders() -> [(&'static str, &'static str); 5] {
    [
        ("Voices", "歌手声库放在这里：每个歌手一个文件夹（内含 voice.nofs / profile.png）"),
        ("Dictionaries", "发音词典放在这里：把 clf-data 词典文件夹整个拷进来"),
        ("Projects", "工程文件（.svp / .ust / .ustx / .vsqx / .mid）默认存在这里"),
        ("Export", "导出的音频文件默认写在这里"),
        (
            "models/duration",
            "SV2 时长模型（.dnni）放在这里，缺 duration 的声库会自动取一个兼容的",
        ),
    ]
}

/// 建好 RynthV 下的四个标准文件夹，并放一份说明。
#[cfg(target_os = "android")]
pub fn ensure_standard_folders() {
    let root = refresh_data_root();
    let mut made = Vec::new();
    for (name, hint) in standard_folders() {
        let path = root.join(name);
        match std::fs::create_dir_all(&path) {
            Ok(()) => made.push(format!("{name}（{hint}）")),
            Err(error) => crate::android_entry::log(format!(
                "标准文件夹：{name} 建不了：{error}"
            )),
        }
    }
    let readme = root.join("说明.txt");
    if !readme.exists() {
        let body = "RynthV Mobile 文件夹说明\n\n\
Voices/        歌手声库。每个歌手一个文件夹，里面放 voice.nofs（SV1）或 SV2 声库目录。\n\
Dictionaries/  发音词典（clf-data）。\n\
Projects/      工程文件默认保存位置。\n\
Export/        导出音频默认输出位置。\n\
models/duration/   SV2 时长模型（.dnni）。\n\n\
这两处都可以在「设置 → 常规 → 文件夹」里改。\n";
        let _ = std::fs::write(&readme, body);
    }
    crate::android_entry::log(format!(
        "标准文件夹已就绪：{}（新建 {} 个）",
        root.display(),
        made.len()
    ));
}

/// 导出默认目录：设置里指定过就用它，否则 /sdcard/RynthV/Export。
#[cfg(target_os = "android")]
pub fn default_export_directory() -> PathBuf {
    if let Some(path) = export_override() {
        return path;
    }
    let directory = data_root().join("Export");
    if std::fs::create_dir_all(&directory).is_ok() {
        return directory;
    }
    fallback_directory()
}

/// 内置声库目录（放了声库的地方）。
#[cfg(target_os = "android")]
pub fn builtin_voices_directory() -> PathBuf {
    data_root().join("Voices")
}

/// 内置词典目录。
#[cfg(target_os = "android")]
pub fn builtin_dictionaries_directory() -> PathBuf {
    data_root().join("Dictionaries")
}

/// 工程默认目录：设置里的优先，其次 /sdcard/RynthV/Projects，再退回共享根。
#[cfg(target_os = "android")]
pub fn project_directory() -> PathBuf {
    if let Some(path) = project_override() {
        return path;
    }
    let projects = data_root().join("Projects");
    if std::fs::create_dir_all(&projects).is_ok() {
        return projects;
    }
    data_root()
}

/// 保存工程：写到默认目录，文件名沿用工程名。
#[cfg(target_os = "android")]
pub fn android_save_path(name: &str) -> PathBuf {
    let directory = project_directory();
    let candidate = directory.join(name);
    if candidate.extension().is_none() {
        candidate.with_extension("svp")
    } else {
        candidate
    }
}

/// 打开工程：取默认目录里最近修改的 .svp。
#[cfg(target_os = "android")]
pub fn android_open_path() -> Option<PathBuf> {
    let mut entries: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(project_directory()).ok()?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("svp") {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        entries.push((modified, path));
    }
    entries.sort_by(|left, right| right.0.cmp(&left.0));
    entries.into_iter().next().map(|(_, path)| path)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
fn config_root() -> Result<PathBuf, String> {
    Err("当前平台尚未支持用户配置目录。".into())
}

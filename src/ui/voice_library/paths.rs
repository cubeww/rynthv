use std::path::Path;

use super::{error_label, text, weak};
use crate::app::App;
use eframe::egui::*;

pub fn settings(app: &mut App, ui: &mut Ui) {
    text(ui, RichText::new("歌声资源").strong());
    text(ui, "SV2 声库根目录（databases）");
    path_label(ui, app.synthesis.library.settings.databases.as_deref());
    ui.horizontal(|ui| {
        if ui.button("选择 SV2 databases…").clicked() {
            choose_databases(app);
        }
        if ui
            .add_enabled(
                !app.synthesis.library.is_scanning()
                    && app.synthesis.library.settings.has_databases(),
                Button::new("重新扫描"),
            )
            .clicked()
        {
            app.synthesis.rescan_voices();
        }
    });
    ui.add_space(8.0);
    text(ui, "SV1 原生声库根目录（databases）");
    path_label(ui, app.synthesis.library.settings.sv1_databases.as_deref());
    if ui.button("选择 SV1 databases…").clicked() {
        choose_sv1_databases(app);
    }
    ui.add_space(8.0);
    text(ui, "发音词典目录（clf-data）");
    path_label(ui, app.synthesis.dictionaries().as_deref());
    if ui.button("选择词典目录…").clicked() {
        choose_dictionaries(app);
    }
    if let Some(error) = app.synthesis.library.settings_error() {
        error_label(ui, error);
    }
    weak(
        ui,
        "请手动选择资源目录。路径和所选歌声会自动保存，下次启动恢复。",
    );
    #[cfg(target_os = "android")]
    android_entries(app, ui);
}

/// Android 侧的三个目录槽位，供路径框和文件管理器回调共享。
#[cfg(target_os = "android")]
mod slot {
    pub const SV2: u8 = 1;
    pub const SV1: u8 = 2;
    pub const DICT: u8 = 3;
}

/// 点了「文件管理器」之后等回调的槽位。
#[cfg(target_os = "android")]
static PENDING_SLOT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// 文件管理器/权限申请的一次性提示。
#[cfg(target_os = "android")]
static NOTICE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[cfg(target_os = "android")]
static AUTODETECTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 扫 `/sdcard` 顶层，猜哪一层是声库根：
/// - 子目录里直接躺着 `.nofs` → SV1 根；
/// - 子目录名是 36 位 UUID → SV2 databases 根。
#[cfg(target_os = "android")]
fn autodetect() -> (Option<std::path::PathBuf>, Option<std::path::PathBuf>) {
    let root = crate::platform::shared_storage_root();
    let mut sv1 = None;
    let mut sv2 = None;
    let Ok(entries) = std::fs::read_dir(&root) else {
        return (None, None);
    };
    for entry in entries.flatten().take(200) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if has_nofs(&path) {
            sv1.get_or_insert(path);
            continue;
        }
        let Ok(children) = std::fs::read_dir(&path) else {
            continue;
        };
        let mut nofs_inside = false;
        let mut uuid_like = 0usize;
        for child in children.flatten().take(200) {
            let child_path = child.path();
            if !child_path.is_dir() {
                continue;
            }
            if has_nofs(&child_path) {
                nofs_inside = true;
            }
            if child.file_name().to_string_lossy().len() == 36 {
                uuid_like += 1;
            }
        }
        if nofs_inside {
            sv1.get_or_insert(path);
        } else if uuid_like > 0 {
            sv2.get_or_insert(path);
        }
    }
    (sv1, sv2)
}

#[cfg(target_os = "android")]
fn has_nofs(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries.flatten().take(64).any(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("nofs"))
            })
        })
        .unwrap_or(false)
}

/// 一个目录下面有几层里含 `.nofs`（用来判断内置 Voices 里有没有声库）。
#[cfg(target_os = "android")]
fn voices_inside(root: &std::path::Path) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    entries
        .flatten()
        .take(200)
        .filter(|entry| entry.path().is_dir() && has_nofs(&entry.path()))
        .count()
}

#[cfg(target_os = "android")]
fn take_notice() -> Option<String> {
    NOTICE.lock().ok().and_then(|mut notice| notice.take())
}

#[cfg(target_os = "android")]
fn set_notice(message: impl Into<String>) {
    if let Ok(mut notice) = NOTICE.lock() {
        *notice = Some(message.into());
    }
}

/// Android：目录选择走系统文件管理器（SAF），路径框仍可手填兜底。
#[cfg(target_os = "android")]
fn android_entries(app: &mut App, ui: &mut Ui) {
    use std::sync::atomic::Ordering;

    // 先收文件管理器的结果，再画输入框，本帧就能显示新路径。
    if let Some(result) = crate::platform::permission::take_picked() {
        let target = PENDING_SLOT.swap(0, Ordering::SeqCst);
        match result {
            Ok(path) => {
                let path = crate::platform::permission::normalize(&path);
                let buffer = std::path::PathBuf::from(&path);
                match target {
                    slot::SV2 => app.synthesis.set_databases(buffer),
                    slot::SV1 => app.synthesis.set_sv1_databases(buffer),
                    slot::DICT => app.synthesis.set_dictionaries(buffer),
                    _ => {}
                }
                set_notice(format!("已选择：{path}"));
            }
            Err(error) => set_notice(error),
        }
    }

    ui.add_space(12.0);
    text(ui, RichText::new("安装声库包").strong());
    weak(
        ui,
        "支持 Synthesizer V 的 .svpk 和 .sfpk 包：选中后自动解压到 Voices 并重新扫描。",
    );
    ui.horizontal(|ui| {
        if ui.button("安装声库包…").clicked() {
            app.browser = Some(crate::ui::file_browser::FileBrowser::voice_package());
        }
        if let Some(install) = app.voice_install.as_ref() {
            weak(ui, install.status());
        }
    });
    ui.add_space(12.0);
    text(ui, RichText::new("Android：目录选择").strong());
    weak(
        ui,
        "点「选择目录…」在应用内浏览并选中文件夹；「文件管理器…」走系统选择器作备选。",
    );

    // 自动识别一次：很多机型上 checkSelfPermission 与实际可读性不一致，
    // 干脆扫一遍 /sdcard 顶层，直接把像声库根的目录填进去。
    if !AUTODETECTED.swap(true, Ordering::SeqCst)
        && app.synthesis.library.settings.sv1_databases.is_none()
        && app.synthesis.library.settings.databases.is_none()
    {
        let (detected_sv1, sv2) = autodetect();
        // 内置 Voices 里确实有歌手时优先用它（用户按向导把声库放进去的）。
        let builtin = crate::platform::builtin_voices_directory();
        let sv1 = if voices_inside(&builtin) > 0 {
            Some(builtin.clone())
        } else {
            detected_sv1
        };
        let mut found = Vec::new();
        if let Some(path) = sv1.clone() {
            app.synthesis.set_sv1_databases(path.clone());
            found.push(format!("SV1 = {}", path.display()));
        }
        if let Some(path) = sv2.clone() {
            app.synthesis.set_databases(path.clone());
            found.push(format!("SV2 = {}", path.display()));
        }
        if found.is_empty() {
            // 没找到就用内置 Voices：路径先摆正，用户往里放东西再扫描就有。
            app.synthesis.set_sv1_databases(builtin.clone());
            crate::android_entry::log(format!(
                "自动识别声库：没找到，已指向内置目录 {}",
                builtin.display()
            ));
            set_notice(format!(
                "声库目录：{}（目前是空的，把歌手文件夹放进去）",
                builtin.display()
            ));
        } else {
            crate::android_entry::log(format!("自动识别声库：{}", found.join("；")));
            set_notice(format!("自动识别到声库：{}", found.join("；")));
        }
    }

    // 权限状态按“实际能不能读 /sdcard”判断：这台机器上 checkSelfPermission
    // 报未授予，但文件其实读得到。
    let granted = crate::platform::permission::has_storage_permission()
        || std::fs::read_dir(crate::platform::shared_storage_root()).is_ok();
    if granted {
        ui.colored_label(Color32::from_rgb(120, 200, 120), "存储权限：可以读取 /sdcard");
    } else {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "存储权限：未授予 —— 现在读不了 /sdcard，声库扫描必然失败",
        );
        if ui.button("申请存储权限").clicked() {
            match crate::platform::permission::request_storage_permission() {
                Ok(()) => set_notice("已请求存储权限，请在弹出的对话框里点允许"),
                Err(error) => set_notice(format!("请求失败：{error}")),
            }
        }
        if let Some(result) = crate::platform::permission::permission_result() {
            weak(ui, &format!("上次授权结果代码：{result}（0 = 允许）"));
        }
        weak(
            ui,
            "没弹窗就手动开：设置 → 应用 → RynthV → 权限 → 存储/文件和媒体 → 允许。授权后回来点“重新扫描”。",
        );
    }

    if let Some(notice) = take_notice() {
        weak(ui, &notice);
    }

    let root = crate::platform::shared_storage_root().display().to_string();
    text(ui, "SV2 databases");
    path_label(ui, app.synthesis.library.settings.databases.as_deref());
    folder_buttons(
        app,
        ui,
        slot::SV2,
        super::super::file_browser::Folder::Databases,
        &format!("{root}/…/databases"),
        "SV2 声库根目录",
    );

    text(ui, "SV1 databases");
    path_label(ui, app.synthesis.library.settings.sv1_databases.as_deref());
    folder_buttons(
        app,
        ui,
        slot::SV1,
        super::super::file_browser::Folder::Sv1Databases,
        &format!("{root}/MySinger"),
        "SV1 原生声库根目录",
    );

    text(ui, "发音词典（clf-data）");
    path_label(ui, app.synthesis.dictionaries().as_deref());
    folder_buttons(
        app,
        ui,
        slot::DICT,
        super::super::file_browser::Folder::Dictionaries,
        &format!("{root}/…/clf-data"),
        "发音词典目录",
    );

    text(ui, "时长模型（SV2 / duration）");
    duration_models_section(ui);
}

/// 共享时长模型：SV2 声库自己不带 duration 时，从这里取一个兼容的。
fn duration_models_section(ui: &mut Ui) {
    let primary = crate::synthesis::duration_models::primary_directory();
    path_label(ui, Some(primary.as_path()));
    ui.horizontal(|ui| {
        if ui.button("建立文件夹").clicked() {
            let ok = crate::synthesis::duration_models::ensure();
            set_notice(if ok {
                "已建立时长模型目录，把 .dnni 复制进去即可".to_owned()
            } else {
                "建不了目录，检查存储权限".to_owned()
            });
        }
        if ui.button("重新扫描").clicked() {
            let usable = crate::synthesis::voice::shared_duration::rescan();
            set_notice(format!("扫到 {usable} 个可用时长模型"));
        }
    });
    let inventory = crate::synthesis::voice::duration_inventory();
    for (root, count) in inventory {
        let files = crate::synthesis::duration_models::model_files(&root)
            .map(|files| files.len())
            .unwrap_or(0);
        let color = if count > 0 {
            Color32::from_rgb(120, 200, 120)
        } else {
            ui.visuals().weak_text_color()
        };
        ui.colored_label(
            color,
            format!("{}：{files} 个 .dnni，识别可用 {count} 个", root.display()),
        );
    }
    // 每个文件的识别结果与原因：为什么某一个 .dnni 没被认出来，这里直接看得到。
    let reports = crate::synthesis::voice::duration_report();
    if !reports.is_empty() {
        CollapsingHeader::new("查看每个文件的识别结果")
            .default_open(false)
            .show(ui, |ui| {
                for row in &reports {
                    let name = row
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| row.path.display().to_string());
                    if row.usable > 0 {
                        ui.colored_label(
                            Color32::from_rgb(120, 200, 120),
                            format!("✓ {name}（{0} 个可用子模型）", row.usable),
                        );
                    } else {
                        ui.colored_label(
                            Color32::from_rgb(220, 140, 140),
                            format!(
                                "✗ {name}：{}",
                                row.error.as_deref().unwrap_or("识别失败")
                            ),
                        );
                    }
                }
            });
    }
    weak(
        ui,
        "放 .dnni 文件即可，子目录也会扫。安卓内置位置是 RynthV 数据根下的 models/duration\
（一般是 Android/data/com.rynthv.mobile/files/RynthV/models/duration）；\
SV2 声库缺时长模型时会自动挑一个兼容的。",
    );
}

/// 目录选择：首选应用内浏览器（手机上一定弹得出来），系统文件管理器作备选。
#[cfg(target_os = "android")]
fn folder_buttons(
    app: &mut App,
    ui: &mut Ui,
    slot: u8,
    folder: crate::ui::file_browser::Folder,
    hint: &str,
    _label: &str,
) {
    use std::sync::atomic::Ordering;
    ui.horizontal(|ui| {
        if ui.button("选择目录…").clicked() {
            app.browser = Some(crate::ui::file_browser::FileBrowser::folder(folder));
        }
        if ui.button("文件管理器…").clicked() {
            PENDING_SLOT.store(slot, Ordering::SeqCst);
            match crate::platform::permission::pick_directory() {
                Ok(()) => set_notice("已打开系统目录选择器"),
                Err(error) => set_notice(format!("打不开文件管理器：{error}")),
            }
            ui.ctx().request_repaint();
        }
    });
    weak(ui, hint);
}

pub(super) fn choose_databases(app: &mut App) {
    if let Some(path) =
        folder_dialog(app.synthesis.library.settings.databases.as_deref()).pick_folder()
    {
        app.synthesis.set_databases(path);
    }
}

pub(super) fn choose_sv1_databases(app: &mut App) {
    if let Some(path) =
        folder_dialog(app.synthesis.library.settings.sv1_databases.as_deref()).pick_folder()
    {
        app.synthesis.set_sv1_databases(path);
    }
}

pub(super) fn directory_menu(app: &mut App, ui: &mut Ui) {
    if ui.button("SV2 声库目录…").clicked() {
        ui.close();
        choose_databases(app);
    }
    if ui.button("SV1 原生声库目录…").clicked() {
        ui.close();
        choose_sv1_databases(app);
    }
}

pub(super) fn choose_dictionaries(app: &mut App) {
    if let Some(path) = folder_dialog(app.synthesis.dictionaries().as_deref()).pick_folder() {
        app.synthesis.set_dictionaries(path);
    }
}

fn path_label(ui: &mut Ui, path: Option<&Path>) {
    match path {
        Some(path) => weak(ui, path.display().to_string()),
        None => weak(ui, "尚未指定"),
    }
}

fn folder_dialog(path: Option<&Path>) -> crate::platform::dialog::FileDialog {
    let dialog = crate::platform::dialog::FileDialog::new();
    match path {
        Some(path) => dialog.set_directory(path),
        None => dialog,
    }
}

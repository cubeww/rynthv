//! 首次启动的配置向导：告诉用户声库、词典放哪，顺手把默认文件夹设好。
//!
//! 步骤固定在 [`Step`] 里，`App::guide` 保存当前步骤；跳过或走完写
//! `preferences.guide_done`，以后不再自动弹。

use crate::{app::App, ui::{file_browser::Folder, theme::*}};

#[cfg(target_os = "android")]
use crate::ui::file_browser::FileBrowser;
use eframe::egui::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Welcome,
    Storage,
    Voices,
    Dictionaries,
    Folders,
    Done,
}

impl Step {
    const ALL: [Self; 6] = [
        Self::Welcome,
        Self::Storage,
        Self::Voices,
        Self::Dictionaries,
        Self::Folders,
        Self::Done,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|step| *step == self).unwrap_or(0)
    }

    fn next(self) -> Self {
        Self::ALL[(self.index() + 1).min(Self::ALL.len() - 1)]
    }

    fn previous(self) -> Self {
        Self::ALL[self.index().saturating_sub(1)]
    }

    fn title(self) -> &'static str {
        match self {
            Self::Welcome => "欢迎使用 RynthV Mobile",
            Self::Storage => "第一步：存储与文件夹",
            Self::Voices => "第二步：放声库",
            Self::Dictionaries => "第三步：放发音词典",
            Self::Folders => "第四步：默认文件夹",
            Self::Done => "全部就绪",
        }
    }
}

pub struct Guide {
    pub step: Step,
    /// 「不再自动显示」的草稿，完成时写进偏好。
    quiet: bool,
}

impl Default for Guide {
    fn default() -> Self {
        Self {
            step: Step::Welcome,
            quiet: true,
        }
    }
}

pub fn open(app: &mut App) {
    app.guide = Some(Guide::default());
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut guide) = app.guide.take() else {
        return;
    };
    let width = (ctx.content_rect().width() - 36.0).clamp(260.0, 520.0);
    // 手机上步骤多，正文可能比屏幕高，整体滚动。
    let max_height = (ctx.content_rect().height() - 120.0).max(220.0);
    let mut back = false;
    let mut skip = false;
    let mut finish = false;

    Modal::new(Id::new("guide-modal"))
        .backdrop_color(Color32::from_black_alpha(160))
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(55, 55, 57))
                .stroke(Stroke::new(1.0, Color32::from_rgb(73, 72, 76)))
                .corner_radius(6)
                .inner_margin(18),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(6.0, 8.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(guide.step.title())
                        .font(section_title_font())
                        .size(16.0),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}/{}",
                            guide.step.index() + 1,
                            Step::ALL.len()
                        ))
                        .size(11.0)
                        .color(MUTED),
                    );
                });
            });

            ScrollArea::vertical()
                .id_salt("guide-body")
                .max_height(max_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    match guide.step {
                        Step::Welcome => welcome(ui),
                        Step::Storage => storage(app, ui),
                        Step::Voices => voices(app, ui),
                        Step::Dictionaries => dictionaries(app, ui),
                        Step::Folders => folders(app, ui),
                        Step::Done => done(app, ui, &mut guide.quiet),
                    }
                });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if guide.step != Step::Welcome {
                    if ui
                        .add(Button::new("← 上一步").min_size(vec2(88.0, 32.0)))
                        .clicked()
                    {
                        back = true;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if guide.step == Step::Done {
                        "开始使用"
                    } else {
                        "下一步 →"
                    };
                    if ui
                        .add(
                            Button::new(RichText::new(label).color(CANVAS))
                                .fill(GREEN)
                                .min_size(vec2(104.0, 32.0)),
                        )
                        .clicked()
                    {
                        finish = true;
                    }
                    if guide.step != Step::Done
                        && ui
                            .add(Button::new("跳过").min_size(vec2(64.0, 32.0)))
                            .clicked()
                    {
                        skip = true;
                    }
                });
            });
        });

    if back {
        guide.step = guide.step.previous();
    }
    if skip {
        app.preferences.guide_done = true;
        ctx.request_repaint();
        return;
    }
    if finish {
        if guide.step == Step::Done {
            app.preferences.guide_done = guide.quiet;
            app.status = "配置完成，可以开始建工程了".into();
            ctx.request_repaint();
            return;
        }
        guide.step = guide.step.next();
        ctx.request_repaint();
    }
    app.guide = Some(guide);
}

fn welcome(ui: &mut Ui) {
    para(
        ui,
        "RynthV 是一个歌声合成器：写好音符和歌词，让它用你选的歌手唱出来。",
    );
    ui.add_space(4.0);
    bullet(ui, "第一步", "确认存储权限，认识 /sdcard/RynthV 里的四个文件夹。");
    bullet(ui, "第二步", "把歌手声库放进 Voices，应用会自动认出来。");
    bullet(ui, "第三步", "把发音词典放进 Dictionaries（可选，中文更准）。");
    bullet(ui, "第四步", "设好工程和导出的默认位置，之后就不用每次找路径。");
    ui.add_space(6.0);
    weak(
        ui,
        "这些设置以后都能在「设置 → 常规」里改，随时可以点菜单「其他 → 使用向导」重新走一遍。",
    );
}

fn storage(app: &mut App, ui: &mut Ui) {
    let root = crate::platform::shared_storage_root().join("RynthV");
    para(
        ui,
        "RynthV 的所有素材都放在共享存储的 RynthV 文件夹里，不占应用私有空间，别的应用也能访问。",
    );
    ui.add_space(4.0);
    mono(ui, &root.display().to_string());
    #[cfg(target_os = "android")]
    {
        let readable = crate::platform::permission::has_storage_permission()
            || std::fs::read_dir(crate::platform::shared_storage_root()).is_ok();
        if readable {
            ui.colored_label(Color32::from_rgb(120, 200, 120), "存储权限：可以读写 /sdcard");
        } else {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "存储权限：未授予 —— 现在读不了 /sdcard，声库扫描会失败",
            );
            if ui.button("申请存储权限").clicked() {
                match crate::platform::permission::request_storage_permission() {
                    Ok(()) => app.status = "已请求存储权限，请在弹窗里点允许".into(),
                    Err(error) => app.status = format!("请求失败：{error}"),
                }
            }
            weak(
                ui,
                "没弹窗就手动开：设置 → 应用 → RynthV → 权限 → 存储 / 文件和媒体 → 允许。",
            );
        }
        ui.add_space(4.0);
        if crate::platform::permission::has_all_files_access() {
            ui.colored_label(Color32::from_rgb(120, 200, 120), "所有文件访问：已允许");
        } else {
            ui.horizontal(|ui| {
                ui.label(RichText::new("所有文件访问：未允许").color(MUTED));
                if ui.button("去授权").clicked() {
                    match crate::platform::permission::request_all_files_access() {
                        Ok(()) => app.status = "已打开授权页，勾选 RynthV 后返回".into(),
                        Err(error) => app.status = format!("打不开授权页：{error}"),
                    }
                }
            });
            weak(
                ui,
                "Android 11 以上读不到 /sdcard 时，在系统设置里给 RynthV 打开「所有文件访问」。",
            );
        }
    }
    ui.add_space(6.0);
    weak(ui, "四个标准文件夹（点一下可以重建）：");
    #[cfg(target_os = "android")]
    for (name, hint) in crate::platform::standard_folders() {
        let path = root.join(name);
        let exists = path.is_dir();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("{name}/"))
                    .color(if exists { TEXT } else { MUTED })
                    .strong(),
            );
            ui.label(RichText::new(hint).size(11.0).color(MUTED));
        });
    }
    if ui.button("重新建立文件夹").clicked() {
        #[cfg(target_os = "android")]
        {
            crate::platform::ensure_standard_folders();
            app.status = "已重新建立 RynthV 文件夹".into();
        }
    }
}

fn voices(app: &mut App, ui: &mut Ui) {
    #[cfg(target_os = "android")]
    let builtin = crate::platform::builtin_voices_directory();
    #[cfg(not(target_os = "android"))]
    let builtin = std::path::PathBuf::new();

    para(
        ui,
        "每个歌手就是一个文件夹。把下载到的歌手文件夹整个拷进下面的 Voices 里就行，不要改文件夹里的文件。",
    );
    ui.add_space(4.0);
    mono(ui, &builtin.display().to_string());
    ui.add_space(4.0);
    weak(
        ui,
        "SV1 声库的特征是文件夹里有 voice.nofs 和 profile.png；SV2 声库是一串 UUID 目录，也可以直接放在 Voices 下。",
    );

    ui.add_space(6.0);
    let scanning = app.synthesis.library.is_scanning();
    let count = app
        .synthesis
        .library
        .catalog()
        .map(|catalog| catalog.entries.len())
        .unwrap_or(0);
    if scanning {
        ui.label(RichText::new("正在扫描声库…").color(MUTED));
    } else if count > 0 {
        ui.colored_label(Color32::from_rgb(120, 200, 120), format!("已识别 {count} 位歌手"));
    } else {
        ui.colored_label(
            Color32::from_rgb(218, 142, 126),
            "还没有识别到歌手 —— 把声库放进去后点「重新扫描」",
        );
    }
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(!scanning, Button::new("重新扫描"))
            .clicked()
        {
            app.synthesis.rescan_voices();
        }
        if ui.button("换成别的目录…").clicked() {
            choose(app, Folder::Sv1Databases, Some(builtin.clone()));
        }
    });
    if let Some(path) = app.synthesis.library.settings.sv1_databases.as_ref() {
        weak(ui, &format!("当前扫描目录：{}", path.display()));
    }
    ui.add_space(4.0);
    weak(
        ui,
        "如果声库放在别处（比如 /sdcard/Mysinger），用上面的「换成别的目录…」指过去即可。",
    );
}

fn dictionaries(app: &mut App, ui: &mut Ui) {
    #[cfg(target_os = "android")]
    let builtin = crate::platform::builtin_dictionaries_directory();
    #[cfg(not(target_os = "android"))]
    let builtin = std::path::PathBuf::new();

    para(
        ui,
        "发音词典决定一个字怎么发音。词典不再随安装包内置，需要把 clf-data 文件夹放到手机上；放好后会自动识别，不用手动选。",
    );
    ui.add_space(4.0);
    mono(ui, &builtin.display().to_string());
    ui.add_space(4.0);
    weak(
        ui,
        "把 clf-data 整个文件夹拷贝到 RynthV/Dictionaries 里即可（选中 Dictionaries 本身或在下面选中 clf-data 都行）。",
    );
    ui.add_space(6.0);
    if let Some(path) = app.synthesis.dictionaries() {
        weak(ui, &format!("当前词典目录：{}", path.display()));
    } else {
        ui.label(RichText::new("尚未指定词典目录").color(MUTED));
    }
    if ui.button("选择词典目录…").clicked() {
        choose(app, Folder::Dictionaries, Some(builtin.clone()));
    }
}

fn folders(app: &mut App, ui: &mut Ui) {
    para(
        ui,
        "设好这两个目录，之后保存工程、导出音频都不用再翻文件夹。",
    );
    ui.add_space(4.0);
    let project_hint = "未设置：用内置 RynthV/Projects";
    let export_hint = "未设置：用内置 RynthV/Export";
    let (pick_project, clear_project) = folder_line(
        ui,
        "默认工程文件夹",
        &app.preferences.project_dir,
        project_hint,
    );
    if pick_project {
        choose(app, Folder::Project, None);
    } else if clear_project {
        app.preferences.project_dir.clear();
    }
    ui.add_space(4.0);
    let (pick_export, clear_export) = folder_line(
        ui,
        "默认导出文件夹",
        &app.preferences.export_dir,
        export_hint,
    );
    if pick_export {
        choose(app, Folder::Export, None);
    } else if clear_export {
        app.preferences.export_dir.clear();
    }
    ui.add_space(8.0);
    para(ui, "界面缩放：字太小或太大可以在这里一次性调好。");
    let mut percent = app.preferences.zoom * 100.0;
    ui.spacing_mut().slider_width = ui.available_width().max(60.0);
    if ui
        .add(Slider::new(&mut percent, 60.0..=150.0).step_by(5.0).suffix("%"))
        .changed()
    {
        app.preferences.zoom = percent / 100.0;
        ui.ctx().set_zoom_factor(app.preferences.zoom);
    }
}

fn done(app: &mut App, ui: &mut Ui, quiet: &mut bool) {
    let voices = app
        .synthesis
        .library
        .catalog()
        .map(|catalog| catalog.entries.len())
        .unwrap_or(0);
    let rows = [
        ("存储", "/sdcard/RynthV 可读写".to_string()),
        ("声库", format!("已识别 {voices} 位歌手")),
        (
            "词典",
            app.synthesis
                .dictionaries()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "未找到（请把 clf-data 放到 RynthV/Dictionaries）".into()),
        ),
        (
            "工程文件夹",
            if app.preferences.project_dir.is_empty() {
                "内置 RynthV/Projects".into()
            } else {
                app.preferences.project_dir.clone()
            },
        ),
        (
            "导出文件夹",
            if app.preferences.export_dir.is_empty() {
                "内置 RynthV/Export".into()
            } else {
                app.preferences.export_dir.clone()
            },
        ),
    ];
    for (name, value) in rows {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{name}：")).color(MUTED));
            ui.label(RichText::new(value).color(TEXT));
        });
    }
    ui.add_space(6.0);
    para(
        ui,
        "接下来：菜单「文件 → 新建工程」，在钢琴窗双击空白处创建音符，选中音符后长按 → 「批量编辑歌词…」写词，也可以切成整轨一次铺完。",
    );
    ui.add_space(4.0);
    ui.checkbox(quiet, "以后不再自动显示这个向导");
}

fn para(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).color(TEXT)).wrap());
}

fn bullet(ui: &mut Ui, name: &str, text: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{name}：")).color(GREEN).strong());
        ui.label(RichText::new(text).color(TEXT));
    });
}

fn weak(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).size(11.0).color(MUTED)).wrap());
}

fn mono(ui: &mut Ui, text: &str) {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, MUTED))
        .corner_radius(3)
        .inner_margin(6)
        .show(ui, |ui| {
            ui.add(
                Label::new(RichText::new(text).monospace().size(11.5).color(TEXT))
                    .wrap()
                    .selectable(false),
            );
        });
}

/// 返回 (是否点了「选择」, 是否点了「用默认」)。
fn folder_line(ui: &mut Ui, label: &str, value: &str, hint: &str) -> (bool, bool) {
    ui.label(RichText::new(label).color(MUTED));
    let shown = if value.trim().is_empty() {
        hint.to_string()
    } else {
        value.to_string()
    };
    ui.add(
        Label::new(
            RichText::new(shown)
                .size(11.5)
                .color(if value.trim().is_empty() { MUTED } else { TEXT }),
        )
        .wrap(),
    );
    let mut pick = false;
    let mut clear = false;
    ui.horizontal(|ui| {
        if ui.button("选择…").clicked() {
            pick = true;
        }
        if !value.trim().is_empty() && ui.button("用默认").clicked() {
            clear = true;
        }
    });
    (pick, clear)
}

/// 选目录：Android 走应用内浏览器，桌面走系统对话框。
fn choose(app: &mut App, folder: Folder, _start: Option<std::path::PathBuf>) {
    #[cfg(target_os = "android")]
    {
        app.browser = Some(FileBrowser::folder(folder));
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = folder;
        let mut dialog = crate::platform::dialog::FileDialog::new().set_title("选择目录");
        if let Some(start) = _start {
            dialog = dialog.set_directory(start);
        }
        if let Some(path) = dialog.pick_folder() {
            match folder {
                Folder::Dictionaries => app.synthesis.set_dictionaries(path),
                Folder::Sv1Databases => app.synthesis.set_sv1_databases(path),
                Folder::Databases => app.synthesis.set_databases(path),
                Folder::Project => app.preferences.project_dir = path.display().to_string(),
                Folder::Export => app.preferences.export_dir = path.display().to_string(),
            }
        }
    }
}

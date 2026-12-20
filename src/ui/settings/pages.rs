use super::widgets::*;
use crate::{
    app::App,
    ui::{state::Column, theme::{MUTED, TEXT}},
};
use eframe::egui::*;

pub(super) fn general(app: &mut App, ui: &mut Ui) {
    fixed(ui, "界面语言", "简体中文", "当前界面仅支持简体中文");
    row(ui, "界面缩放", |ui| {
        let id = ui.make_persistent_id("zoom-draft");
        let mut percent = ui
            .ctx()
            .data_mut(|data| data.get_temp::<f32>(id))
            .unwrap_or(app.preferences.zoom * 100.0);
        ui.label(format!("{percent:.0}%"));
        ui.spacing_mut().slider_width = ui.available_width().max(40.0);
        let response = ui.add(
            Slider::new(&mut percent, 50.0..=200.0)
                .step_by(5.0)
                .show_value(false),
        );
        if response.drag_stopped() || response.changed() && !response.dragged() {
            app.preferences.zoom = percent / 100.0;
            ui.ctx().set_zoom_factor(app.preferences.zoom);
        }
        if response.dragged() {
            ui.ctx().data_mut(|data| data.insert_temp(id, percent));
        } else {
            ui.ctx().data_mut(|data| data.remove::<f32>(id));
        }
    });
    fixed(
        ui,
        "图形渲染",
        "Direct3D 12",
        "当前使用 GPU 渲染，暂不支持切换渲染后端",
    );
    section(ui, "帮助和指导");
    row(ui, "初始配置向导", |ui| {
        if ui.button("重新打开向导").clicked() {
            app.settings = false;
            crate::ui::guide::open(app);
        }
    });
    section(ui, "歌手立绘");
    toggle(ui, "钢琴窗显示歌手立绘", &mut app.preferences.show_singer_art);
    row(ui, "立绘透明度", |ui| {
        let mut percent = app.preferences.portrait_opacity * 100.0;
        ui.label(format!("{percent:.0}%"));
        ui.spacing_mut().slider_width = (ui.available_width() - 10.0).max(40.0);
        if ui.add(Slider::new(&mut percent, 10.0..=100.0).step_by(5.0)).changed() {
            app.preferences.portrait_opacity = percent / 100.0;
        }
    });
    row(ui, "立绘大小", |ui| {
        let mut percent = app.preferences.portrait_scale * 100.0;
        ui.label(format!("{percent:.0}%"));
        ui.spacing_mut().slider_width = (ui.available_width() - 10.0).max(40.0);
        if ui.add(Slider::new(&mut percent, 40.0..=140.0).step_by(5.0)).changed() {
            app.preferences.portrait_scale = percent / 100.0;
        }
    });
    toggle(
        ui,
        "播放时保持播放位置居中",
        &mut app.preferences.center_playhead,
    );
    toggle(ui, "显示状态栏", &mut app.preferences.show_status_bar);
    toggle(ui, "显示控件操作提示", &mut app.preferences.control_hints);
    section(ui, "文件夹");
    let mut project = app.preferences.project_dir.clone();
    if folder_row(ui, "默认工程文件夹", &mut project, "内置 RynthV/Projects") == Some(FolderAction::Pick) {
        #[cfg(target_os = "android")]
        {
            app.browser = Some(crate::ui::file_browser::FileBrowser::folder(
                crate::ui::file_browser::Folder::Project,
            ));
        }
        #[cfg(not(target_os = "android"))]
        if let Some(path) = crate::platform::dialog::FileDialog::new()
            .set_title("选择默认工程文件夹")
            .pick_folder()
        {
            project = path.display().to_string();
        }
    }
    app.preferences.project_dir = project;

    let mut export = app.preferences.export_dir.clone();
    if folder_row(ui, "默认导出文件夹", &mut export, "内置 RynthV/Export") == Some(FolderAction::Pick) {
        #[cfg(target_os = "android")]
        {
            app.browser = Some(crate::ui::file_browser::FileBrowser::folder(
                crate::ui::file_browser::Folder::Export,
            ));
        }
        #[cfg(not(target_os = "android"))]
        if let Some(path) = crate::platform::dialog::FileDialog::new()
            .set_title("选择默认导出文件夹")
            .pick_folder()
        {
            export = path.display().to_string();
        }
    }
    app.preferences.export_dir = export;
    #[cfg(target_os = "android")]
    {
        section(ui, "存储权限");
        row(ui, "所有文件访问", |ui| {
            if crate::platform::permission::has_all_files_access() {
                ui.colored_label(Color32::from_rgb(120, 200, 120), "已允许");
            } else if ui.button("去授权").clicked() {
                let _ = crate::platform::permission::request_all_files_access();
            }
        });
        ui.weak("Android 11 以上如果读不到 /sdcard，在这里打开「所有文件访问」。");
        row(ui, "数据目录", |ui| {
            ui.label(
                crate::platform::data_root()
                    .to_string_lossy()
                    .to_string(),
            );
        });
        row(ui, "重新检测存储", |ui| {
            if ui.button("重新检测").clicked() {
                let root = crate::platform::refresh_data_root();
                app.status = format!("数据目录：{}", root.display());
                app.synthesis.rescan_voices();
            }
        });
        ui.weak("授权后点「重新检测」，声库与工程就会回到 /sdcard/RynthV。");
    }
    section(ui, "工作区");
    row(ui, "工具列宽度", |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 55.0).max(40.0);
        ui.add(Slider::new(&mut app.view.panel_width, 140.0..=420.0).suffix(" px"));
    });
    row(ui, "布局", |ui| {
        if ui.button("重置工作区布局").clicked() {
            app.view = Default::default();
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FolderAction {
    Pick,
    Clear,
}

/// 默认文件夹一行：显示路径 + 「选择…」+「用默认」。
fn folder_row(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    placeholder: &str,
) -> Option<FolderAction> {
    let mut action = None;
    row(ui, label, |ui| {
        let shown = if value.trim().is_empty() {
            placeholder.to_string()
        } else {
            value.clone()
        };
        let width = (ui.available_width() - 62.0).max(40.0);
        let (rect, response) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
        ui.painter().rect(
            rect,
            4,
            Color32::from_rgb(75, 73, 77),
            Stroke::new(0.6, super::DIVIDER),
            StrokeKind::Inside,
        );
        ui.painter()
            .with_clip_rect(rect.shrink2(vec2(8.0, 0.0)).intersect(ui.clip_rect()))
            .text(
                rect.left_center() + vec2(8.0, 0.0),
                Align2::LEFT_CENTER,
                &shown,
                FontId::proportional(11.5),
                if value.trim().is_empty() { MUTED } else { TEXT },
            );
        response.on_hover_text(shown);
        if ui.button("选择…").clicked() {
            action = Some(FolderAction::Pick);
        }
        if !value.trim().is_empty() && ui.button("默认").clicked() {
            action = Some(FolderAction::Clear);
        }
    });
    if action == Some(FolderAction::Clear) {
        value.clear();
    }
    action
}

pub(super) fn audio(app: &mut App, ui: &mut Ui) {
    section(ui, "音频输出");
    fixed(
        ui,
        "输出设备",
        "系统默认输出设备",
        "当前跟随系统默认设备，设备切换尚未接入",
    );
    fixed(
        ui,
        "播放格式",
        "设备默认格式",
        "预览音频自动适配输出设备的采样率和声道",
    );
    if let Some(error) = app.synthesis.playback_error() {
        ui.colored_label(Color32::from_rgb(218, 142, 126), error);
    }
    section(ui, "MIDI 输入");
    fixed(ui, "输入设备", "未启用", "MIDI 输入尚未接入");
}

pub(super) fn editing(app: &mut App, ui: &mut Ui) {
    section(ui, "钢琴卷帘");
    row(ui, "半音行高", |ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 55.0).max(40.0);
        ui.add(Slider::new(&mut app.view.row_height, 12.0..=36.0).suffix(" px"));
    });
    toggle(ui, "音符对齐网格", &mut app.view.snap);
    row(ui, "网格精度", |ui| {
        ComboBox::from_id_salt("settings-grid")
            .width(ui.available_width())
            .selected_text(format!("{} 分音符", app.view.grid))
            .show_ui(ui, |ui| {
                for value in [4, 8, 16, 32, 64, 128] {
                    ui.selectable_value(&mut app.view.grid, value, format!("{value} 分音符"));
                }
            });
    });
    toggle(ui, "三连音网格", &mut app.view.triplet);
    section(ui, "显示");
    toggle(ui, "显示音高线", &mut app.show_pitch);
    toggle(ui, "显示波形", &mut app.show_waveform);
    toggle(ui, "显示渲染进度", &mut app.show_render_progress);
    ui.horizontal(|ui| {
        ui.label("音高行高");
        ui.add(Slider::new(&mut app.view.row_height, 8.0..=120.0).fixed_decimals(0));
    });
    toggle(ui, "编排位于上方", &mut app.view.arrangement_first);
    toggle(ui, "显示曲速和拍号轨", &mut app.show_time_tracks);
    ui.add_space(10.0);
    ui.weak("拖动标题可调整工具列顺序，拖动分隔线可调整区域尺寸。");
}

pub(super) fn recording(ui: &mut Ui) {
    fixed(ui, "录音输入设备", "未启用", "录音功能尚未接入");
    fixed(ui, "录音声道", "未启用", "录音功能尚未接入");
    section(ui, "录制");
    ui.weak("录制功能尚未接入，相关设置暂不可用。");
}

pub(super) fn rendering(app: &mut App, ui: &mut Ui) {
    crate::ui::voice_library::settings(app, ui);
    row(ui, "歌声数据库", |ui| {
        if ui.button("管理歌声…").clicked() {
            app.settings = false;
            app.voice_manager = true;
        }
    });
    section(ui, "音频导出");
    row(ui, "导出设置", |ui| {
        if ui.button("打开渲染面板").clicked() {
            if !app.view.columns.contains(&Column::Render) {
                app.view.toggle(Column::Render);
            }
            app.settings = false;
        }
    });
    ui.weak("目标文件夹、音轨、声道、位深度和采样率在渲染面板中设置。");
}

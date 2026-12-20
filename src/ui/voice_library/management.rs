mod cards;
mod catalog;
mod details;
mod feedback;
mod header;
mod toolbar;

use super::{context, error_label, paths, text, weak};
use crate::{
    app::App,
    synthesis::voice::VoiceCatalogEntry,
    ui::{child, theme::*},
};
use eframe::egui::*;
use std::{collections::BTreeMap, path::PathBuf};

const SURFACE: Color32 = Color32::from_rgb(27, 27, 27);
const CARD: Color32 = Color32::from_rgb(38, 38, 38);
const ACCENT: Color32 = Color32::from_rgb(120, 214, 24);
const INK: Color32 = Color32::from_rgb(242, 242, 242);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Sort {
    #[default]
    Default,
    Name,
    NameReverse,
    Version,
}
impl Sort {
    fn label(self) -> &'static str {
        match self {
            Self::Default => "默认",
            Self::Name => "名称 A–Z",
            Self::NameReverse => "名称 Z–A",
            Self::Version => "版本最新",
        }
    }
}
/// 待确认删除的声库。
#[derive(Clone)]
pub(super) struct DeleteTarget {
    pub database_id: String,
    pub name: String,
    /// 要整个删掉的目录（SV1 是 voice.nofs 所在的声库文件夹）。
    pub path: PathBuf,
    pub is_dir: bool,
}

#[derive(Clone, Default)]
struct State {
    query: String,
    sort: Sort,
    language: String,
    vendor: String,
    versions: BTreeMap<String, u32>,
    expanded: Option<String>,
    root: Option<PathBuf>,
    sv1_root: Option<PathBuf>,
    pending_delete: Option<DeleteTarget>,
}

pub fn dialogs(app: &mut App, ctx: &Context) {
    let id = Id::new("voice-manager-state");
    if app.voice_manager {
        let mut state = ctx
            .data_mut(|data| data.get_temp::<State>(id))
            .unwrap_or_default();
        if state.root != app.synthesis.library.settings.databases
            || state.sv1_root != app.synthesis.library.settings.sv1_databases
        {
            state = State {
                root: app.synthesis.library.settings.databases.clone(),
                sv1_root: app.synthesis.library.settings.sv1_databases.clone(),
                ..Default::default()
            };
        }
        show(app, ctx, &mut state);
        ctx.data_mut(|data| data.insert_temp(id, state));
    } else {
        ctx.data_mut(|data| data.remove::<State>(id));
    }
    context::dialog(app, ctx);
}

/// 只有落在已配置声库目录里的声库才允许删，避免误删到用户别处的文件。
pub(super) fn deletable(app: &App, entry: &VoiceCatalogEntry) -> Option<DeleteTarget> {
    let settings = &app.synthesis.library.settings;
    let path = &entry.directory;
    let (folder, is_dir) = if path.is_dir() {
        (path.clone(), true)
    } else {
        (path.parent()?.to_path_buf(), false)
    };
    let inside = |root: &Option<PathBuf>| {
        root.as_ref()
            .is_some_and(|root| folder.starts_with(root) && folder != *root)
    };
    if !inside(&settings.databases) && !inside(&settings.sv1_databases) {
        return None;
    }
    Some(DeleteTarget {
        database_id: entry.database_id.clone(),
        name: entry.display_name.clone(),
        path: folder,
        is_dir,
    })
}

/// 删除确认直接铺在声库列表的位置上（手机上没有多余的层可以叠）。
fn confirm_panel(app: &mut App, ui: &mut Ui, state: &mut State) {
    let Some(target) = state.pending_delete.clone() else {
        return;
    };
    ui.add_space(6.0);
    ui.label(RichText::new("删除声库").size(20.0).color(INK).strong());
    ui.add_space(10.0);
    ui.label(format!("将删除「{}」以及它所在文件夹里的全部文件：", target.name));
    ui.add_space(4.0);
    ui.label(
        RichText::new(target.path.display().to_string())
            .size(11.0)
            .color(MUTED),
    );
    ui.add_space(10.0);
    ui.label(RichText::new("删掉以后需要重新安装这个声库才能恢复。").color(MUTED));
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        let remove = ui.add(
            Button::new(RichText::new("确认删除").color(Color32::WHITE).strong())
                .fill(Color32::from_rgb(196, 62, 62))
                .min_size(vec2(96.0, 30.0)),
        );
        if remove.clicked() {
            delete(app, state, &target);
        }
        if ui
            .add(Button::new("取消").min_size(vec2(72.0, 30.0)))
            .clicked()
        {
            state.pending_delete = None;
        }
    });
}

fn delete(app: &mut App, state: &mut State, target: &DeleteTarget) {
    state.pending_delete = None;
    if app
        .voice_selection()
        .is_some_and(|selection| selection.database_id == target.database_id)
    {
        app.unload_voice();
    }
    let result = if target.is_dir {
        std::fs::remove_dir_all(&target.path)
    } else {
        std::fs::remove_file(&target.path)
    };
    match result {
        Ok(()) => {
            state.versions.remove(&target.database_id);
            if state.expanded.as_ref() == Some(&target.database_id) {
                state.expanded = None;
            }
            app.status = format!("已删除声库「{}」", target.name);
            app.synthesis.rescan_voices();
        }
        Err(error) => {
            app.status = format!("删除声库失败：{error}");
        }
    }
}

fn show(app: &mut App, ctx: &Context, state: &mut State) {
    let size = (ctx.content_rect().size() - vec2(32.0, 40.0))
        .min(vec2(1120.0, 650.0))
        .max(vec2(260.0, 240.0));
    let mut close = false;
    let modal = Modal::new(Id::new("voice-manager"))
        .backdrop_color(Color32::from_black_alpha(105))
        .frame(
            Frame::new()
                .fill(SURFACE)
                .corner_radius(5)
                .stroke(Stroke::new(1.0, Color32::from_rgb(50, 50, 50))),
        )
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let head = Rect::from_min_size(rect.min, vec2(rect.width(), header::HEIGHT));
            close = header::show(app, ui, head);
            ui.painter().hline(
                head.x_range(),
                head.bottom(),
                Stroke::new(1.0, Color32::from_rgb(20, 20, 20)),
            );
            let margin = (rect.width() * 0.08).clamp(16.0, 90.0);
            let body = Rect::from_min_max(
                pos2(rect.left() + margin, head.bottom() + 26.0),
                rect.max - vec2(margin, 16.0),
            );
            let mut content = child(ui, body, "voice-store-content");
            ScrollArea::vertical()
                .id_salt("voice-store-scroll")
                .auto_shrink([false, false])
                .show(&mut content, |ui| {
                    ui.set_width(ui.available_width());
                    if state.pending_delete.is_some() {
                        confirm_panel(app, ui, state);
                        return;
                    }
                    toolbar::show(app, ui, state);
                    ui.add_space(28.0);
                    let entries = catalog::entries(app, state);
                    if app.synthesis.library.is_scanning() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            text(ui, "正在扫描歌声…");
                        });
                        return;
                    }
                    if let Some(error) = app.synthesis.library.settings_error() {
                        error_label(ui, "无法读取声库列表");
                        ui.collapsing("查看原因", |ui| error_label(ui, error));
                        ui.menu_button("选择声库目录…", |ui| {
                            paths::directory_menu(app, ui)
                        });
                        return;
                    }
                    if let Some(error) = app.synthesis.library.catalog_error() {
                        error_label(
                            ui,
                            if app
                                .synthesis
                                .library
                                .catalog()
                                .is_some_and(|catalog| !catalog.entries.is_empty())
                            {
                                "部分声库目录无法读取"
                            } else {
                                "无法读取声库目录"
                            },
                        );
                        ui.collapsing("查看原因", |ui| error_label(ui, error));
                        ui.menu_button("选择声库目录…", |ui| {
                            paths::directory_menu(app, ui)
                        });
                        ui.add_space(12.0);
                    }
                    if entries.is_empty() {
                        empty(app, ui, state);
                    } else {
                        ui.spacing_mut().item_spacing.y = 16.0;
                        for entry in &entries {
                            cards::show(app, ui, entry, state);
                        }
                    }
                });
        });
    if close || modal.should_close() {
        app.voice_manager = false;
        state.pending_delete = None;
    }
}

fn empty(app: &mut App, ui: &mut Ui, state: &mut State) {
    Frame::new()
        .fill(CARD)
        .corner_radius(13)
        .inner_margin(28)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(100.0);
            if !state.query.is_empty() || !state.language.is_empty() || !state.vendor.is_empty() {
                text(
                    ui,
                    RichText::new("没有匹配的歌声")
                        .font(section_title_font())
                        .size(16.0),
                );
                weak(ui, "换一个关键词，或清除筛选条件。");
                if ui.button("清除搜索与筛选").clicked() {
                    state.query.clear();
                    state.language.clear();
                    state.vendor.clear();
                }
            } else {
                text(
                    ui,
                    RichText::new("没有可显示的声库")
                        .font(section_title_font())
                        .size(16.0),
                );
                weak(ui, "选择本机 databases 目录，扫描已安装的歌声。");
                ui.menu_button("选择声库目录…", |ui| paths::directory_menu(app, ui));
            }
        });
}

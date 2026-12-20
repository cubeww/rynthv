use super::{
    child,
    state::{Column, DragPayload},
    theme::*,
};
use crate::app::App;
use eframe::egui::*;

/// 竖屏/窄屏判定。
///
/// 必须按**物理像素**判断：egui 的 rect 是逻辑点，缩放一变它就跟着变
/// （60% 时同一个屏幕会"变宽"一倍），按点数判断会导致缩放一调小就跳回
/// 桌面布局、底部的 A−/A+ 跟着消失。
pub fn compact(ui: &Ui, rect: Rect) -> bool {
    let physical = rect.size() * ui.ctx().pixels_per_point();
    physical.x < physical.y * 1.05 || rect.width() < 700.0
}

/// 供菜单等其它地方判断当前是不是竖屏单列布局。
pub fn compact_ctx(ctx: &Context) -> bool {
    let rect = ctx.content_rect();
    let physical = rect.size() * ctx.pixels_per_point();
    physical.x < physical.y * 1.05 || rect.width() < 700.0
}

/// 竖屏下当前显示的是哪一列。
pub fn active_column(ctx: &Context) -> Column {
    ctx.data(|data| data.get_temp::<Column>(Id::new("compact-column")))
        .unwrap_or(Column::Editor)
}

/// 竖屏下切换当前显示的列（菜单、底栏共用同一份状态）。
pub fn set_active_column(ctx: &Context, column: Column) {
    ctx.data_mut(|data| data.insert_temp(Id::new("compact-column"), column));
}

/// 竖屏布局：一次只显示一列，底部用图标标签切换，右侧工具列保留。
fn show_compact(app: &mut App, ui: &mut Ui, rect: Rect) {
    // 竖屏不再保留右侧工具列：面板切换和"设置 / 管理歌声"都挪到底部栏。
    let body = rect;
    let tabs_height = 42.0;
    let tabs = Rect::from_min_max(
        pos2(body.left(), body.bottom() - tabs_height),
        body.max,
    );
    let content = Rect::from_min_max(body.min, pos2(body.right(), tabs.top() - 4.0));

    let mut active = active_column(ui.ctx());

    let mut area = child(ui, content, "compact-content");
    match active {
        Column::Editor => editor(app, &mut area),
        other => super::panels::show(app, &mut area, other),
    }

    let mut bar = child(ui, tabs, "compact-tabs");
    // 底部栏内容可能比屏幕宽（6 个面板 + 缩放 + 设置），套横向滚动保证每个都能点到。
    ScrollArea::horizontal()
        .id_salt("compact-tabs-scroll")
        .show(&mut bar, |bar| {
            bottom_bar(app, bar, &mut active);
        });
    set_active_column(ui.ctx(), active);
}

fn bottom_bar(app: &mut App, bar: &mut Ui, active: &mut Column) {
    bar.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for column in std::iter::once(Column::Editor).chain(Column::PANELS) {
            let button = super::icons::IconButton::new(column.icon(), column.label())
                .size(vec2(36.0, 34.0))
                .icon_size(19.0)
                .selected(column == *active);
            if ui.add(button).clicked() {
                *active = column;
            }
        }
        ui.add_space(8.0);
        // 界面缩放：窄屏上直接给两个按钮，省得进设置翻。
        let mut zoom = ui.ctx().zoom_factor();
        let step = |ui: &mut Ui, zoom: &mut f32, delta: f32, label: &str| {
            if ui
                .add(Button::new(RichText::new(label).size(15.0)).min_size(vec2(30.0, 32.0)))
                .clicked()
            {
                *zoom = (*zoom + delta).clamp(0.5, 2.0);
            }
        };
        step(ui, &mut zoom, -0.1, "A−");
        step(ui, &mut zoom, 0.1, "A+");
        ui.add_space(6.0);
        if ui
            .add(
                super::icons::IconButton::new(super::icons::Icon::Cloud, "管理歌声")
                    .size(vec2(34.0, 34.0))
                    .icon_size(19.0),
            )
            .clicked()
        {
            app.voice_manager = true;
        }
        if ui
            .add(
                super::icons::IconButton::new(super::icons::Icon::Settings, "设置")
                    .size(vec2(34.0, 34.0))
                    .icon_size(19.0),
            )
            .clicked()
        {
            app.settings = true;
        }
        if (zoom - app.preferences.zoom).abs() > f32::EPSILON {
            app.preferences.zoom = zoom;
            ui.ctx().set_zoom_factor(zoom);
        }
        ui.label(
            RichText::new(format!("{:.0}%", zoom * 100.0))
                .size(11.0)
                .color(TEXT.gamma_multiply(0.65)),
        );
    });
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    if compact(ui, rect) {
        show_compact(app, ui, rect);
        return;
    }
    let rail = Rect::from_min_max(
        pos2(rect.right() - super::tool_rail::WIDTH, rect.top()),
        rect.max,
    );
    super::tool_rail::show(app, &mut child(ui, rail, "tool-rail"));
    let main = Rect::from_min_max(rect.min, pos2(rail.left() - 5.0, rect.bottom()));
    let columns = app.view.columns.clone();
    let panels = columns.len() - 1;
    let panel_width = app
        .view
        .panel_width
        .min(((main.width() - 330.0) / panels.max(1) as f32 - 5.0).max(72.0));
    let editor_width = (main.width() - panels as f32 * (panel_width + 5.0)).max(200.0);
    let mut x = main.left();
    let mut drop = None;
    for (index, column) in columns.iter().enumerate() {
        let width = if *column == Column::Editor {
            editor_width
        } else {
            panel_width
        };
        let r = Rect::from_min_size(pos2(x, main.top()), vec2(width, main.height()));
        let mut column_ui = child(ui, r, ("column", column));
        if *column == Column::Editor {
            editor(app, &mut column_ui);
        } else {
            super::panels::show(app, &mut column_ui, *column);
        }
        if let Some(payload) = DragAndDrop::payload::<DragPayload>(ui.ctx())
            && let DragPayload::Column(source) = *payload
        {
            let response = ui.interact(r, Id::new(("column-drop", column)), Sense::hover());
            if response.contains_pointer() && source != *column {
                let before =
                    ui.input(|i| i.pointer.hover_pos().is_some_and(|p| p.x < r.center().x));
                let target = if before { r.left() } else { r.right() };
                ui.painter()
                    .vline(target, r.y_range(), Stroke::new(3.0, GREEN));
                if response.dnd_release_payload::<DragPayload>().is_some() {
                    drop = Some((source, index + usize::from(!before)));
                }
            }
        }
        x += width + 5.0;
        if index + 1 < columns.len() {
            let divider = Rect::from_min_size(pos2(x - 5.0, r.top()), vec2(5.0, r.height()));
            let response = ui
                .interact(divider, Id::new(("column-divider", column)), Sense::drag())
                .on_hover_cursor(CursorIcon::ResizeHorizontal);
            if response.dragged() {
                let direction = if *column == Column::Editor { -1.0 } else { 1.0 };
                app.view.panel_width = (app.view.panel_width + direction * response.drag_delta().x)
                    .clamp(140.0, 420.0);
            }
        }
    }
    if let Some((source, mut index)) = drop
        && let Some(old) = app.view.columns.iter().position(|c| *c == source)
    {
        app.view.columns.remove(old);
        if old < index {
            index -= 1;
        }
        app.view.columns.insert(index, source);
    }
}
fn editor(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let available = (rect.height() - 5.0).max(0.0);
    let arrangement_height = if app.view.arrangement_collapsed {
        42.0
    } else if app.piano_collapsed {
        available - super::piano::TOOLBAR_HEIGHT
    } else {
        app.view
            .arrangement_height
            .min((available - 170.0).max(80.0))
    }
    .clamp(0.0, available);
    let piano_height = if app.piano_collapsed {
        super::piano::TOOLBAR_HEIGHT.min(available - arrangement_height)
    } else {
        available - arrangement_height
    };
    let (arrangement, piano, divider) = if app.view.arrangement_first {
        let y = rect.top() + arrangement_height;
        (
            Rect::from_min_max(rect.min, pos2(rect.right(), y)),
            Rect::from_min_size(pos2(rect.left(), y + 5.0), vec2(rect.width(), piano_height)),
            Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), 5.0)),
        )
    } else {
        let y = rect.top() + piano_height;
        (
            Rect::from_min_size(
                pos2(rect.left(), y + 5.0),
                vec2(rect.width(), arrangement_height),
            ),
            Rect::from_min_max(rect.min, pos2(rect.right(), y)),
            Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), 5.0)),
        )
    };
    super::arrangement::show(app, &mut child(ui, arrangement, "arrangement"));
    piano_stack(app, &mut child(ui, piano, "piano-stack"));
    if !app.view.arrangement_collapsed && !app.piano_collapsed {
        // 手指比鼠标粗：热区做成一条够高的横带（视觉上仍是一条细线 + 中间抓手）。
        // 但编排面板底边贴着分隔线放了横向滚动条（最后 6 px），热区不能压过去，
        // 否则拉滚动条会变成拉分栏。所以朝编排那一侧只留 1 px，朝钢琴一侧放宽。
        let (up, down) = if app.view.arrangement_first {
            (1.0, 13.0)
        } else {
            (13.0, 1.0)
        };
        let hit = Rect::from_min_max(
            pos2(divider.left(), divider.center().y - up),
            pos2(divider.right(), divider.center().y + down),
        );
        let response = ui
            .interact(hit, Id::new("main-divider"), Sense::drag())
            .on_hover_cursor(CursorIcon::ResizeVertical);
        let active = response.dragged() || response.hovered();
        let color = if active { GREEN } else { EDGE };
        // 整条分隔线。
        ui.painter().hline(
            divider.x_range(),
            divider.center().y,
            Stroke::new(if active { 2.0 } else { 1.0 }, color),
        );
        // 中间的抓手：一段短横条，明确告诉用户这里能上下拉。
        let pill = Rect::from_center_size(divider.center(), vec2(72.0, 5.0));
        ui.painter().rect_filled(
            pill,
            2.5,
            if active { GREEN } else { MUTED },
        );
        if response.dragged() {
            app.view.arrangement_height = (app.view.arrangement_height
                + response.drag_delta().y
                    * if app.view.arrangement_first {
                        1.0
                    } else {
                        -1.0
                    })
            .clamp(80.0, (available - 170.0).max(80.0));
        }
    }
    if let Some(payload) = DragAndDrop::payload::<DragPayload>(ui.ctx())
        && matches!(*payload, DragPayload::Arrangement | DragPayload::Piano)
    {
        let response = ui.interact(rect, Id::new("arrangement-drop"), Sense::hover());
        if response.contains_pointer() {
            let first = ui.input(|i| i.pointer.hover_pos().is_some_and(|p| p.y < rect.center().y));
            ui.painter().hline(
                rect.x_range(),
                if first { rect.top() } else { rect.bottom() },
                Stroke::new(3.0, GREEN),
            );
            if response.dnd_release_payload::<DragPayload>().is_some() {
                app.view.arrangement_first = if matches!(*payload, DragPayload::Arrangement) {
                    first
                } else {
                    !first
                };
            }
        }
    }
}
fn piano_stack(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let toolbar = Rect::from_min_size(rect.min, vec2(rect.width(), super::piano::TOOLBAR_HEIGHT));
    let tabs = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 28.0), rect.max);
    ui.painter().rect_filled(rect, 4, PANEL);
    ui.painter()
        .rect_stroke(rect, 4, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    super::piano::toolbar(app, &mut child(ui, toolbar, "piano-toolbar"));
    if app.piano_collapsed || rect.height() <= super::piano::TOOLBAR_HEIGHT {
        return;
    }
    let lanes: Vec<_> = app
        .view
        .lanes
        .iter()
        .filter(|l| l.visible)
        .cloned()
        .collect();
    let phonemes = if app.view.phonemes {
        app.view.phonemes_height + 5.0
    } else {
        0.0
    };
    let desired: f32 = lanes.iter().map(|l| l.height + 5.0).sum::<f32>() + phonemes;
    let available = (tabs.top() - toolbar.bottom() - 125.0).max(0.0);
    let scale = if desired > available {
        available / desired.max(1.0)
    } else {
        1.0
    };
    let mut y = tabs.top() - desired * scale;
    super::piano::show(
        app,
        &mut child(
            ui,
            Rect::from_min_max(pos2(rect.left(), toolbar.bottom()), pos2(rect.right(), y)),
            "piano",
        ),
    );
    if app.view.phonemes {
        let divider = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), 5.0 * scale));
        let response = ui
            .interact(divider, Id::new("phonemes-divider"), Sense::drag())
            .on_hover_cursor(CursorIcon::ResizeVertical);
        if response.dragged() {
            app.view.phonemes_height = (app.view.phonemes_height
                - response.drag_delta().y / scale.max(0.01))
            .clamp(64.0, 500.0);
        }
        let p = Rect::from_min_size(
            pos2(rect.left(), y + 5.0 * scale),
            vec2(rect.width(), app.view.phonemes_height * scale),
        );
        super::phonemes::show(app, &mut child(ui, p, "phonemes"));
        y += phonemes * scale;
    }
    let mut reorder = None;
    for lane in lanes {
        let r = Rect::from_min_size(
            pos2(rect.left(), y + 5.0 * scale),
            vec2(rect.width(), lane.height * scale),
        );
        let divider = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), 5.0 * scale));
        let response = ui
            .interact(divider, Id::new(("lane-divider", lane.id)), Sense::drag())
            .on_hover_cursor(CursorIcon::ResizeVertical);
        if response.dragged()
            && let Some(l) = app.view.lanes.iter_mut().find(|l| l.id == lane.id)
        {
            l.height = (l.height - response.drag_delta().y).clamp(64.0, 500.0);
        }
        super::lanes::show(app, &mut child(ui, r, ("lane", lane.id)), lane.id);
        if let Some(payload) = DragAndDrop::payload::<DragPayload>(ui.ctx())
            && let DragPayload::Lane(source) = *payload
            && source != lane.id
        {
            let response = ui.interact(r, Id::new(("lane-drop", lane.id)), Sense::hover());
            if response.contains_pointer() {
                ui.painter()
                    .hline(r.x_range(), r.top(), Stroke::new(3.0, GREEN));
                if response.dnd_release_payload::<DragPayload>().is_some() {
                    reorder = Some((source, lane.id));
                }
            }
        }
        y += (lane.height + 5.0) * scale;
    }
    if let Some((source, target)) = reorder {
        let old = app.view.lanes.iter().position(|l| l.id == source).unwrap();
        let lane = app.view.lanes.remove(old);
        let at = app.view.lanes.iter().position(|l| l.id == target).unwrap();
        app.view.lanes.insert(at, lane);
    }
    let mut tab_ui = child(ui, tabs, "lane-tabs");
    super::lane_tabs::show(app, &mut tab_ui);
}

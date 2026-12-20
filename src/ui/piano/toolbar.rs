use crate::{
    app::App,
    ui::{
        icons::{Icon, IconButton},
        state::DragPayload,
        theme::*,
    },
};
use eframe::egui::*;

pub fn toolbar(app: &mut App, ui: &mut Ui) {
    ui.style_mut().always_scroll_the_only_direction = true;
    ScrollArea::horizontal()
        .id_salt("piano-toolbar-scroll")
        .scroll_bar_visibility(scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, false])
        .show(ui, |ui| contents(app, ui));
}

fn contents(app: &mut App, ui: &mut Ui) {
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        title(app, ui);
        editing_tools(app, ui);
        ui.add_space(15.0);
        for (icon, label, active) in [
            (Icon::Pitch, "显示音高曲线", &mut app.show_pitch),
            (Icon::Waveform, "显示渲染波形", &mut app.show_waveform),
            (Icon::Retake, "显示 AI 重录小部件", &mut app.show_retakes),
        ] {
            if ui
                .add(
                    IconButton::new(icon, label)
                        .framed()
                        .size(vec2(32.0, 24.0))
                        .selected(*active),
                )
                .clicked()
            {
                *active = !*active;
            }
            ui.add_space(7.0);
        }
        super::scale_guide::toggle(app, ui);
        ui.add_space(7.0);
        ui.label(RichText::new("网格").color(MUTED));
        ui.add_space(8.0);
        ComboBox::from_id_salt("grid")
            .width(96.0)
            .selected_text(format!(
                "{} 分{}",
                app.view.grid,
                if app.view.triplet {
                    "三连音"
                } else {
                    "音符"
                }
            ))
            .show_ui(ui, |ui| {
                for value in [4, 8, 16, 32, 64, 128] {
                    if ui
                        .selectable_label(
                            app.view.grid == value && !app.view.triplet,
                            format!("{value} 分音符"),
                        )
                        .clicked()
                    {
                        app.view.grid = value;
                        app.view.triplet = false;
                    }
                }
                for value in [8, 16, 32, 64] {
                    if ui
                        .selectable_label(
                            app.view.grid == value && app.view.triplet,
                            format!("{value} 分三连音"),
                        )
                        .clicked()
                    {
                        app.view.grid = value;
                        app.view.triplet = true;
                    }
                }
            });
        ui.add_space(9.0);
        if ui
            .add(
                IconButton::new(Icon::Magnet, "对齐网格")
                    .size(vec2(32.0, 24.0))
                    .framed()
                    .selected(app.view.snap),
            )
            .clicked()
        {
            app.view.snap = !app.view.snap;
        }
        zoom_buttons(app, ui);
        crate::ui::scale::controls::toolbar(app, ui);
    });
}

/// 手机上没有滚轮，捏合之外再给一对缩放按钮和行高切换。
fn zoom_buttons(app: &mut App, ui: &mut Ui) {
    ui.add_space(9.0);
    let request = |app: &mut App, time: f32, rows: f32, ui: &Ui| {
        ui.ctx().data_mut(|data| {
            data.insert_temp(Id::new("piano-zoom-request"), (time, rows));
        });
        ui.ctx().request_repaint();
        let _ = app;
    };
    for (icon, label, factor) in [
        (Icon::ZoomOut, "缩小钢琴窗（也可双指捏合）", 1.0 / 1.45),
        (Icon::ZoomIn, "放大钢琴窗（也可双指捏合）", 1.45),
    ] {
        if ui
            .add(IconButton::new(icon, label).size(vec2(28.0, 24.0)).framed())
            .clicked()
        {
            request(app, factor, 1.0, ui);
        }
        ui.add_space(3.0);
    }
    if ui
        .add(
            IconButton::new(Icon::ZoomRows, "切换音高行高（捏合也能调）")
                .size(vec2(28.0, 24.0))
                .framed(),
        )
        .clicked()
    {
        // 8 / 16 / 24 / 32 / 48 / 72 / 120：手机上看音高线要能放到很开。
        let next = match app.view.row_height {
            height if height < 20.0 => 24.0 / height,
            height if height < 28.0 => 32.0 / height,
            height if height < 40.0 => 48.0 / height,
            height if height < 60.0 => 72.0 / height,
            height if height < 96.0 => 120.0 / height,
            _ => 16.0 / app.view.row_height,
        };
        request(app, 1.0, next, ui);
    }
}

fn title(app: &mut App, ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(110.0, 28.0), Sense::hover());
    let mut header = crate::ui::child(ui, rect, "piano-title");
    header.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(4.0);
        if ui
            .add(
                IconButton::new(
                    if app.piano_collapsed {
                        Icon::ChevronRight
                    } else {
                        Icon::ChevronDown
                    },
                    "展开 / 折叠钢琴卷帘",
                )
                .size(vec2(20.0, 24.0))
                .icon_size(12.0),
            )
            .clicked()
        {
            app.commit_lyric();
            app.piano_collapsed = !app.piano_collapsed;
            ui.ctx().request_repaint();
        }
        ui.add_space(3.0);
        crate::ui::section_title(ui, "钢琴卷帘", DragPayload::Piano);
    });
}

fn editing_tools(app: &mut App, ui: &mut Ui) {
    // 五个工具按钮各占 40px，容器必须同步加宽，否则最右的「滑动模式」会被裁掉。
    let (rect, _) = ui.allocate_exact_size(vec2(40.0 * 5.0, 24.0), Sense::hover());
    ui.painter().rect_filled(rect, 3, BUTTON);
    let mut group = crate::ui::child(ui, rect, "piano-editing-tools");
    group.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        if ui
            .add(
                IconButton::new(Icon::NoteSelect, "编辑音符（Alt+1）")
                    .size(vec2(40.0, 24.0))
                    .grouped()
                    .selected(app.piano_tool == super::Tool::NoteSelect),
            )
            .clicked()
        {
            app.commit_lyric();
            app.piano_tool = super::Tool::NoteSelect;
            app.status.clear();
        }
        if ui
            .add(
                IconButton::new(Icon::NoteDraw, "创建音符（Alt+2）")
                    .size(vec2(40.0, 24.0))
                    .grouped()
                    .selected(app.piano_tool == super::Tool::NoteDraw),
            )
            .clicked()
        {
            app.commit_lyric();
            app.piano_tool = super::Tool::NoteDraw;
            app.status.clear();
        }
        if ui
            .add(
                IconButton::new(Icon::PitchAnchor, "编辑音高控制点（Alt+3）")
                    .size(vec2(40.0, 24.0))
                    .grouped()
                    .selected(app.piano_tool == super::Tool::PitchAnchor),
            )
            .clicked()
        {
            app.commit_lyric();
            app.piano_tool = super::Tool::PitchAnchor;
            app.editor.selected.clear();
            app.show_pitch = true;
            app.status.clear();
        }
        if ui
            .add(
                IconButton::new(Icon::PitchDraw, "手绘音高（Alt+4）：左键绘制，右键擦除")
                    .size(vec2(40.0, 24.0))
                    .grouped()
                    .selected(app.piano_tool == super::Tool::PitchDraw),
            )
            .clicked()
        {
            app.commit_lyric();
            app.piano_tool = super::Tool::PitchDraw;
            app.show_pitch = true;
            app.status.clear();
        }
        if ui
            .add(
                IconButton::new(Icon::Pan, "滑动模式（Alt+5）：拖动只平移钢琴窗，不改音符")
                    .size(vec2(40.0, 24.0))
                    .grouped()
                    .selected(app.piano_tool.is_pan()),
            )
            .clicked()
        {
            app.commit_lyric();
            app.piano_tool = super::Tool::Pan;
            app.status.clear();
        }
    });
}

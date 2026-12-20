//! 乐谱制作类对话框：对齐网格、智能量化、清除短静音。

use crate::{
    app::App,
    editor::{DEFAULT_SILENCE_THRESHOLD_INDEX, GRID_STEPS, SHORT_SILENCE_THRESHOLDS, grid_step_blicks},
    ui::theme::*,
};
use eframe::egui::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuantizeMode {
    Snap,
    Smart,
    Silences,
}

pub struct QuantizeDialog {
    mode: QuantizeMode,
    grid_index: usize,
    simplicity: f32,
    threshold_index: usize,
}

impl QuantizeDialog {
    pub fn open(mode: QuantizeMode) -> Self {
        Self {
            mode,
            // 默认 1/16 拍（即 1/4 拍音符的四等分，最常用）。
            grid_index: 2,
            simplicity: 0.0,
            threshold_index: DEFAULT_SILENCE_THRESHOLD_INDEX,
        }
    }
}

fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(16.0).strong().color(TEXT));
}

fn selected_note_count(app: &App) -> usize {
    let Some(reference) = app.editor.active_ref() else {
        return 0;
    };
    app.editor
        .notes()
        .iter()
        .filter(|n| app.editor.selected.contains(&n.id) && reference.note_range(n).is_some())
        .count()
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut dialog) = app.quantize_dialog.take() else {
        return;
    };
    let mut submit = false;
    let mut cancel = false;
    let modal_id = match dialog.mode {
        QuantizeMode::Snap => "quantize-snap",
        QuantizeMode::Smart => "quantize-smart",
        QuantizeMode::Silences => "quantize-silences",
    };
    let modal = Modal::new(Id::new(modal_id))
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(55, 55, 57))
                .stroke(Stroke::new(1.0, Color32::from_rgb(73, 72, 76)))
                .corner_radius(4)
                .inner_margin(20),
        )
        .backdrop_color(Color32::from_black_alpha(30))
        .show(ctx, |ui| {
            ui.set_width(340.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            match dialog.mode {
                QuantizeMode::Snap => {
                    title(ui, "对齐网格");
                    ui.label(RichText::new("把所选音符的起点和终点对齐到网格。").color(MUTED));
                    for (index, (label, _)) in GRID_STEPS.iter().enumerate() {
                        ui.radio_value(&mut dialog.grid_index, index, *label);
                    }
                }
                QuantizeMode::Smart => {
                    title(ui, "智能量化");
                    ui.label(
                        RichText::new("把所选音符的起止移到节奏上更整齐的位置。").color(MUTED),
                    );
                    ui.add(
                        Slider::new(&mut dialog.simplicity, -5.0..=5.0)
                            .step_by(0.1)
                            .text("节奏简化程度"),
                    );
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("保守").size(11.0).color(MUTED));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new("激进").size(11.0).color(MUTED));
                        });
                    });
                }
                QuantizeMode::Silences => {
                    title(ui, "清除短静音");
                    let index = dialog
                        .threshold_index
                        .min(SHORT_SILENCE_THRESHOLDS.len() - 1);
                    let threshold = SHORT_SILENCE_THRESHOLDS[index].1;
                    let count = app.editor.count_short_silences(threshold);
                    ui.label(
                        RichText::new(format!(
                            "把所选音符延长到下一个音符，吃掉不超过阈值的空隙。当前可清除 {count} 处。"
                        ))
                        .color(MUTED),
                    );
                    for (i, (label, _)) in SHORT_SILENCE_THRESHOLDS.iter().enumerate() {
                        ui.radio_value(&mut dialog.threshold_index, i, format!("不超过 {label}"));
                    }
                }
            }
            ui.horizontal(|ui| {
                let count = selected_note_count(app);
                if ui
                    .add_enabled(count > 0, Button::new("应用"))
                    .clicked()
                {
                    submit = true;
                }
                if ui.button("取消").clicked() {
                    cancel = true;
                }
                if count == 0 {
                    ui.label(RichText::new("请先选中至少一个音符").size(11.0).color(MUTED));
                }
            });
        });
    if modal.should_close() {
        cancel = true;
    }
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        cancel = true;
    }
    if submit {
        app.commit_lyric();
        app.editor.finish();
        match dialog.mode {
            QuantizeMode::Snap => {
                let step = GRID_STEPS[dialog.grid_index.min(GRID_STEPS.len() - 1)].1;
                let grid = grid_step_blicks(step);
                let changed = app.editor.snap_notes_to_grid(grid, false);
                app.status = if changed > 0 {
                    format!("已对齐网格：{changed} 个音符")
                } else {
                    "音符已在网格上".into()
                };
            }
            QuantizeMode::Smart => match app.editor.smart_quantize_selected(dialog.simplicity) {
                Ok(0) => app.status = "音符位置已足够整齐".into(),
                Ok(changed) => app.status = format!("智能量化：调整了 {changed} 个音符"),
                Err(error) => app.error = Some(error),
            },
            QuantizeMode::Silences => {
                let index = dialog
                    .threshold_index
                    .min(SHORT_SILENCE_THRESHOLDS.len() - 1);
                let changed = app.editor.remove_short_silences(SHORT_SILENCE_THRESHOLDS[index].1);
                app.status = if changed > 0 {
                    format!("已清除 {changed} 处短静音")
                } else {
                    "没有符合阈值的短静音".into()
                };
            }
        }
        return;
    }
    if !cancel {
        app.quantize_dialog = Some(dialog);
    }
}
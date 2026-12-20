//! 装饰所选音符（花腔/装饰音）对话框。

use crate::{
    app::App,
    editor::{OrnamentOptions, locate_ornamentation_dnni},
    ui::theme::*,
};
use eframe::egui::*;
use std::path::PathBuf;

pub struct OrnamentDialog {
    model_text: String,
    attack: f32,
    release: f32,
}

impl OrnamentDialog {
    pub fn open() -> Self {
        let model_text = locate_ornamentation_dnni()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        Self {
            model_text,
            attack: 80.0,
            release: 80.0,
        }
    }
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut dialog) = app.ornament_dialog.take() else {
        return;
    };
    let mut submit = false;
    let mut cancel = false;
    let modal = Modal::new(Id::new("ornament-notes"))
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
            ui.label(RichText::new("装饰所选音符").size(16.0).strong().color(TEXT));
            ui.label(
                RichText::new("按所选音符的前后音关系，在音符开头/结尾生成装饰音。")
                    .size(11.5)
                    .color(MUTED),
            );
            ui.label(RichText::new("装饰模型（ornamentation.dnni）：").color(MUTED));
            ui.add(
                TextEdit::singleline(&mut dialog.model_text)
                    .hint_text("/sdcard/Download/ornamentation.dnni")
                    .desired_width(340.0),
            );
            if dialog.model_text.trim().is_empty() {
                ui.label(
                    RichText::new("留空时会自动在 Download / Documents 等目录中查找。")
                        .size(11.0)
                        .color(MUTED),
                );
            }
            ui.add(
                Slider::new(&mut dialog.attack, 50.0..=150.0)
                    .step_by(1.0)
                    .text("开头切分倾向（%）"),
            );
            ui.add(
                Slider::new(&mut dialog.release, 50.0..=150.0)
                    .step_by(1.0)
                    .text("结尾切分倾向（%）"),
            );
            ui.horizontal(|ui| {
                if ui.button("应用").clicked() {
                    submit = true;
                }
                if ui.button("取消").clicked() {
                    cancel = true;
                }
            });
        });
    if modal.should_close() || ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        cancel = true;
    }
    if submit {
        app.commit_lyric();
        app.editor.finish();
        let text = dialog.model_text.trim();
        let model = (!text.is_empty()).then(|| PathBuf::from(text));
        let options = OrnamentOptions {
            model,
            attack_tendency: dialog.attack,
            release_tendency: dialog.release,
        };
        match app.editor.ornament_selected_notes(options) {
            Ok(0) => app.status = "模型判断这些音符不需要装饰".into(),
            Ok(count) => app.status = format!("已为所选音符生成 {count} 处装饰"),
            Err(error) => app.error = Some(error),
        }
        return;
    }
    if !cancel {
        app.ornament_dialog = Some(dialog);
    }
}
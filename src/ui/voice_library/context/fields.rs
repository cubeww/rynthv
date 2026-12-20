use super::{text, weak};
use crate::synthesis::runtime::{ContextImportDialog, ContextImportPhase, ContextImportSource};
use eframe::egui::*;

/// 一帧里的交互结果：改了输入，或者要求弹内置文件浏览器。
#[derive(Default)]
pub(super) struct Outcome {
    pub edited: bool,
    pub pick_file: bool,
}

pub(super) fn show(ui: &mut Ui, dialog: &mut ContextImportDialog) -> Outcome {
    match dialog.source {
        ContextImportSource::SessionFile => Outcome {
            edited: session_file(ui, dialog),
            pick_file: false,
        },
        ContextImportSource::File => Outcome {
            edited: false,
            pick_file: file(ui, dialog),
        },
        ContextImportSource::Manual => Outcome {
            edited: manual(ui, dialog),
            pick_file: false,
        },
        ContextImportSource::Online => Outcome {
            edited: online(ui, dialog),
            pick_file: false,
        },
    }
}

fn session_file(ui: &mut Ui, dialog: &mut ContextImportDialog) -> bool {
    text(
        ui,
        "选择本机 Synthesizer V Studio 2 的 session 登录会话文件，无需启动原编辑器。",
    );
    weak(
        ui,
        "点击“导入”后才会读取，并将此声库的上下文保存到 RV 的 context.json。",
    );
    if let Some(path) = &dialog.session_path {
        ui.add(Label::new(path.display().to_string()).wrap());
    } else {
        weak(ui, "尚未选择会话文件");
    }
    if !ui.button("选择会话文件…").clicked() {
        return false;
    }
    let mut picker = crate::platform::dialog::FileDialog::new().set_title("选择 Synthesizer V Studio 2 的会话文件");
    if let Some(parent) = dialog.session_path.as_ref().and_then(|path| path.parent()) {
        picker = picker.set_directory(parent);
    }
    if let Some(path) = picker.pick_file() {
        dialog.session_path = Some(path);
        return true;
    }
    false
}

fn file(ui: &mut Ui, dialog: &mut ContextImportDialog) -> bool {
    text(ui, "选择包含此声库及对应模型代际的上下文 JSON 文件。");
    if let Some(path) = &dialog.file_path {
        ui.add(Label::new(path.display().to_string()).wrap());
    } else {
        weak(ui, "尚未选择文件");
    }
    // 走应用自带的文件浏览器：Android 上没有可用的系统选择器，
    // 内置的这套对 /sdcard 的读取也更可靠。
    ui.button("选择上下文文件…").clicked()
}

fn manual(ui: &mut Ui, dialog: &mut ContextImportDialog) -> bool {
    text(ui, "填写此声库及对应模型代际的 identity 模型条件值。");
    ui.add(
        TextEdit::singleline(&mut dialog.manual_identity)
            .desired_width(f32::INFINITY)
            .hint_text("十进制整数或 0x 十六进制")
            .password(true),
    )
    .changed()
}

fn online(ui: &mut Ui, dialog: &mut ContextImportDialog) -> bool {
    text(
        ui,
        "打开并登录 Synthesizer V Studio 2，选择其进程后导入。完成后可关闭原编辑器。",
    );
    if dialog.phase == ContextImportPhase::Discovering {
        ui.horizontal(|ui| {
            ui.spinner();
            text(ui, "正在查找已打开的编辑器…");
        });
        return false;
    }
    if dialog.sources.is_empty() {
        weak(ui, "未找到可用的编辑器进程。打开原编辑器后点击刷新。");
        return false;
    }
    let mut changed = false;
    ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
        for source in &dialog.sources {
            changed |= ui
                .radio_value(
                    &mut dialog.selected_process,
                    Some(source.process_id),
                    format!("{} · PID {}", source.label, source.process_id),
                )
                .changed();
        }
    });
    changed
}

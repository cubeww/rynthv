//! 触屏歌词编辑：直接调系统输入法（Java 侧的对话框 + EditText），
//! 所以中文、假名、罗马字都能打；确定后写回当前音符，自动跳到下一个。

use crate::{app::App, model::EntityId, platform, ui::theme::*};
use eframe::egui::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct LyricStudio {
    pub note: EntityId,
    pub buffer: String,
}

/// 输入法对话框是否由本界面打开着。
static KEYBOARD: AtomicBool = AtomicBool::new(false);

pub fn open(app: &mut App) {
    super::phonemes::phoneme_deactivate(app);
    super::piano::cancel_audition(app);
    super::tempo_input::finish(app);
    app.commit_lyric();
    app.editor.finish();
    let mut notes: Vec<_> = app.editor.notes().to_vec();
    notes.sort_by_key(|note| note.onset);
    let Some(first) = app
        .editor
        .selected
        .iter()
        .filter_map(|id| notes.iter().find(|note| note.id == *id))
        .min_by_key(|note| note.onset)
        .or_else(|| notes.first())
    else {
        app.status = "当前音轨还没有音符".into();
        return;
    };
    let lyric = first.lyrics.clone();
    app.lyric_studio = Some(LyricStudio {
        note: first.id,
        buffer: lyric.clone(),
    });
    app.editor.selected = std::collections::BTreeSet::from([first.id]);
    open_keyboard(app, &lyric);
}

fn open_keyboard(app: &mut App, text: &str) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!("歌词编辑：请求系统键盘（当前歌词 {text:?}）"));
    match platform::ime::start(text) {
        Ok(()) => {
            KEYBOARD.store(true, Ordering::Relaxed);
            #[cfg(target_os = "android")]
            crate::android_entry::log("歌词编辑：键盘请求已发出");
        }
        Err(error) => {
            #[cfg(target_os = "android")]
            crate::android_entry::log(format!("歌词编辑：键盘请求失败：{error}"));
            app.status = format!("打不开系统键盘：{error}");
        }
    }
}

fn close_keyboard() {
    if KEYBOARD.swap(false, Ordering::Relaxed) {
        platform::ime::stop();
    }
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut studio) = app.lyric_studio.take() else {
        close_keyboard();
        return;
    };
    let mut notes: Vec<_> = app.editor.notes().to_vec();
    notes.sort_by_key(|note| note.onset);
    if notes.is_empty() {
        close_keyboard();
        return;
    }
    let index = notes
        .iter()
        .position(|note| note.id == studio.note)
        .unwrap_or(0);
    let note = notes[index].clone();

    let mut close = false;
    let mut go: i32 = 0;
    let mut retry = false;

    // 系统键盘弹在 Java 那层，结果靠文件回传，所以面板开着时要持续续帧。
    ctx.request_repaint_after(std::time::Duration::from_millis(120));

    // 系统键盘那边点了确定 / 取消。
    if let Some(event) = platform::ime::poll() {
        #[cfg(target_os = "android")]
        crate::android_entry::log(format!(
            "歌词编辑：收到键盘结果 commit={} text={:?}",
            event.commit, event.text
        ));
        if event.commit {
            studio.buffer = event.text;
            app.editor.set_lyric(studio.note, studio.buffer.clone());
            if index + 1 < notes.len() {
                go = 1;
            } else {
                close = true;
            }
        } else {
            close = true;
        }
    }

    let width = (ctx.content_rect().width() - 40.0).clamp(260.0, 460.0);
    let area = Area::new(Id::new("lyric-studio"))
        .anchor(Align2::CENTER_TOP, vec2(0.0, 16.0))
        .constrain(true);
    Modal::new(Id::new("lyric-studio-modal"))
        .area(area)
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(55, 55, 57))
                .stroke(Stroke::new(1.0, Color32::from_rgb(73, 72, 76)))
                .corner_radius(6)
                .inner_margin(14),
        )
        .backdrop_color(Color32::from_black_alpha(20))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("歌词编辑")
                        .font(FontId::new(17.0, FontFamily::Name("SectionTitle".into()))),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}/{}   {}",
                            index + 1,
                            notes.len(),
                            pitch_name(note.pitch)
                        ))
                        .size(11.0)
                        .color(MUTED),
                    );
                });
            });

            Frame::new()
                .fill(CANVAS)
                .corner_radius(3)
                .inner_margin(vec2(10.0, 8.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let text = if studio.buffer.is_empty() {
                        RichText::new("（空）").size(20.0).color(MUTED)
                    } else {
                        RichText::new(studio.buffer.as_str()).size(24.0).color(TEXT)
                    };
                    ui.label(text);
                });

            ui.label(
                RichText::new("系统键盘上的输入框改成这一句，点「确定」写入并跳到下一个音符。")
                    .size(11.0)
                    .color(MUTED),
            );

            ui.horizontal(|ui| {
                let size = vec2((ui.available_width() - 8.0) / 2.0, 34.0);
                if ui
                    .add_sized(size, Button::new("◀ 上一个").fill(BUTTON_HOVER))
                    .clicked()
                {
                    go = -1;
                }
                if ui
                    .add_sized(size, Button::new("下一个 ▸").fill(BUTTON_HOVER))
                    .clicked()
                {
                    go = 1;
                }
            });

            ui.horizontal(|ui| {
                let size = vec2((ui.available_width() - 8.0) / 2.0, 36.0);
                if ui.add_sized(size, Button::new("关闭").fill(BUTTON_HOVER)).clicked() {
                    close = true;
                }
                if ui
                    .add_sized(
                        size,
                        Button::new(RichText::new("再打开键盘").color(CANVAS)).fill(GREEN),
                    )
                    .clicked()
                {
                    retry = true;
                }
            });
        });

    if retry {
        open_keyboard(app, &studio.buffer);
    }
    if go != 0 {
        let target = (index as i32 + go).clamp(0, notes.len() as i32 - 1);
        let next = notes[target as usize].clone();
        studio.note = next.id;
        studio.buffer = next.lyrics.clone();
        app.editor.selected = std::collections::BTreeSet::from([next.id]);
        open_keyboard(app, &studio.buffer);
        ctx.request_repaint();
    }
    if close {
        close_keyboard();
        return;
    }
    app.lyric_studio = Some(studio);
}

fn pitch_name(pitch: i32) -> String {
    let name = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ][pitch.rem_euclid(12) as usize];
    format!("{name}{}", pitch.div_euclid(12) - 1)
}
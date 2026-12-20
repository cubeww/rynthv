use crate::{
    app::App,
    editor::{LyricSelection, split_lyrics},
    ui::theme::*,
};
use eframe::egui::*;

#[cfg(not(target_os = "android"))]
use eframe::egui::text::{CCursor, CCursorRange};

#[cfg(target_os = "android")]
use crate::platform;

/// 把歌词编辑交给系统输入法（真正的 EditText，支持中文和粘贴）。
#[cfg(target_os = "android")]
fn request_system_input(app: &mut App, text: &str) -> bool {
    crate::android_entry::log(format!("填入歌词：请求系统键盘（{text:?}）"));
    match platform::ime::start(text) {
        Ok(()) => true,
        Err(error) => {
            app.status = format!("打不开系统键盘：{error}");
            false
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// 一段文字按字数批量铺到选中的音符上。
    Batch,
    /// 一个音符一行，逐条改。
    Rows,
}

pub struct FillLyrics {
    /// 选中的音符（可能为空）。
    selected: Option<LyricSelection>,
    /// 整条音轨的音符。
    whole: Option<LyricSelection>,
    /// 当前作用范围是不是「整轨」。
    scope_all: bool,
    text: String,
    repeat: bool,
    by_character: bool,
    focus: bool,
    /// Android 上正等系统键盘回传结果。
    waiting: bool,
    mode: Mode,
    /// 逐条编辑的内容，与当前范围的音符一一对应。
    rows: Vec<String>,
    /// 系统键盘正在改哪一行；None 表示在改批量文本框。
    pending_row: Option<usize>,
}

impl FillLyrics {
    fn active(&self) -> Option<&LyricSelection> {
        if self.scope_all {
            self.whole.as_ref().or(self.selected.as_ref())
        } else {
            self.selected.as_ref().or(self.whole.as_ref())
        }
    }

    fn count(&self) -> usize {
        self.active().map_or(0, LyricSelection::len)
    }
}

pub fn open(app: &mut App) {
    super::tempo_input::finish(app);
    app.commit_lyric();
    app.editor.finish();
    let selected = app.editor.lyric_selection().map(|(selection, _)| selection);
    let whole = app.editor.lyric_whole_track().map(|(selection, _)| selection);
    let scope_all = selected.is_none() && whole.is_some();
    let mut edit = FillLyrics {
        selected,
        whole,
        scope_all,
        text: String::new(),
        repeat: false,
        by_character: true,
        focus: true,
        waiting: false,
        mode: Mode::Batch,
        rows: Vec::new(),
        pending_row: None,
    };
    let Some(selection) = edit.active().cloned() else {
        app.status = "当前音轨没有可填词的音符".to_owned();
        return;
    };
    let lyrics = app.editor.lyrics_of(&selection);
    edit.text = lyrics.join(" ");
    edit.rows = lyrics;
    app.fill_lyrics = Some(edit);
}

pub fn show(app: &mut App, ctx: &Context) {
    let Some(mut edit) = app.fill_lyrics.take() else {
        return;
    };
    let width = (ctx.content_rect().width() - 80.0).clamp(200.0, 420.0);
    let input_height = (ctx.content_rect().height() - 340.0).clamp(80.0, 220.0);
    let mut submit = false;
    let mut cancel = false;
    let mut words = Vec::new();
    #[allow(unused_mut)]
    let mut input_request: Option<String> = None;
    let mut switch_scope = None;
    let modal = Modal::new(Id::new("fill-lyrics"))
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(55, 55, 57))
                .stroke(Stroke::new(1.0, Color32::from_rgb(73, 72, 76)))
                .corner_radius(4)
                .inner_margin(20),
        )
        .backdrop_color(Color32::from_black_alpha(30))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.label(
                RichText::new("歌词编辑")
                    .font(FontId::new(17.0, FontFamily::Name("SectionTitle".into()))),
            );

            // 作用范围：选中的音符 ↔ 整条音轨。
            let selected_notes = edit.selected.as_ref().map_or(0, LyricSelection::len);
            let whole_notes = edit.whole.as_ref().map_or(0, LyricSelection::len);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if selected_notes > 0 && whole_notes > selected_notes {
                    if ui
                        .selectable_label(!edit.scope_all, format!("选中的 {selected_notes} 个"))
                        .clicked()
                    {
                        switch_scope = Some(false);
                    }
                    if ui
                        .selectable_label(edit.scope_all, format!("整轨的 {whole_notes} 个"))
                        .clicked()
                    {
                        switch_scope = Some(true);
                    }
                } else {
                    ui.label(
                        RichText::new(format!("共 {} 个音符", whole_notes.max(selected_notes)))
                            .size(11.0)
                            .color(MUTED),
                    );
                }
            });

            // 两种编辑方式。
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui
                    .selectable_label(edit.mode == Mode::Batch, "按文本填入")
                    .clicked()
                {
                    edit.mode = Mode::Batch;
                    edit.pending_row = None;
                }
                if ui
                    .selectable_label(edit.mode == Mode::Rows, "逐条编辑")
                    .clicked()
                {
                    edit.mode = Mode::Rows;
                    edit.pending_row = None;
                    #[cfg(target_os = "android")]
                    if edit.waiting {
                        platform::ime::stop();
                        edit.waiting = false;
                    }
                }
            });

            match edit.mode {
                Mode::Batch => {
                    ui.label(RichText::new("用空格隔开字词，每个音符对应一个字词。").color(MUTED));
                    #[cfg(not(target_os = "android"))]
                    {
                        let input_id = Id::new("fill-lyrics-text");
                        if edit.focus {
                            TextEdit::store_state(ctx, input_id, Default::default());
                        }
                        Frame::new()
                            .fill(PANEL)
                            .stroke(Stroke::new(1.0, MUTED))
                            .corner_radius(4)
                            .inner_margin(5)
                            .show(ui, |ui| {
                                ScrollArea::vertical()
                                    .id_salt("fill-lyrics-scroll")
                                    .max_height(input_height)
                                    .min_scrolled_height(input_height)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        let input = ui.add(
                                            TextEdit::multiline(&mut edit.text)
                                                .id(input_id)
                                                .desired_width(f32::INFINITY)
                                                .min_size(vec2(0.0, input_height))
                                                .frame(Frame::NONE)
                                                .margin(0.0),
                                        );
                                        if edit.focus {
                                            input.request_focus();
                                            if let Some(mut state) =
                                                TextEdit::load_state(ctx, input.id)
                                            {
                                                state.cursor.set_char_range(Some(
                                                    CCursorRange::two(
                                                        CCursor::new(0),
                                                        CCursor::new(edit.text.chars().count()),
                                                    ),
                                                ));
                                                state.store(ctx, input.id);
                                            }
                                            edit.focus = false;
                                            ctx.request_repaint();
                                        }
                                    });
                            });
                    }
                    // 手机端：egui 的自绘输入框既打不出中文，也粘贴不了。这里改成点一下
                    // 就交给系统输入法（真正的 EditText），中文、候选词、粘贴都由系统负责。
                    #[cfg(target_os = "android")]
                    {
                        edit.focus = false;
                        let empty = edit.text.trim().is_empty();
                        let shown = if empty {
                            "点这里用系统键盘输入歌词\n支持中文、候选词和粘贴".to_string()
                        } else {
                            edit.text.clone()
                        };
                        let active_row = edit.pending_row.is_none() && edit.waiting;
                        Frame::new()
                            .fill(PANEL)
                            .stroke(Stroke::new(1.0, if active_row { GREEN } else { MUTED }))
                            .corner_radius(4)
                            .inner_margin(8)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let response = ui.add_sized(
                                    vec2(ui.available_width(), input_height.max(72.0)),
                                    Button::new(
                                        RichText::new(shown)
                                            .size(18.0)
                                            .color(if empty { MUTED } else { TEXT }),
                                    )
                                    .wrap_mode(TextWrapMode::Wrap)
                                    .frame(false),
                                );
                                if response.clicked() {
                                    input_request = Some(edit.text.clone());
                                }
                            });
                    }
                    ui.checkbox(&mut edit.repeat, "循环填入");
                    ui.checkbox(&mut edit.by_character, "逐字填入").on_hover_text(
                        "拆分汉字、假名和韩文音节；拼音、罗马字及英文按空格分词。",
                    );
                    words = split_lyrics(&edit.text, edit.by_character);
                    let notes = edit.count();
                    let hint = if words.is_empty() {
                        format!("已选择 {notes} 个音符，请输入歌词。")
                    } else if edit.repeat {
                        format!("{} 个字词 · 循环填入 {notes} 个音符", words.len())
                    } else if words.len() > notes {
                        format!(
                            "填入 {notes} 个音符 · 多出的 {} 个字词不填入",
                            words.len() - notes
                        )
                    } else if words.len() < notes {
                        format!("填入 {} / {notes} 个音符 · 其余保留原歌词", words.len())
                    } else {
                        format!("{} 个字词 · 填入 {notes} 个音符", words.len())
                    };
                    ui.label(RichText::new(hint).size(11.0).color(MUTED))
                        .on_hover_text("更改歌词时会清除对应音符的自定义音素，以便重新生成发音。");
                }
                Mode::Rows => {
                    ui.label(
                        RichText::new("点一行直接改这个音符的歌词；空着的音符合成时自动跳过。")
                            .color(MUTED),
                    );
                    let list_height = (ctx.content_rect().height() - 360.0).clamp(120.0, 420.0);
                    Frame::new()
                        .fill(PANEL)
                        .stroke(Stroke::new(1.0, MUTED))
                        .corner_radius(4)
                        .inner_margin(6)
                        .show(ui, |ui| {
                            ScrollArea::vertical()
                                .id_salt("fill-lyrics-rows")
                                .max_height(list_height)
                                .min_scrolled_height(list_height)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    for (index, row) in edit.rows.iter_mut().enumerate() {
                                        ui.horizontal(|ui| {
                                            ui.add_sized(
                                                vec2(34.0, 26.0),
                                                Label::new(
                                                    RichText::new(format!("{}", index + 1))
                                                        .size(11.0)
                                                        .color(MUTED),
                                                ),
                                            );
                                            #[cfg(target_os = "android")]
                                            {
                                                let waiting_here =
                                                    edit.waiting && edit.pending_row == Some(index);
                                                let empty = row.trim().is_empty();
                                                let shown = if empty {
                                                    "（空）".to_owned()
                                                } else {
                                                    row.clone()
                                                };
                                                let response = ui.add_sized(
                                                    vec2(ui.available_width() - 6.0, 32.0),
                                                    Button::new(
                                                        RichText::new(shown)
                                                            .size(15.0)
                                                            .color(if empty { MUTED } else { TEXT }),
                                                    )
                                                    .frame(true)
                                                    .fill(if waiting_here {
                                                        BUTTON_HOVER
                                                    } else {
                                                        CANVAS
                                                    }),
                                                );
                                                if response.clicked() {
                                                    edit.pending_row = Some(index);
                                                    input_request = Some(row.clone());
                                                }
                                            }
                                            #[cfg(not(target_os = "android"))]
                                            {
                                                ui.add_sized(
                                                    vec2(ui.available_width() - 6.0, 26.0),
                                                    TextEdit::singleline(row)
                                                        .id(Id::new(("fill-lyric-row", index)))
                                                        .margin(vec2(4.0, 1.0)),
                                                );
                                            }
                                        });
                                    }
                                });
                        });
                    let filled = edit
                        .rows
                        .iter()
                        .filter(|row| !row.trim().is_empty())
                        .count();
                    ui.label(
                        RichText::new(format!("已填 {filled} / {} 个音符", edit.rows.len()))
                            .size(11.0)
                            .color(MUTED),
                    );
                }
            }

            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let size = vec2(106.0, 34.0);
                let ready = match edit.mode {
                    Mode::Batch => !words.is_empty(),
                    Mode::Rows => !edit.rows.is_empty(),
                };
                submit = ui
                    .add_enabled(
                        ready,
                        Button::new(RichText::new("确定").color(CANVAS))
                            .fill(GREEN)
                            .min_size(size),
                    )
                    .on_hover_text("Ctrl+Enter 确定")
                    .clicked();
                cancel = ui
                    .add_sized(size, Button::new("取消").fill(BUTTON_HOVER))
                    .clicked();
            });
        });
    if let Some(scope_all) = switch_scope {
        edit.scope_all = scope_all;
        edit.waiting = false;
        #[cfg(target_os = "android")]
        platform::ime::stop();
        edit.pending_row = None;
        if let Some(selection) = edit.active().cloned() {
            edit.rows = app.editor.lyrics_of(&selection);
        }
        ctx.request_repaint();
    }
    #[cfg(target_os = "android")]
    if let Some(text) = input_request.take() {
        if request_system_input(app, &text) {
            edit.waiting = true;
        }
    }

    #[cfg(target_os = "android")]
    if edit.waiting
        && let Some(event) = platform::ime::poll()
    {
        edit.waiting = false;
        if event.commit {
            match edit.pending_row {
                Some(index) if index < edit.rows.len() => {
                    edit.rows[index] = event.text;
                }
                _ => edit.text = event.text,
            }
        }
        edit.pending_row = None;
        ctx.request_repaint();
    }

    if modal.is_top_modal && !modal.any_popup_open {
        cancel |= ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        submit |= ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Enter));
    }
    if cancel {
        ctx.memory_mut(|m| m.surrender_focus(Id::new("fill-lyrics-text")));
        #[cfg(target_os = "android")]
        if edit.waiting {
            platform::ime::stop();
        }
        return;
    }
    if submit {
        let changed = match (edit.mode, edit.active().cloned()) {
            (Mode::Batch, Some(selection)) if !words.is_empty() => {
                app.editor.fill_lyrics(&selection, &words, edit.repeat)
            }
            (Mode::Rows, Some(selection)) => app.editor.set_lyrics(&selection, &edit.rows),
            _ => 0,
        };
        app.status = format!("已更新 {changed} 个音符的歌词");
        ctx.memory_mut(|m| m.surrender_focus(Id::new("fill-lyrics-text")));
    } else {
        app.fill_lyrics = Some(edit);
    }
}

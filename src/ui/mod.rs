pub mod arrangement;
pub mod arrangement_tracks;
pub mod audio_notes;
pub mod chrome;
pub mod export_dialog;
pub mod file_browser;
pub mod fill_lyrics;
pub mod lyric_studio;
pub mod group_edit;
pub mod group_geometry;
pub mod guide;
pub mod icons;
pub mod instrumental;
mod lane_tabs;
pub mod lanes;
pub mod midi_import;
pub mod ornament;
pub mod panels;
pub mod phonemes;
pub mod piano;
pub mod quantize;
pub mod rename;
pub mod retakes;
pub mod scale;
pub mod scrollbars;
pub mod settings;
mod render_progress;
pub mod state;
pub mod synthesis;
pub mod tempo_detect;
pub mod tempo_input;
pub mod theme;
pub mod time_edit;
pub mod time_tracks;
pub mod timeline;
pub mod tool_rail;
mod track_color;
pub mod track_header;
pub mod transport;
pub mod view_pan;
pub mod voice_library;
pub mod workspace;

use eframe::egui::*;
pub fn child(ui: &mut Ui, rect: Rect, id: impl std::hash::Hash + std::fmt::Debug) -> Ui {
    let mut child = ui.new_child(UiBuilder::new().id(Id::new(id)).max_rect(rect));
    child.set_clip_rect(ui.clip_rect().intersect(rect));
    child
}
pub fn label(ui: &Ui, pos: Pos2, text: impl ToString, color: Color32) {
    ui.painter().text(
        pos,
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(12.0),
        color,
    );
}

pub fn section_title(ui: &mut Ui, text: &str, payload: state::DragPayload) -> Response {
    let response = ui.add(
        Label::new(
            RichText::new(text)
                .font(theme::section_title_font())
                .color(theme::TEXT),
        )
        .selectable(false)
        .sense(Sense::drag()),
    );
    response.dnd_set_drag_payload(payload);
    response.on_hover_cursor(CursorIcon::Default)
}

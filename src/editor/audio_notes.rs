use super::Editor;
use crate::{game::ExtractedNote, model::*};

impl Editor {
    /// 把「从音频提取音符」的结果（相对音频起点的秒数）写成一条新的歌声轨：
    /// 生成一个音符组，整组定位到第一个音符处，并选中全部音符。
    pub fn add_audio_notes_track(
        &mut self,
        base_name: &str,
        notes: &[ExtractedNote],
        onset_seconds: f64,
    ) -> Result<(EntityId, usize), String> {
        if self.is_editing() {
            return Err("正在编辑中，无法写入提取的音符".into());
        }
        let time = &self.project.time;
        let mut converted: Vec<(i64, i64, i32)> = Vec::with_capacity(notes.len());
        for note in notes {
            if !note.pitch.is_finite() {
                continue;
            }
            let start = time.position_at((onset_seconds + note.onset).max(0.0));
            let mut end = time.position_at((onset_seconds + note.offset).max(0.0));
            if end <= start {
                end = start + 1;
            }
            let pitch = note.pitch.round().clamp(0.0, 127.0) as i32;
            converted.push((start, end - start, pitch));
        }
        if converted.is_empty() {
            return Err("没有提取到可写入的音符".into());
        }
        converted.sort_by_key(|(start, duration, pitch)| (*start, *start + *duration, *pitch));
        let name = self.unique_audio_note_track_name(base_name);
        let first = converted[0].0;
        let last_end = converted
            .iter()
            .map(|(start, duration, _)| start.saturating_add(*duration))
            .max()
            .unwrap_or(first)
            .max(first + 1);
        self.begin("从音频提取音符");
        let mut track = Track::new(self.project.tracks.len());
        track.name = name.clone();
        track.disp_color = self.project.next_track_color();
        let track_id = track.id;
        let mut group = Group::new(&name);
        let mut selected = std::collections::BTreeSet::new();
        for (start, duration, pitch) in &converted {
            let note = Note::new(*start - first, *duration, *pitch);
            selected.insert(note.id);
            group.notes.push(note);
        }
        let mut reference = GroupRef::new(&group, last_end);
        reference.blick_absolute_begin = first;
        reference.blick_offset = first;
        let reference_id = reference.id;
        track.groups.push(reference);
        self.project.library.push(group);
        self.project.tracks.push(track);
        self.track = track_id;
        self.reference = Some(reference_id);
        self.selected = selected;
        self.finish();
        Ok((track_id, converted.len()))
    }

    fn unique_audio_note_track_name(&self, base: &str) -> String {
        let base = if base.trim().is_empty() { "音频提取" } else { base.trim() };
        let taken = |candidate: &str| {
            self.project
                .tracks
                .iter()
                .any(|track| track.name == candidate)
        };
        if !taken(base) {
            return base.to_owned();
        }
        let mut index = 2usize;
        loop {
            let candidate = format!("{base} {index}");
            if !taken(&candidate) {
                return candidate;
            }
            index += 1;
        }
    }
}
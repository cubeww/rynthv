use super::Editor;
use crate::model::*;

impl Editor {
    /// Incoming time and pitch are in project coordinates.
    pub fn add_note(&mut self, global: i64, duration: i64, pitch: i32) -> Option<EntityId> {
        let global = global.max(0);
        if !self.prepare_note_target(global) {
            return None;
        }
        let reference = self.active_ref()?;
        // The instance boundary clips the display, not the requested note duration.
        let note = Note::new(
            global - reference.blick_offset,
            duration.max(1),
            (pitch - reference.pitch_offset).clamp(0, 127),
        );
        let id = note.id;
        self.group_mut()?.notes.push(note);
        self.selected.clear();
        self.selected.insert(id);
        Some(id)
    }
    pub fn delete_selected(&mut self) {
        self.begin("删除音符");
        let selected = self.selected.clone();
        if let Some(group) = self.group_mut() {
            group.notes.retain(|n| !selected.contains(&n.id));
        }
        self.selected.clear();
        self.finish();
    }
    pub fn transpose(&mut self, amount: i32) {
        self.begin("移调");
        let selected = self.selected.clone();
        if let Some(group) = self.group_mut() {
            for n in &mut group.notes {
                if selected.contains(&n.id) {
                    n.pitch = (n.pitch + amount).clamp(0, 127);
                }
            }
        }
        self.finish();
    }
    pub fn mute_selected(&mut self) {
        self.begin("静音音符");
        let selected = self.selected.clone();
        let mute = self
            .notes()
            .iter()
            .filter(|n| selected.contains(&n.id))
            .any(|n| !n.muted());
        if let Some(group) = self.group_mut() {
            for n in &mut group.notes {
                if selected.contains(&n.id) {
                    n.attributes.insert("muted".into(), mute.into());
                }
            }
        }
        self.finish();
    }
    pub fn add_track(&mut self) {
        self.begin("创建音轨");
        let mut t = Track::new(self.project.tracks.len());
        t.disp_color = self.project.next_track_color();
        self.track = t.id;
        self.reference = None;
        self.project.tracks.push(t);
        self.selected.clear();
        self.finish();
    }
    pub fn set_track_color(&mut self, id: EntityId, color: TrackColor) {
        let Some(index) = self.project.tracks.iter().position(|t| t.id == id) else {
            return;
        };
        if self.project.tracks[index].disp_color == color {
            return;
        }
        self.begin("修改音轨颜色");
        self.project.tracks[index].disp_color = color;
        self.finish();
    }
    pub fn set_lyric(&mut self, id: EntityId, lyric: String) {
        self.begin("填入歌词");
        if let Some(n) = self
            .group_mut()
            .and_then(|g| g.notes.iter_mut().find(|n| n.id == id))
            && n.lyrics != lyric
        {
            n.lyrics = lyric;
            n.phonemes.clear();
            n.attributes.remove("phonemes");
        }
        self.finish();
    }
}

impl Editor {
    /// 清除所选音符的手动音素（恢复按歌词自动读音）。
    pub fn reset_phonemes(&mut self) -> usize {
        if self.selected.is_empty() || self.is_editing() {
            return 0;
        }
        let selected = self.selected.clone();
        self.begin("重置音素");
        let mut changed = 0;
        if let Some(group) = self.group_mut() {
            for note in &mut group.notes {
                if selected.contains(&note.id)
                    && (!note.phonemes.is_empty()
                        || note.attributes.contains_key("phonemes")
                        || note.extra.contains_key("rynthvLegacyPhonemes"))
                {
                    note.phonemes.clear();
                    note.attributes.remove("phonemes");
                    note.extra.remove("rynthvLegacyPhonemes");
                    changed += 1;
                }
            }
        }
        self.finish();
        changed
    }

    /// 重置所选音符的时值与音素编辑（恢复均分音节、清除时值偏移和手动音素）。
    pub fn reset_timing_and_phonemes(&mut self) -> usize {
        if self.selected.is_empty() || self.is_editing() {
            return 0;
        }
        let selected = self.selected.clone();
        self.begin("重置时值与音素");
        let mut changed = 0;
        if let Some(group) = self.group_mut() {
            for note in &mut group.notes {
                if !selected.contains(&note.id) {
                    continue;
                }
                let mut updated = false;
                if note
                    .attributes
                    .get("evenSyllableDuration")
                    .and_then(|v| v.as_bool())
                    != Some(true)
                {
                    note.attributes
                        .insert("evenSyllableDuration".into(), true.into());
                    updated = true;
                }
                if note.attributes.remove("tNoteOffset").is_some() {
                    updated = true;
                }
                if note.attributes.remove("phonemes").is_some() {
                    updated = true;
                }
                if !note.phonemes.is_empty() {
                    note.phonemes.clear();
                    updated = true;
                }
                if updated {
                    changed += 1;
                }
            }
        }
        self.finish();
        changed
    }

    /// 清除所选音符的走音（detune）偏移。
    pub fn reset_detuned_notes(&mut self) -> usize {
        if self.selected.is_empty() || self.is_editing() {
            return 0;
        }
        let selected = self.selected.clone();
        self.begin("重置走音音符");
        let mut changed = 0;
        if let Some(group) = self.group_mut() {
            for note in &mut group.notes {
                if !selected.contains(&note.id) {
                    continue;
                }
                let detune = note
                    .extra
                    .get("detune")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                if detune != 0.0 {
                    note.extra.insert("detune".into(), 0.into());
                    changed += 1;
                }
            }
        }
        self.finish();
        changed
    }
}

use super::Editor;
use crate::model::*;

#[derive(Clone, Copy)]
pub enum GroupEdit {
    Move,
    Left,
    Right,
}

impl Editor {
    /// Creates a finite instance. Caller owns the undo transaction.
    pub fn insert_group(&mut self, track_id: EntityId, start: i64, duration: i64) -> EntityId {
        let track = self
            .project
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .expect("target track exists");
        let group = Group::new(&track.name);
        let mut reference = track.main_ref.clone();
        reference.renew_identity();
        reference.group_id = group.uuid.clone();
        reference.blick_absolute_begin = start.max(0);
        reference.blick_absolute_end = start.max(0).saturating_add(duration.max(1));
        reference.blick_offset = start.max(0);
        reference.pitch_offset = 0;
        let id = reference.id;
        self.project.library.push(group);
        self.project
            .tracks
            .iter_mut()
            .find(|t| t.id == track_id)
            .unwrap()
            .groups
            .push(reference);
        self.track = track_id;
        self.reference = Some(id);
        self.selected.clear();
        id
    }

    /// 同一音符组被多条音轨引用时视为“链接组”。
    pub fn is_group_linked(&self, reference: EntityId) -> bool {
        let Some(target) = self
            .project
            .tracks
            .iter()
            .flat_map(Track::references)
            .find(|r| r.id == reference)
        else {
            return false;
        };
        self.project
            .tracks
            .iter()
            .flat_map(Track::references)
            .filter(|r| r.group_id == target.group_id)
            .count()
            > 1
    }

    /// 解除组链接：给这条引用一份独立的音符组副本，其他引用不受影响。
    pub fn unlink_group(&mut self, reference: EntityId) -> bool {
        if self.is_editing() || !self.is_group_linked(reference) {
            return false;
        }
        let Some(group_id) = self
            .project
            .tracks
            .iter()
            .flat_map(Track::references)
            .find(|r| r.id == reference)
            .map(|r| r.group_id.clone())
        else {
            return false;
        };
        let Some(mut group) = self.project.group(&group_id).cloned() else {
            return false;
        };
        let old_ids: Vec<EntityId> = group.notes.iter().map(|n| n.id).collect();
        group.uuid = uuid::Uuid::new_v4().to_string();
        for note in &mut group.notes {
            note.renew_identity();
        }
        let new_ids: Vec<EntityId> = group.notes.iter().map(|n| n.id).collect();
        let new_uuid = group.uuid.clone();
        self.begin("解除组链接");
        self.project.library.push(group);
        for track in &mut self.project.tracks {
            if track.main_ref.id == reference {
                track.main_ref.group_id = new_uuid.clone();
            }
            for r in &mut track.groups {
                if r.id == reference {
                    r.group_id = new_uuid.clone();
                }
            }
        }
        if self.reference == Some(reference) {
            self.selected = old_ids
                .iter()
                .zip(&new_ids)
                .filter(|(old, _)| self.selected.contains(old))
                .map(|(_, new)| *new)
                .collect();
        }
        self.finish();
        true
    }

    pub fn add_group_at(&mut self, track: EntityId, at: i64) {
        if self
            .project
            .tracks
            .iter()
            .find(|t| t.id == track)
            .is_none_or(Track::is_instrumental)
        {
            return;
        }
        self.begin("插入音符组");
        self.insert_group(track, at, 32 * QUARTER);
        self.finish();
    }
    pub fn add_group(&mut self) {
        self.add_group_at(self.track, self.transport.position);
    }

    pub fn group_at(&self, global: i64) -> Option<EntityId> {
        self.active_ref()
            .filter(|r| r.contains(global))
            .map(|r| r.id)
            .or_else(|| {
                self.current_track()
                    .visible_references()
                    .filter(|r| r.contains(global))
                    .last()
                    .map(|r| r.id)
            })
    }
    /// Only an actually empty track gains an automatic group on note creation.
    pub fn prepare_note_target(&mut self, global: i64) -> bool {
        if self.current_track().is_instrumental() {
            return false;
        }
        if let Some(id) = self.group_at(global) {
            if self.reference != Some(id) {
                self.reference = Some(id);
                self.selected.clear();
            }
            return true;
        }
        if self.current_track().visible_references().next().is_some() {
            return false;
        }
        let start = self
            .project
            .time
            .bars(beats(global))
            .last()
            .map_or(0, |b| ticks(b.0));
        self.insert_group(self.track, start, 32 * QUARTER);
        true
    }
    /// Move translates the instance; resizing only changes its visible interval.
    pub fn edit_group(
        &mut self,
        original: &GroupRef,
        destination: EntityId,
        kind: GroupEdit,
        delta: i64,
        minimum: i64,
    ) {
        let Some(source) = self
            .project
            .tracks
            .iter()
            .position(|t| t.groups.iter().any(|r| r.id == original.id))
        else {
            return;
        };
        let Some(target) = self.project.tracks.iter().position(|t| t.id == destination) else {
            return;
        };
        if self.project.tracks[target].is_instrumental() {
            return;
        }
        let Some(index) = self.project.tracks[source]
            .groups
            .iter()
            .position(|r| r.id == original.id)
        else {
            return;
        };
        let mut updated = original.clone();
        match kind {
            GroupEdit::Move => {
                let delta = delta.max(-original.blick_absolute_begin);
                updated.blick_absolute_begin += delta;
                if updated.blick_absolute_end >= 0 {
                    updated.blick_absolute_end += delta;
                }
                updated.blick_offset += delta;
            }
            GroupEdit::Left => {
                updated.blick_absolute_begin = (original.blick_absolute_begin + delta)
                    .clamp(0, original.visible_end().saturating_sub(minimum).max(0))
            }
            GroupEdit::Right => {
                updated.blick_absolute_end = (original.visible_end().saturating_add(delta))
                    .max(original.blick_absolute_begin.saturating_add(minimum))
            }
        }
        if source == target {
            self.project.tracks[source].groups[index] = updated;
        } else {
            self.project.tracks[source].groups.remove(index);
            self.project.tracks[target].groups.push(updated);
        }
        self.track = destination;
        self.reference = Some(original.id);
    }
    pub fn delete_group(&mut self, id: EntityId) {
        let Some(group_id) = self
            .project
            .tracks
            .iter()
            .flat_map(|t| &t.groups)
            .find(|r| r.id == id)
            .map(|r| r.group_id.clone())
        else {
            return;
        };
        self.begin("删除音符组");
        for track in &mut self.project.tracks {
            track.groups.retain(|r| r.id != id);
        }
        self.remove_unreferenced_groups(&[group_id]);
        if self.reference == Some(id) {
            self.reference = None;
            self.selected.clear();
        }
        self.finish();
    }
    pub fn rename_group(&mut self, id: EntityId, name: String) {
        let group_id = self
            .project
            .tracks
            .iter()
            .flat_map(Track::references)
            .find(|r| r.id == id)
            .map(|r| r.group_id.clone());
        if let Some(group_id) = group_id {
            self.begin("重命名音符组");
            self.project.group_mut(&group_id).unwrap().name = name;
            self.finish();
        }
    }
    pub fn rename_track(&mut self, id: EntityId, name: String) {
        self.begin("重命名音轨");
        if let Some(track) = self.project.tracks.iter_mut().find(|t| t.id == id) {
            track.name = name;
        }
        self.finish();
    }
    pub fn delete_track(&mut self, id: EntityId) {
        if self.project.tracks.len() <= 1 {
            return;
        }
        let Some(index) = self.project.tracks.iter().position(|t| t.id == id) else {
            return;
        };
        self.begin("删除音轨");
        let track = self.project.tracks.remove(index);
        let affected: Vec<_> = track.groups.iter().map(|r| r.group_id.clone()).collect();
        if self
            .project
            .tracks
            .iter()
            .flat_map(Track::references)
            .any(|r| r.group_id == track.main_group.uuid)
        {
            self.project.library.push(track.main_group);
        }
        self.remove_unreferenced_groups(&affected);
        self.update_track_order();
        self.finish();
    }
    pub fn reorder_track(&mut self, id: EntityId, delta: isize) {
        let Some(index) = self.project.tracks.iter().position(|t| t.id == id) else {
            return;
        };
        let target =
            (index as isize + delta).clamp(0, self.project.tracks.len() as isize - 1) as usize;
        if index == target {
            return;
        }
        self.begin("调整音轨顺序");
        let track = self.project.tracks.remove(index);
        self.project.tracks.insert(target, track);
        self.update_track_order();
        self.finish();
    }
    /// 把音轨拖到指定位置（0 起，按最终顺序算）。
    pub fn move_track_to(&mut self, id: EntityId, target: usize) -> bool {
        let Some(index) = self.project.tracks.iter().position(|t| t.id == id) else {
            return false;
        };
        let target = target.min(self.project.tracks.len().saturating_sub(1));
        if index == target {
            return false;
        }
        self.begin("调整音轨顺序");
        let track = self.project.tracks.remove(index);
        self.project.tracks.insert(target, track);
        self.update_track_order();
        self.finish();
        true
    }
    /// 在 at 处把音轨切成两条：切点之后的内容落到紧随其后的新音轨，
    /// 跨过切点的音符两边各留一半，附加音符组按可见窗口拆成两个引用。
    pub fn split_track(&mut self, id: EntityId, at: i64) -> Result<String, String> {
        let Some(index) = self.project.tracks.iter().position(|t| t.id == id) else {
            return Err("找不到这条音轨".into());
        };
        if at <= 0 {
            return Err("先把播放头移到要切分的位置（不能在 0 处切）".into());
        }
        if self.project.tracks[index].is_instrumental() {
            return Err("伴奏轨暂不支持切分".into());
        }
        let carries = {
            let track = &self.project.tracks[index];
            track
                .main_group
                .notes
                .iter()
                .any(|note| note.onset + note.duration > at)
                || track.groups.iter().any(|reference| reference.visible_end() > at)
        };
        if !carries {
            return Err("切分位置之后没有内容，播放头往后挪一点再切".into());
        }

        let name = self.project.tracks[index].name.clone();
        let color = self.project.next_track_color();
        let mut tail = Track::new(self.project.tracks.len());
        tail.name = format!("{name} · 切分");
        tail.disp_color = color;

        self.begin("切分音轨");
        // 主音符组：onset 相对主引用，先换算成绝对位置再比切点。
        let offset = self.project.tracks[index].main_ref.blick_offset;
        let mut kept = Vec::new();
        let mut moved = Vec::new();
        for mut note in std::mem::take(&mut self.project.tracks[index].main_group.notes) {
            let start = note.onset + offset;
            let end = start + note.duration;
            if start >= at {
                note.onset = start;
                moved.push(note);
            } else if end > at {
                let mut rest = note.clone();
                rest.renew_identity();
                rest.onset = at;
                rest.duration = end - at;
                rest.phonemes.clear();
                note.duration = at - start;
                note.phonemes.clear();
                kept.push(note);
                moved.push(rest);
            } else {
                kept.push(note);
            }
        }
        self.project.tracks[index].main_group.notes = kept;
        tail.main_group.notes = moved;
        // 主引用原本若写死了结尾，切点之后交给新轨。
        if self.project.tracks[index].main_ref.blick_absolute_end >= 0 {
            self.project.tracks[index].main_ref.blick_absolute_end = at;
        }

        // 附加音符组：整块在切点后的搬走，跨切点的两边各挂一个可见窗口。
        let mut rest_groups = Vec::new();
        for mut reference in std::mem::take(&mut self.project.tracks[index].groups) {
            if reference.blick_absolute_begin >= at {
                tail.groups.push(reference);
            } else if reference.visible_end() > at {
                let mut right = reference.clone();
                right.renew_identity();
                right.blick_absolute_begin = at;
                reference.blick_absolute_end = at;
                rest_groups.push(reference);
                tail.groups.push(right);
            } else {
                rest_groups.push(reference);
            }
        }
        self.project.tracks[index].groups = rest_groups;

        self.project.tracks.insert(index + 1, tail);
        self.update_track_order();
        // 选中的音符可能已经搬到新轨，清掉选择免得后续编辑打空。
        self.reference = None;
        self.selected.clear();
        self.finish();
        #[cfg(target_os = "android")]
        crate::android_entry::log(format!(
            "切分音轨：{name} @ {at}，新轨在 {}",
            index + 1
        ));
        Ok(format!("已在播放头处切分音轨：{name}"))
    }
    fn update_track_order(&mut self) {
        for (index, track) in self.project.tracks.iter_mut().enumerate() {
            track.disp_order = index as i32;
        }
    }
    fn remove_unreferenced_groups(&mut self, affected: &[String]) {
        let ids: std::collections::BTreeSet<_> = self
            .project
            .tracks
            .iter()
            .flat_map(Track::references)
            .map(|r| r.group_id.clone())
            .collect();
        self.project
            .library
            .retain(|g| !affected.contains(&g.uuid) || ids.contains(&g.uuid));
    }
}

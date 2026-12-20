mod rhythm;

use super::Editor;
use crate::model::{EntityId, QUARTER, ticks};

/// 短静音阈值可选档位（单位：拍）。
pub const SHORT_SILENCE_THRESHOLDS: [(&str, i64); 7] = [
    ("1/1 拍", QUARTER),
    ("1/2 拍", QUARTER / 2),
    ("1/4 拍", QUARTER / 4),
    ("1/8 拍", QUARTER / 8),
    ("1/16 拍", QUARTER / 16),
    ("1/32 拍", QUARTER / 32),
    ("1/64 拍", QUARTER / 64),
];

pub const DEFAULT_SILENCE_THRESHOLD_INDEX: usize = 3;

/// 对齐网格可选步长（单位：拍）。
pub const GRID_STEPS: [(&str, f64); 5] = [
    ("1 拍（1/4 音符）", 1.0),
    ("1/2 拍（1/8 音符）", 0.5),
    ("1/4 拍（1/16 音符）", 0.25),
    ("1/3 拍（三连音）", 1.0 / 3.0),
    ("1/6 拍（三连音）", 1.0 / 6.0),
];

impl Editor {
    /// 把所选音符的起点和终点对齐到给定网格（单位：blick）。
    pub fn snap_notes_to_grid(&mut self, grid: i64, _sync_parameters: bool) -> usize {
        if self.selected.is_empty() || grid <= 0 || self.is_editing() {
            return 0;
        }
        let Some(reference) = self.active_ref().cloned() else {
            return 0;
        };
        let selected = self.selected.clone();
        let has_target = self
            .group()
            .is_some_and(|group| {
                group
                    .notes
                    .iter()
                    .any(|n| selected.contains(&n.id) && reference.note_range(n).is_some())
            });
        if !has_target {
            return 0;
        }

        self.begin("对齐网格");
        let mut changed = 0;
        if let Some(group) = self.group_mut() {
            for note in &mut group.notes {
                if !selected.contains(&note.id) || reference.note_range(note).is_none() {
                    continue;
                }
                let global_start = reference.blick_offset + note.onset;
                let global_end = global_start.saturating_add(note.duration);
                let new_global_start = snap_blick(global_start, grid).max(0);
                let new_global_end = snap_blick(global_end, grid).max(new_global_start + grid);
                let new_onset = new_global_start - reference.blick_offset;
                let new_duration = new_global_end - new_global_start;
                if note.onset != new_onset || note.duration != new_duration {
                    note.onset = new_onset;
                    note.duration = new_duration;
                    changed += 1;
                }
            }
        }
        self.finish();
        changed
    }

    /// 智能量化：在保持音符先后与不重叠的前提下，把所选音符的起止移到节奏上
    /// 更整齐的位置（按节拍网格的强弱位置打分）。`simplicity` 取 -5..=5。
    pub fn smart_quantize_selected(&mut self, simplicity: f32) -> Result<usize, String> {
        if self.is_editing() || self.selected.is_empty() {
            return Ok(0);
        }
        if !simplicity.is_finite() || !(-5.0..=5.0).contains(&simplicity) {
            return Err("节奏简化程度超出范围（-5 到 5）".into());
        }
        let offset = self
            .active_ref()
            .ok_or("当前没有选中的音符组")?
            .blick_offset;
        let mut notes = self
            .notes()
            .iter()
            .filter(|n| self.selected.contains(&n.id))
            .map(|n| {
                (
                    n.id,
                    n.onset.saturating_add(offset),
                    n.onset.saturating_add(n.duration).saturating_add(offset),
                )
            })
            .collect::<Vec<_>>();
        notes.sort_by_key(|n| (n.1, n.2));
        let Some(first) = notes.first() else {
            return Ok(0);
        };
        if notes.iter().any(|(_, begin, end)| end <= begin)
            || notes.windows(2).any(|pair| pair[0].2 > pair[1].1)
        {
            return Err("智能量化要求所选音符互不重叠且时值为正".into());
        }
        let last_end = notes.last().unwrap().2;
        let mut intervals = vec![(first.1.saturating_sub(QUARTER), first.1)];
        let mut owners: Vec<Option<EntityId>> = vec![None];
        for (id, begin, end) in notes {
            let prior = intervals.last_mut().unwrap();
            let prior_end = prior.1;
            if begin > prior_end {
                intervals.push((prior_end, begin));
                owners.push(None);
            } else if begin > prior.0 && begin < prior.1 {
                prior.1 = begin;
            }
            intervals.push((begin, end));
            owners.push(Some(id));
        }
        let end = last_end;
        intervals.push((end, end.saturating_add(QUARTER)));
        owners.push(None);
        rhythm::optimize(
            &mut intervals,
            10f64.powf(f64::from(simplicity / 5.0)) as f32,
        )?;
        let updates = owners
            .into_iter()
            .zip(intervals)
            .filter_map(|(id, (a, b))| id.map(|id| (id, (a - offset, b - a))))
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut changed = 0;
        self.begin("智能量化");
        if let Some(group) = self.group_mut() {
            for note in &mut group.notes {
                if let Some(&(onset, duration)) = updates.get(&note.id) {
                    if note.onset != onset || note.duration != duration {
                        changed += 1;
                    }
                    note.onset = onset;
                    note.duration = duration;
                }
            }
            group.notes.sort_by_key(|n| n.onset);
        }
        self.finish();
        Ok(changed)
    }

    /// 统计所选音符后面紧跟着多少处不超过阈值（单位：blick）的短空隙。
    pub fn count_short_silences(&self, threshold_blicks: i64) -> usize {
        self.short_silence_extensions(threshold_blicks).len()
    }

    /// 把所选音符向右延长，吃掉不超过 `threshold_blicks` 的短空隙。
    pub fn remove_short_silences(&mut self, threshold_blicks: i64) -> usize {
        let extensions = self.short_silence_extensions(threshold_blicks);
        if extensions.is_empty() {
            return 0;
        }
        self.begin("清除短静音");
        let mut changed = 0;
        if let Some(group) = self.group_mut() {
            for (idx, next_onset) in extensions {
                let note = &mut group.notes[idx];
                let new_dur = next_onset - note.onset;
                if new_dur > note.duration {
                    note.duration = new_dur;
                    changed += 1;
                }
            }
        }
        self.finish();
        changed
    }

    fn short_silence_extensions(&self, threshold_blicks: i64) -> Vec<(usize, i64)> {
        if self.selected.is_empty() || threshold_blicks <= 0 || self.is_editing() {
            return Vec::new();
        }
        let Some(reference) = self.active_ref() else {
            return Vec::new();
        };
        let Some(group) = self.group() else {
            return Vec::new();
        };
        let mut ordered: Vec<(usize, i64, i64, i32)> = group
            .notes
            .iter()
            .enumerate()
            .filter(|(_, n)| reference.note_range(n).is_some())
            .map(|(idx, n)| (idx, n.onset, n.duration, n.pitch))
            .collect();
        ordered.sort_by_key(|&(_, onset, _, pitch)| (onset, pitch));

        let mut extensions = Vec::new();
        let mut begin = 0;
        while begin < ordered.len() {
            let start = ordered[begin].1;
            let end = begin + ordered[begin..].partition_point(|n| n.1 == start);
            let Some(&(_, next_onset, _, _)) = ordered.get(end) else {
                break;
            };
            for &(idx, onset, duration, _) in &ordered[begin..end] {
                let note_id = group.notes[idx].id;
                if !self.selected.contains(&note_id) {
                    continue;
                }
                let gap = next_onset - onset.saturating_add(duration);
                if gap > 0 && gap <= threshold_blicks {
                    extensions.push((idx, next_onset));
                }
            }
            begin = end;
        }
        extensions
    }
}

pub fn grid_step_blicks(step_beats: f64) -> i64 {
    ticks(step_beats).max(1)
}

fn snap_blick(value: i64, step: i64) -> i64 {
    if step <= 1 {
        return value;
    }
    let half = step / 2;
    if value >= 0 {
        ((value + half) / step) * step
    } else {
        ((value - half + 1) / step) * step
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Note, Project};
    use std::collections::BTreeSet;

    #[test]
    fn snap_and_remove_short_silences_work_cleanly() {
        let mut project = Project::default();
        let n1 = Note::new(100, QUARTER - 12_000_000, 60);
        let n2 = Note::new(QUARTER + 50, QUARTER / 2, 62);
        let ids = BTreeSet::from([n1.id, n2.id]);
        project.tracks[0].main_group.notes = vec![n1, n2];

        let mut editor = Editor::new(project);
        editor.select_all_notes();
        editor.selected = ids;
        assert!(editor.remove_short_silences(QUARTER / 8) >= 1);
        assert_eq!(editor.notes()[0].duration, QUARTER + 50 - 100);
        assert!(editor.snap_notes_to_grid(QUARTER / 4, false) >= 1);
        assert_eq!(editor.notes()[0].onset, 0);
        assert_eq!(editor.notes()[1].onset, QUARTER);
        assert_eq!(editor.smart_quantize_selected(5.0).unwrap(), 0);
    }

    #[test]
    fn smart_quantize_snaps_off_grid_notes() {
        let mut project = Project::default();
        let n1 = Note::new(QUARTER / 2 + 12_000_000, QUARTER - 8_000_000, 60);
        let id = n1.id;
        project.tracks[0].main_group.notes = vec![n1];

        let mut editor = Editor::new(project);
        editor.select_all_notes();
        assert!(editor.smart_quantize_selected(0.0).unwrap() >= 1);
        assert_eq!(editor.notes()[0].onset, QUARTER / 2);
        assert_eq!(editor.notes()[0].duration, QUARTER);
    }
}
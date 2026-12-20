use super::ImportSummary;
use crate::{
    midi::{MidiFile, MidiNote},
    model::{Extra, Note, PitchCurve, Project, new_id},
};
use std::collections::BTreeSet;

const MAX_TOTAL_TRACKS: usize = 1024;
const TRACK_LIMIT_ERROR: &str =
    "导入后最多支持 1024 条音轨（含重叠音符拆分的声部），请减少所选音轨或拆分 MIDI 文件";

pub(super) struct ImportPlan {
    pub lanes: Vec<Lane>,
    pub summary: ImportSummary,
}

pub(super) struct Lane {
    pub name: String,
    pub start: i64,
    pub end: i64,
    pub notes: Vec<Note>,
    /// 从外部格式带进来的音高手绘线（组内坐标）。
    pub curves: Vec<PitchCurve>,
}

struct PlannedLane<'a> {
    name: String,
    start: i64,
    end: i64,
    notes: Vec<&'a MidiNote>,
}

impl ImportPlan {
    pub fn prepare(midi: &MidiFile, selected: &[usize], project: &Project) -> Result<Self, String> {
        if selected.is_empty() {
            return Err("请选择至少一条包含音符的 MIDI 音轨".into());
        }
        let budget = MAX_TOTAL_TRACKS
            .checked_sub(project.tracks.len())
            .ok_or(TRACK_LIMIT_ERROR)?;
        let mut names: BTreeSet<_> = project.tracks.iter().map(|t| t.name.clone()).collect();
        let mut planned = Vec::new();
        let mut summary = ImportSummary {
            tracks: 0,
            notes: 0,
            split_tracks: 0,
        };
        for index in selected.iter().copied().collect::<BTreeSet<_>>() {
            let track = midi
                .tracks
                .get(index)
                .ok_or("所选 MIDI 音轨不存在，请重新打开导入窗口")?;
            if track.notes.is_empty() {
                continue;
            }
            let lanes = partition(&track.notes, budget - planned.len())?;
            summary.notes += track.notes.len();
            summary.split_tracks += lanes.len() - 1;
            let polyphonic = lanes.len() > 1;
            let name = if track.name.trim().is_empty() {
                format!("MIDI 音轨 {}", track.source_index + 1)
            } else {
                track.name.trim().to_owned()
            };
            for (index, mut lane) in lanes.into_iter().enumerate() {
                let name = if polyphonic {
                    format!("{name} · 声部 {}", index + 1)
                } else {
                    name.clone()
                };
                lane.name = unique_name(name, &mut names);
                planned.push(lane);
            }
        }
        if planned.is_empty() {
            return Err("所选 MIDI 音轨没有可导入的音符".into());
        }
        summary.tracks = planned.len();
        // All tracks and overlaps must fit before allocating editor notes and
        // their parameter maps. A rejected import never mutates the project.
        Ok(Self {
            lanes: planned.into_iter().map(PlannedLane::materialize).collect(),
            summary,
        })
    }
}

/// Greedy interval partitioning yields the minimum number of monophonic
/// lanes. Equal-time notes and lane reuse have a deterministic ordering.
fn partition(notes: &[MidiNote], budget: usize) -> Result<Vec<PlannedLane<'_>>, String> {
    if budget == 0 {
        return Err(TRACK_LIMIT_ERROR.into());
    }
    let mut ordered: Vec<_> = notes.iter().collect();
    ordered.sort_by_key(|note| (note.onset, note.pitch, note.duration));
    let mut active = BTreeSet::<(i64, usize)>::new();
    let mut available = BTreeSet::new();
    let mut lanes = Vec::<PlannedLane<'_>>::new();
    for note in ordered {
        let end = note
            .onset
            .checked_add(note.duration)
            .filter(|_| note.onset >= 0 && note.duration > 0 && (0..=127).contains(&note.pitch))
            .ok_or("MIDI 音符的时间或音高超出支持范围")?;
        while active.first().is_some_and(|(end, _)| *end <= note.onset) {
            let (_, index) = active.pop_first().unwrap();
            available.insert(index);
        }
        let index = if let Some(index) = available.pop_first() {
            index
        } else {
            if lanes.len() >= budget {
                return Err(TRACK_LIMIT_ERROR.into());
            }
            lanes.push(PlannedLane {
                name: String::new(),
                start: note.onset,
                end,
                notes: Vec::new(),
            });
            lanes.len() - 1
        };
        let lane = &mut lanes[index];
        lane.notes.push(note);
        lane.end = end;
        active.insert((end, index));
    }
    Ok(lanes)
}

impl PlannedLane<'_> {
    fn materialize(self) -> Lane {
        let mut curves = Vec::new();
        let notes = self
            .notes
            .into_iter()
            .map(|note| {
                let onset = note.onset - self.start;
                if let Some(points) = &note.pitch_curve
                    && let Some(curve) = pitch_curve_of(points, onset, note.duration)
                {
                    curves.push(curve);
                }
                let mut imported = Note::new(onset, note.duration, note.pitch);
                if let Some(lyrics) = &note.lyrics
                    && !lyrics.trim().is_empty()
                {
                    imported.lyrics = lyrics.trim().to_owned();
                }
                imported
            })
            .collect();
        Lane {
            name: self.name,
            start: self.start,
            end: self.end,
            notes,
            curves,
        }
    }
}

/// 把一条外部音高线裁到音符范围内，改成组内相对的曲线。
/// `points` 是 (相对音符起点的 blick, 绝对音高)，`onset` 是组内起点。
fn pitch_curve_of(points: &[(i64, f64)], onset: i64, duration: i64) -> Option<PitchCurve> {
    let mut kept: Vec<(i64, f64)> = points
        .iter()
        .copied()
        .filter(|(offset, pitch)| {
            *offset >= 0 && *offset <= duration && pitch.is_finite()
        })
        .map(|(offset, pitch)| (onset.saturating_add(offset), pitch))
        .collect();
    kept.sort_by_key(|(time, _)| *time);
    kept.dedup_by_key(|(time, _)| *time);
    let [(pos, base), ..] = kept.as_slice() else {
        return None;
    };
    if kept.len() < 2 {
        return None;
    }
    let (pos, base) = (*pos, *base);
    let relative = kept
        .iter()
        .map(|(time, pitch)| (time - pos, pitch - base))
        .collect();
    Some(PitchCurve {
        pos,
        pitch: base,
        id: new_id().to_string(),
        points: relative,
        extra: Extra::new(),
    })
}

fn unique_name(base: String, names: &mut BTreeSet<String>) -> String {
    if names.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2;
    loop {
        let candidate = format!("{base} ({suffix})");
        if names.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

use super::Editor;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct OrnamentOptions {
    pub model: Option<PathBuf>,
    pub attack_tendency: f32,
    pub release_tendency: f32,
}

impl Default for OrnamentOptions {
    fn default() -> Self {
        Self {
            model: None,
            attack_tendency: 80.0,
            release_tendency: 80.0,
        }
    }
}
/// 在常见目录里找 `ornamentation.dnni`（原版 Synthesizer V Studio 的装饰模型）。
pub fn locate_ornamentation_dnni() -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(dir) = crate::platform::config_directory() {
        dirs.push(dir.join("models"));
        dirs.push(dir);
    }
    dirs.push(PathBuf::from("/sdcard/Download"));
    dirs.push(PathBuf::from("/sdcard/Documents"));
    dirs.push(PathBuf::from("/sdcard/MySinger"));
    dirs.push(PathBuf::from("/storage/emulated/0/Download"));
    dirs.push(PathBuf::from("/storage/emulated/0/Documents"));
    for dir in dirs {
        let path = dir.join("ornamentation.dnni");
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

use crate::{
    model::{EntityId, Note},
    synthesis::ornament::{Input, Prediction},
};

impl Editor {
    pub fn ornament_selected_notes(&mut self, options: OrnamentOptions) -> Result<usize, String> {
        let inputs = self.ornament_inputs()?;
        if inputs.is_empty() {
            return Ok(0);
        }
        let model = options
            .model
            .or_else(locate_ornamentation_dnni)
            .ok_or("未找到 ornamentation.dnni 模型文件，请先在对话框中选择模型路径")?;
        let predictions = crate::synthesis::ornament::predict(
            &model,
            &inputs.iter().map(|(_, input)| *input).collect::<Vec<_>>(),
            f64::from(options.attack_tendency) / 100.0,
            f64::from(options.release_tendency) / 100.0,
        )
        .map_err(|error| error.to_string())?;
        let count = predictions
            .iter()
            .map(|prediction| {
                usize::from(prediction.front_pitch != 0) + usize::from(prediction.back_pitch != 0)
            })
            .sum();
        self.apply_ornaments(
            &inputs
                .iter()
                .zip(predictions)
                .map(|((id, _), prediction)| (*id, prediction))
                .collect::<Vec<_>>(),
        )?;
        Ok(count)
    }

    pub fn ornament_inputs(&self) -> Result<Vec<(EntityId, Input)>, String> {
        let offset = self
            .active_ref()
            .ok_or("No active note group")?
            .blick_offset;
        let mut notes = self
            .notes()
            .iter()
            .filter(|n| self.selected.contains(&n.id) && !n.muted())
            .collect::<Vec<_>>();
        notes.sort_by_key(|n| n.onset);
        notes
            .into_iter()
            .map(|n| {
                let begin = n
                    .onset
                    .checked_add(offset)
                    .ok_or("Ornamentation time overflow")?;
                let end = begin
                    .checked_add(n.duration)
                    .ok_or("Ornamentation time overflow")?;
                Ok((
                    n.id,
                    Input {
                        duration: (self.project.time.seconds_at(end)
                            - self.project.time.seconds_at(begin))
                            as f32,
                        pitch: n.pitch,
                        kind: match n.lyrics.as_str() {
                            "-" | "ー" => 1,
                            "br" => 0,
                            _ => 2,
                        },
                    },
                ))
            })
            .collect()
    }
    pub fn apply_ornaments(&mut self, values: &[(EntityId, Prediction)]) -> Result<(), String> {
        if self.is_editing() {
            return Err("Cannot ornament notes during an edit".into());
        }
        let mut replacements = std::collections::BTreeMap::new();
        for &(id, p) in values {
            if !(-12..=12).contains(&p.front_pitch)
                || !(-12..=12).contains(&p.back_pitch)
                || p.front_pitch != 0
                    && (!p.front_time.is_finite() || !(0.0..=1.0).contains(&p.front_time))
                || p.back_pitch != 0
                    && (!p.back_time.is_finite() || !(0.0..=1.0).contains(&p.back_time))
            {
                return Err("装饰模型给出的音高或时值无效".into());
            }
            let original = self
                .notes()
                .iter()
                .find(|n| n.id == id)
                .ok_or("Ornamentation note no longer exists")?;
            let mut center = original.clone();
            let mut notes = Vec::new();
            let mut remaining = original.duration;
            let duration = original.duration as f32;
            if p.front_pitch != 0 {
                let length = (duration * p.front_time) as i64;
                center.duration = length;
                center.pitch += p.front_pitch;
                let mut next = continuation(
                    original,
                    original
                        .onset
                        .checked_add(length)
                        .ok_or("Ornamentation time overflow")?,
                    remaining - length,
                    original.pitch,
                );
                notes.push(center);
                remaining -= length;
                next.duration = remaining;
                center = next;
            }
            if p.back_pitch != 0 {
                let length = (center.duration as f32 - duration * p.back_time) as i64;
                center.duration = length;
                let tail = continuation(
                    original,
                    center
                        .onset
                        .checked_add(length)
                        .ok_or("Ornamentation time overflow")?,
                    remaining - length,
                    original.pitch + p.back_pitch,
                );
                notes.push(center);
                notes.push(tail);
            } else {
                notes.push(center);
            }
            if notes
                .iter()
                .any(|n| n.duration <= 0 || !(0..=127).contains(&n.pitch))
            {
                return Err("Ornamentation produced an invalid note interval or pitch".into());
            }
            replacements.insert(id, notes);
        }
        if replacements.is_empty() {
            return Ok(());
        }
        self.begin("装饰所选音符");
        let mut selected = self.selected.clone();
        if let Some(group) = self.group_mut() {
            let mut notes = Vec::new();
            for note in std::mem::take(&mut group.notes) {
                if let Some(parts) = replacements.remove(&note.id) {
                    selected.extend(parts.iter().map(|n| n.id));
                    notes.extend(parts);
                } else {
                    notes.push(note);
                }
            }
            notes.sort_by_key(|n| n.onset);
            group.notes = notes;
        }
        self.selected = selected;
        self.finish();
        Ok(())
    }
}
fn continuation(source: &Note, onset: i64, duration: i64, pitch: i32) -> Note {
    let mut note = source.clone();
    note.renew_identity();
    note.onset = onset;
    note.duration = duration;
    note.pitch = pitch;
    note.lyrics = "-".into();
    note.phonemes.clear();
    note.attributes.remove("phonemes");
    note.extra.remove("rynthvLegacyPhonemes");
    note
}

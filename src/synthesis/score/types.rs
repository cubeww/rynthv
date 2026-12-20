use crate::model::{NoteMode, NotePerformance, RetakeSeeds};
use serde::{Deserialize, Serialize};

use super::{FRAME_SECONDS, HOP_SAMPLES, SAMPLE_RATE};
use crate::synthesis::{
    stages::{
        duration::{DurationNote, DurationRecord, ExplicitPhone},
        f0::frontend::{FrontendNote, frame_count},
    },
    voice::{PreparedTree, Result, VoiceError, VoiceFamily},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScorePhone {
    pub language: String,
    pub token: String,
    #[serde(default)]
    pub source: Option<crate::model::SourcePhone>,
    #[serde(default)]
    pub attributes: crate::model::PhonemeAttributes,
    /// Global seconds of the original note onset, shared by all its syllables.
    #[serde(default)]
    pub source_note_onset_seconds: Option<f64>,
}

/// One syllable/record. For a split note, duration_seconds remains the whole
/// source-note duration and parts/part_index select its temporal partition.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScoreNote {
    #[serde(default)]
    pub source_note_id: Option<u64>,
    #[serde(default)]
    pub retake_seeds: Option<RetakeSeeds>,
    #[serde(default)]
    pub performance: NotePerformance,
    pub duration_seconds: f64,
    pub pitch: f32,
    pub phones: Vec<ScorePhone>,
    #[serde(default)]
    pub kind: u32,
    #[serde(default)]
    pub flag: bool,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default = "one")]
    pub parts: u32,
    #[serde(default)]
    pub part_index: u32,
}

fn one() -> u32 {
    1
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExplicitScore {
    /// Global seconds of the first record, before output cropping.
    pub start_seconds: f64,
    pub visible_begin_seconds: f64,
    #[serde(default)]
    pub visible_end_seconds: Option<f64>,
    /// Chronological source records, including explicit sil between notes.
    /// prepare adds boundary context and redistributes consonant onsets.
    pub notes: Vec<ScoreNote>,
}

#[derive(Clone, Debug)]
pub struct PreparedPhrase {
    /// Parameter curves on the owner's tempo-aware musical timeline.
    pub automations: Option<std::sync::Arc<super::PreparedAutomations>>,
    /// Native curve/point conditioning, sampled after the model clock is known.
    pub pitch_controls: Option<super::PreparedPitchControls>,
    /// Note modulation sampled on the editor's tempo-aware parameter grid.
    pub performance_controls: Option<super::PreparedPerformanceControls>,
    /// Resolved instance settings for each model stage.
    pub voice_controls: Option<super::PreparedVoiceControls>,
    /// These two arrays have identical indexing, including silence records.
    pub records: Vec<DurationRecord>,
    pub notes: Vec<FrontendNote>,
    /// Stable score identity across phoneme redistribution and syllable splits.
    /// Synthetic context and explicit rests have no source note.
    pub source_note_ids: Vec<Option<u64>>,
    /// Reproducible sampling conditions on the complete record timeline.
    pub retake_seeds: Vec<Option<RetakeSeeds>>,
    pub start_seconds: f64,
    pub visible_begin_seconds: f64,
    pub visible_end_seconds: Option<f64>,
}

impl PreparedPhrase {
    /// 真正有音符的时间区间（秒），按起点排序并合并重叠。
    ///
    /// 开唱前那段空档、两段分开的音符中间的空档都不在里面：模型会照着自己的
    /// 习惯在这些地方预测出一段有声波形（尤其是音高线画过去的时候），听感就是
    /// 音符「提前发声」。发布音频时用这些区间把门，空档一律压成静音。
    pub fn voiced_spans(&self) -> Vec<(f64, f64)> {
        let mut spans: Vec<(f64, f64)> = self
            .records
            .iter()
            .zip(&self.notes)
            .filter_map(|(record, note)| {
                let onset = record
                    .phones
                    .iter()
                    .find_map(|phone| phone.source_note_onset_seconds)?;
                let total = note.duration_seconds;
                if !(total > 0.0) || !onset.is_finite() {
                    return None;
                }
                // 一个音符可能被拆成若干 part，按 part 取自己那一截。
                let parts = record.parts.max(1) as f64;
                let index = (record.part_index as f64).min(parts - 1.0);
                let begin = onset + total * index / parts;
                let end = onset + total * (index + 1.0) / parts;
                (end > begin).then_some((begin, end))
            })
            .collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        // 相距 40 ms 以内的两段视为连着唱，不当作空档。
        let mut merged: Vec<(f64, f64)> = Vec::with_capacity(spans.len());
        for (start, end) in spans {
            match merged.last_mut() {
                Some(last) if start <= last.1 + 0.040 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        merged
    }
}

impl ExplicitScore {
    pub fn prepare(
        &self,
        duration_tree: &PreparedTree,
        family: VoiceFamily,
    ) -> Result<PreparedPhrase> {
        if !self.start_seconds.is_finite()
            || !self.visible_begin_seconds.is_finite()
            || self
                .visible_end_seconds
                .is_some_and(|end| !end.is_finite() || end <= self.visible_begin_seconds)
        {
            return Err(VoiceError::new("Invalid score placement or visible bounds"));
        }
        let super::context::ContextNotes {
            start_seconds,
            notes: source,
            has_alignment_prefix,
        } = super::context::padded(self, family);
        let mut records = Vec::with_capacity(source.len());
        let mut notes = Vec::with_capacity(source.len());
        for (index, note) in source.iter().enumerate() {
            super::retakes::validate_seeds(note.retake_seeds.unwrap_or_default(), family)?;
            super::options::validate_performance(note.performance, family)?;
            if !note.duration_seconds.is_finite()
                || note.duration_seconds <= 0.0
                || !note.pitch.is_finite()
                || !(0.0..=127.0).contains(&note.pitch)
                || note.phones.is_empty()
                || note.parts == 0
                || note.part_index >= note.parts
            {
                return Err(VoiceError::new(format!(
                    "Score record {index} has invalid duration, pitch, syllable partition or empty phones"
                )));
            }
            // 声库音素表里查不到的音素不再让整条音轨合成失败：换成 sil 继续发声，
            // 并在日志里说明是哪个音符的哪个音素被吞掉，方便回头改词典。
            let mut tokens = Vec::with_capacity(note.phones.len());
            for phone in &note.phones {
                phone.attributes.validate().map_err(VoiceError::new)?;
                if phone.token.is_empty()
                    || phone.token.chars().any(char::is_whitespace)
                    || phone
                        .source_note_onset_seconds
                        .is_some_and(|value| !value.is_finite())
                {
                    return Err(VoiceError::new(format!(
                        "Score record {index} contains an invalid explicit phone"
                    )));
                }
                let resolved = duration_tree.resolve_phone(&phone.language, &phone.token)?;
                if resolved.used_silence_fallback
                    || (!phone.language.is_empty()
                        && !resolved.selected_phone_set.contains(&phone.language))
                {
                    // 词典的字母表（系统音素或 XSAMPA）与声库音素表不一定完全
                    // 一致：普通话 ng 写作 `:N`/`N`、韩语 a 写作 `6_o`/`a`。
                    // 先按别名表找一次能用的写法，找不到才降级成静音。
                    if let Some(repaired) = repair_phone(duration_tree, &phone.language, &phone.token)
                    {
                        crate::diagnostics::note(&format!(
                            "音素：第 {index} 条记录的「{}」按声库表改写为「{repaired}」",
                            phone.token
                        ));
                        tokens.push(repaired);
                        continue;
                    }
                    crate::diagnostics::note(&format!(
                        "音素：第 {index} 条记录的音素「{}」（语言 {}）不在声库表里，改用 sil 继续合成",
                        phone.token, phone.language
                    ));
                    tokens.push("sil".to_owned());
                } else {
                    tokens.push(phone.token.clone());
                }
            }
            let frontend = FrontendNote {
                phones: tokens.clone(),
                pitch: note.pitch,
                pitch_offset: 0.0,
                duration_seconds: note.duration_seconds,
                frame_seconds: FRAME_SECONDS,
                kind: note.kind,
                flag: note.flag
                    || (family != VoiceFamily::Sv1 && note.performance.mode == NoteMode::Rap),
                tag: note.tag.clone(),
                parts: note.parts,
                part_index: note.part_index,
                appended_durations: Vec::new(),
                performance: note.performance,
            };
            // The internal alignment remainder may round to zero frames. Its
            // time still participates in phrase placement; source notes must
            // always span at least one model frame.
            if family != VoiceFamily::Sv1
                && frame_count(&frontend)? == 0
                && !(has_alignment_prefix && index == 0)
            {
                return Err(VoiceError::new(format!(
                    "Score record {index} is shorter than one model frame"
                )));
            }
            records.push(DurationRecord {
                phones: note
                    .phones
                    .iter()
                    .zip(tokens.iter())
                    .map(|(phone, token)| ExplicitPhone {
                        language: phone.language.clone(),
                        token: token.clone(),
                        source: phone.source,
                        attributes: phone.attributes,
                        source_note_onset_seconds: phone.source_note_onset_seconds,
                    })
                    .collect(),
                note: DurationNote {
                    sample_rate: SAMPLE_RATE,
                    hop_samples: HOP_SAMPLES as f64,
                    duration_seconds: note.duration_seconds,
                    pitch: note.pitch,
                },
                linked_durations_seconds: Vec::new(),
                parts: note.parts,
                part_index: note.part_index,
                pitch_offset: 0.0,
            });
            notes.push(frontend);
        }
        super::records::redistribute_onsets(duration_tree, &mut records, &mut notes, family)?;
        Ok(PreparedPhrase {
            automations: None,
            pitch_controls: None,
            performance_controls: None,
            voice_controls: None,
            records,
            notes,
            source_note_ids: source.iter().map(|note| note.source_note_id).collect(),
            retake_seeds: source.iter().map(|note| note.retake_seeds).collect(),
            start_seconds,
            visible_begin_seconds: self.visible_begin_seconds,
            visible_end_seconds: self.visible_end_seconds,
        })
    }
}


/// 声库表里查不到 `token` 时，按 `phoneme-table.tsv` 的另一种写法、冒号前缀
/// 以及 `6_o` / `p_t` 这类组合写法逐个试，返回第一个能被声库接受的写法。
fn repair_phone(tree: &crate::synthesis::voice::PreparedTree, language: &str, token: &str) -> Option<String> {
    let resolves = |candidate: &str| {
        tree.resolve_phone(language, candidate)
            .map(|resolved| !resolved.used_silence_fallback)
            .unwrap_or(false)
    };
    let mut candidates: Vec<String> = Vec::new();
    match token.strip_prefix(':') {
        Some(rest) if !rest.is_empty() => candidates.push(rest.to_owned()),
        Some(_) => {}
        None => candidates.push(format!(":{token}")),
    }
    if let Some(table) = super::lyrics::resources::PhonemeTable::shared()
        && let Some(alternate) = table.alternate(language, token)
    {
        if let Some(rest) = alternate.strip_prefix(':') {
            candidates.push(rest.to_owned());
        } else {
            candidates.push(format!(":{alternate}"));
        }
        candidates.push(alternate);
    }
    if let Some((_, suffix)) = token.rsplit_once('_') {
        candidates.push(suffix.to_owned());
    }
    if let Some((prefix, _)) = token.split_once('_') {
        candidates.push(prefix.to_owned());
    }
    candidates
        .into_iter()
        .find(|candidate| !candidate.is_empty() && resolves(candidate))
}

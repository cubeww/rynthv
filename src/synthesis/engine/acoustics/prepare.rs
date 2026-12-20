use super::{PreparedRenderAcoustics, StageTimings};
use crate::synthesis::{
    engine::{PreparedAcoustics, PreparedModelFeatures, RenderStage, models},
    score::PreparedPhrase,
    stages::{
        compatible_duration::CompatibleDurationStage,
        duration::DurationStage,
        f0::{F0Stage, PitchInputControls, TimedPhone},
        sv1_duration::Sv1DurationStage,
        timbre::TimbreNetwork,
    },
    voice::{PreparedVoice, Result, VoiceError, VoiceFamily},
};
use std::time::Instant;

/// 单个音高推理窗的目标帧数（5 ms 一帧，约 8 秒），超过就按音符边界切段。
const PITCH_WINDOW_FRAMES: usize = 1_600;

/// 以音符边界为切点，把整句帧序列切成不超过 `window` 帧的连续区间。
fn pitch_windows(note_frames: &[usize], window: usize) -> Vec<std::ops::Range<usize>> {
    let total: usize = note_frames.iter().sum();
    if total == 0 {
        return Vec::new();
    }
    let mut bounds = Vec::with_capacity(note_frames.len() + 1);
    let mut cursor = 0usize;
    bounds.push(0);
    for frames in note_frames {
        cursor += frames;
        bounds.push(cursor);
    }
    let mut windows = Vec::new();
    let mut start = 0usize;
    for &bound in bounds.iter().skip(1) {
        if bound > start && bound - start >= window && bound < total {
            windows.push(start..bound);
            start = bound;
        }
    }
    if start < total {
        windows.push(start..total);
    }
    windows
}

/// Prepare whole-phrase contextual features once, independently of the order in
/// which the caller will request acoustic frames.
pub fn prepare_acoustics(
    voice: &PreparedVoice,
    duration_identity: Option<u64>,
    phrase: &PreparedPhrase,
    mut checkpoint: impl FnMut(RenderStage) -> Result<()>,
) -> Result<PreparedRenderAcoustics> {
    if phrase.records.is_empty()
        || phrase.records.len() != phrase.notes.len()
        || phrase.retake_seeds.len() != phrase.notes.len()
    {
        return Err(VoiceError::new(
            "Synthesis requires matching nonempty note records",
        ));
    }
    let mut prepared_phrase = phrase.clone();
    let duration_seeds: Vec<_> = phrase
        .retake_seeds
        .iter()
        .map(|seeds| seeds.unwrap_or_default().duration)
        .collect();
    let pitch_seeds: Vec<_> = phrase
        .retake_seeds
        .iter()
        .map(|seeds| seeds.map(|seeds| seeds.pitch))
        .collect();
    let dds_pitch_seeds: Vec<_> = pitch_seeds.iter().map(|seed| seed.unwrap_or(0)).collect();
    checkpoint(RenderStage::Duration)?;
    let started = Instant::now();
    #[cfg(feature = "synth-profile")]
    let profile = crate::synthesis::profiling::span("stage.duration");
    let duration = match voice.family {
        VoiceFamily::R1Std | VoiceFamily::R2Std => {
            return Err(VoiceError::new(
                "标准版(STD)声库使用单元合成引擎，本机未包含该引擎",
            ));
        }
        VoiceFamily::Sv1 => {
            if duration_identity.is_some() {
                return Err(VoiceError::new(
                    "SV1 duration does not accept an identity condition",
                ));
            }
            let native = Sv1DurationStage::prepare(voice.model("duration")?)?
                .predict_explicit(&phrase.records)?;
            if native.record_seconds.len() != prepared_phrase.notes.len() {
                return Err(VoiceError::new(
                    "SV1 derived note durations differ from the phrase",
                ));
            }
            // DDS receives the derived clock after stop/semivowel borrowing.
            // Each record has already been split into its effective duration.
            for (note, seconds) in prepared_phrase.notes.iter_mut().zip(native.record_seconds) {
                note.duration_seconds = seconds;
                note.parts = 1;
                note.part_index = 0;
                note.appended_durations.clear();
            }
            native.result
        }
        VoiceFamily::Sv2Compatible => CompatibleDurationStage::prepare(
            voice.model("duration")?,
            models::required_identity(duration_identity)?,
        )?
        .predict_explicit(&phrase.records, phrase.start_seconds)?,
        VoiceFamily::Sv2 => DurationStage::prepare(
            voice.model("duration")?,
            models::required_identity(duration_identity)?,
        )?
        .predict_explicit_seeded(
            &phrase.records,
            &duration_seeds,
            phrase.start_seconds,
        )?,
    };
    if duration
        .prediction
        .phones
        .iter()
        .any(|phone| phone.used_silence_fallback)
    {
        return Err(VoiceError::new(
            "A requested phoneme is absent from the duration model",
        ));
    }
    let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    crate::diagnostics::note_memory("时长模型推理完成");
    #[cfg(feature = "synth-profile")]
    drop(profile);
    let phones: Vec<_> = duration
        .durations
        .iter()
        .map(|phone| {
            let record = &phrase.records[phone.record_index];
            let source = &record.phones[phone.phone_index];
            TimedPhone {
                note_index: phone.record_index,
                language: source.language.clone(),
                token: source.token.clone(),
                frames: phone.frames,
            }
        })
        .collect();
    let mut note_frames = vec![0_usize; phrase.notes.len()];
    for phone in &phones {
        note_frames[phone.note_index] = note_frames[phone.note_index]
            .checked_add(phone.frames)
            .ok_or_else(|| VoiceError::new("Synthesis frame count overflow"))?;
    }
    if note_frames.iter().sum::<usize>() < 4 {
        return Err(VoiceError::new(
            "A synthesis phrase must contain at least four 5 ms frames",
        ));
    }
    checkpoint(RenderStage::Pitch)?;
    let started = Instant::now();
    #[cfg(feature = "synth-profile")]
    let profile = crate::synthesis::profiling::span("stage.pitch");
    let (mut pitch, pitch_features) = match voice.family {
        VoiceFamily::R1Std | VoiceFamily::R2Std => {
            return Err(VoiceError::new(
                "标准版(STD)声库使用单元合成引擎，本机未包含该引擎",
            ));
        }
        VoiceFamily::Sv1 => {
            let seconds = duration
                .durations
                .iter()
                .map(|phone| phone.duration_seconds)
                .collect::<Vec<_>>();
            let stage = models::dds_pitch(voice)?;
            let expressiveness = crate::synthesis::engine::pitch::expressiveness(
                &prepared_phrase,
                stage.frame_seconds(),
                stage.note_frames(&prepared_phrase.notes)?.iter().sum(),
            )?;
            (
                stage.predict_native(
                    &prepared_phrase.notes,
                    &phones,
                    &seconds,
                    &dds_pitch_seeds,
                    expressiveness.as_deref(),
                )?,
                None,
            )
        }
        VoiceFamily::Sv2Compatible => {
            let stage = models::dds_pitch(voice)?;
            let expressiveness = crate::synthesis::engine::pitch::expressiveness(
                phrase,
                stage.frame_seconds(),
                stage.note_frames(&phrase.notes)?.iter().sum(),
            )?;
            (
                stage.predict_singing(
                    &phrase.notes,
                    &phones,
                    &dds_pitch_seeds,
                    expressiveness.as_deref(),
                )?,
                None,
            )
        }
        VoiceFamily::Sv2 => {
            let stage = F0Stage::prepare(voice.model("f0")?)?;
            let features = stage.prepare_features(&phrase.notes, &phones)?;
            crate::diagnostics::note_memory("音高特征准备完成");
            let controls = crate::synthesis::engine::pitch::sv2_controls(phrase)?;
            let total: usize = note_frames.iter().sum();
            let expressiveness = crate::synthesis::engine::pitch::expressiveness(
                phrase,
                crate::synthesis::score::FRAME_SECONDS,
                total,
            )?;
            let styles = crate::synthesis::engine::voice_controls::sample_styles(
                phrase,
                stage.style_names(),
                crate::model::VocalModeComponent::Pitch,
                crate::synthesis::score::FRAME_SECONDS,
                total,
            )?;
            // 采样器的显存/内存随帧数线性增长，整句 4 万帧在真机上会直接吃掉
            // 上 GB 内存被系统杀掉。按音符边界切窗，逐窗推理后拼接。
            // 切窗边界必须落在 F0 自己编码出的音符记录边界上。时长阶段给出的
            // 逐音符帧数（按音素分配累加）与 F0 前端的取整结果可能差一两帧，
            // 拿前者切窗会把某条音符记录从中间截断，推理直接拒绝整个乐句。
            let pitch_note_frames = phrase
                .notes
                .iter()
                .map(crate::synthesis::stages::f0::frontend::frame_count)
                .collect::<Result<Vec<_>>>()?;
            let windows = pitch_windows(&pitch_note_frames, PITCH_WINDOW_FRAMES);
            let inputs = || PitchInputControls {
                pitch_seeds: Some(&pitch_seeds),
                absolute_pitch: controls.as_deref(),
                expressiveness: expressiveness.as_deref(),
                style_weights: styles.as_ref(),
            };
            if windows.len() <= 1 {
                let pitch =
                    stage.predict_singing_prepared(&phrase.notes, &phones, &features, inputs(), None)?;
                crate::diagnostics::note_memory("音高推理完成");
                (pitch, Some(features))
            } else {
                crate::diagnostics::note(&format!(
                    "音高分窗：共 {total} 帧，切成 {} 段",
                    windows.len()
                ));
                let mut merged: Option<crate::synthesis::stages::f0::PitchResult> = None;
                let mut values = Vec::with_capacity(total);
                for range in windows {
                    let part = stage.predict_singing_prepared(
                        &phrase.notes,
                        &phones,
                        &features,
                        inputs(),
                        Some(range),
                    )?;
                    values.extend_from_slice(&part.pitch);
                    if merged.is_none() {
                        merged = Some(part);
                    }
                }
                let mut pitch = merged.ok_or_else(|| VoiceError::new("音高分窗为空"))?;
                pitch.pitch = values;
                crate::diagnostics::note_memory("音高推理完成");
                (pitch, Some(features))
            }
        }
    };
    if voice.family != VoiceFamily::Sv2 {
        crate::synthesis::engine::pitch::apply_dds_curves(&prepared_phrase, &mut pitch)?;
    }
    crate::synthesis::engine::pitch::apply_pitch_delta(&prepared_phrase, &mut pitch, 0)?;
    let pitch_ms = started.elapsed().as_secs_f64() * 1000.0;
    crate::diagnostics::note_memory("音高阶段收尾");
    #[cfg(feature = "synth-profile")]
    drop(profile);

    checkpoint(RenderStage::Timbre)?;
    let started = Instant::now();
    #[cfg(feature = "synth-profile")]
    let _profile = crate::synthesis::profiling::span("stage.timbre");
    let features = match pitch_features {
        Some(pitch) => PreparedModelFeatures::Sv2 {
            pitch,
            timbre: TimbreNetwork::prepare(voice.model("timbre")?)?
                .prepare_features(&phrase.notes, &phones)?,
        },
        None => PreparedModelFeatures::Sv1Local,
    };
    crate::diagnostics::note_memory("音色特征准备完成");
    Ok(PreparedRenderAcoustics {
        duration,
        pitch,
        timings: StageTimings {
            duration_ms,
            pitch_ms,
            timbre_ms: started.elapsed().as_secs_f64() * 1000.0,
            ..StageTimings::default()
        },
        prepared: PreparedAcoustics {
            phrase: prepared_phrase,
            phones,
            features,
        },
    })
}

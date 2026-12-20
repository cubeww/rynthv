use super::{
    OwnerSynthesis, PcmComponents, RenderStage, StageTimings, models, synthesize_acoustics,
};
use crate::synthesis::{
    audio::RenderedAudio,
    rendered::{RenderVisuals, RenderedPhonemeTrack, Waveform},
    score::PreparedPhrase,
    stages::vocoder::VocoderStage,
    voice::{PreparedVoice, Result, VoiceFamily},
};
use std::sync::Arc;
use std::time::Instant;

pub struct RenderResult {
    pub audio: RenderedAudio,
    pub visuals: RenderVisuals,
    pub timings: StageTimings,
    /// 标准版整句合成没有神经阶段上下文，故为 `None`。
    pub state: Option<OwnerSynthesis>,
}

/// Render a complete owner context, then restrict publication to its visible
/// interval. Hidden notes remain available to all neural stages.
pub fn synthesize(
    voice: &PreparedVoice,
    duration_identity: Option<u64>,
    phrase: &PreparedPhrase,
    mut checkpoint: impl FnMut(RenderStage) -> Result<()>,
) -> Result<RenderResult> {
    let acoustic = synthesize_acoustics(voice, duration_identity, phrase, &mut checkpoint)?;
    checkpoint(RenderStage::Vocoder)?;
    let started = Instant::now();
    #[cfg(feature = "synth-profile")]
    let profile = crate::synthesis::profiling::span("stage.vocoder");
    let mut vocoder = VocoderStage::prepare(voice.model("vocoder")?)?;
    if voice.family == VoiceFamily::Sv2 {
        // AI 2 的声码器要按原版程序跑：谐波幅度封顶 0 dB，噪声逐帧换种子。
        // 缺这两样时声音会明显发劈、发毛。
        let seeds = crate::synthesis::stages::vocoder::noise_seeds::for_phrase(
            &acoustic.prepared.phrase,
            0,
            acoustic.timbre.acoustics.frames,
        );
        // 后置滤波有内部延迟，多给几十个种子兜住尾帧。
        let mut seeds = seeds;
        let mut tail = seeds.last().copied().unwrap_or(1);
        for _ in 0..64 {
            tail = tail.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x8765_4321);
            seeds.push(tail);
        }
        vocoder.set_sv2_program(seeds.into());
    }
    let voice_controls = phrase
        .voice_controls
        .as_ref()
        .map(|controls| {
            controls.sample_vocoder_controls(
                phrase.start_seconds
                    + acoustic.timbre.first_frame as f64 * crate::synthesis::score::FRAME_SECONDS,
                crate::synthesis::score::FRAME_SECONDS,
                acoustic.timbre.acoustics.frames,
            )
        })
        .transpose()?
        .flatten();
    let output = vocoder.render_components(
        &acoustic.timbre.acoustics,
        acoustic.timbre.controls.as_ref(),
        voice_controls.as_deref(),
    )?;
    let mut timings = acoustic.timings;
    timings.vocoder_ms = started.elapsed().as_secs_f64() * 1000.0;
    #[cfg(feature = "synth-profile")]
    drop(profile);
    #[cfg(feature = "synth-profile")]
    let profile = crate::synthesis::profiling::span("stage.pcm_publication");
    let origin = phrase.start_seconds
        + acoustic.timbre.first_frame as f64 * crate::synthesis::score::FRAME_SECONDS;
    let components =
        PcmComponents::with_gates(origin, output, Arc::from(phrase.voiced_spans()))?;
    let audio = components.publish(phrase.visible_begin_seconds, phrase.visible_end_seconds)?;
    #[cfg(feature = "synth-profile")]
    drop(profile);
    let started = Instant::now();
    #[cfg(feature = "synth-profile")]
    let _profile = crate::synthesis::profiling::span("stage.visuals");
    let pitch = models::pitch_track(voice, &acoustic.prepared.phrase, acoustic.pitch.clone())?;
    let visuals = RenderVisuals {
        pitch,
        phonemes: RenderedPhonemeTrack::from_phrase(&acoustic.prepared.phrase, &acoustic.duration)?,
        waveform: Waveform::new(&audio),
    };
    timings.visuals_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(RenderResult {
        audio,
        visuals,
        timings,
        state: Some(OwnerSynthesis {
            prepared: acoustic.prepared,
            duration: acoustic.duration,
            pitch: acoustic.pitch,
            components,
        }),
    })
}

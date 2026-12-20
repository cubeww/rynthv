use super::{PcmStore, PreparedRender};
use std::sync::Arc;
use crate::synthesis::{
    engine::{
        PreparedModelFeatures, PreparedRenderAcoustics, RenderStage,
        incremental::{IncrementalEdit, acoustics},
        models, prepare_acoustics,
    },
    plan::OwnerInput,
    render_cache::CompletedOwner,
    rendered::RenderedPhonemeTrack,
    score::{self, HOP_SAMPLES, LyricFrontend, SAMPLE_RATE},
    voice::{PreparedVoice, Result, VoiceError, VoiceFamily},
};

/// Both voice generations prepare duration and pitch before choosing a demand
/// position. Frame-level acoustics and PCM remain deferred to streaming cursors.
pub fn prepare(
    voice: &PreparedVoice,
    identity: Option<u64>,
    input: &OwnerInput,
    lexicon: &LyricFrontend,
    base: Option<&CompletedOwner>,
    mut checkpoint: impl FnMut(RenderStage) -> Result<()>,
) -> Result<PreparedRender> {
    let phrase = score::prepare_owner(input, lexicon, voice.model("duration")?, voice.family)?;
    // Local invalidation currently uses the SV2 feature program. Compatible
    // voices still retain progressive PCM, but prepare a fresh owner on edits.
    let base = base.filter(|base| {
        voice.family == VoiceFamily::Sv2
            && base.clip.state.as_ref().is_some_and(|state| {
                matches!(state.prepared.features, PreparedModelFeatures::Sv2 { .. })
            })
    });
    // 标准版整句合成不留声学上下文，没有可复用的基线。
    let baseline = base.and_then(|base| base.clip.state.as_deref().map(|state| (base, state)));
    let edit = baseline
        .map(|(base, state)| {
            IncrementalEdit::between(&base.input, input, &state.prepared.phrase, &phrase)
        })
        .transpose()?
        .flatten()
        .filter(|_| {
            let Some((_, previous)) = baseline else {
                return false;
            };
            let pcm = &previous.components;
            previous.pitch.pitch.len().checked_mul(HOP_SAMPLES) == Some(pcm.primary.len())
                && pcm.primary.len() == pcm.secondary.len()
                && ((pcm.start_seconds - phrase.start_seconds) * f64::from(SAMPLE_RATE)).abs()
                    < 0.0001
        });
    let fresh = |voice: &PreparedVoice,
                 identity: Option<u64>,
                 phrase: &crate::synthesis::score::PreparedPhrase,
                 checkpoint: &mut dyn FnMut(RenderStage) -> Result<()>|
     -> Result<(PreparedRenderAcoustics, PcmStore)> {
        let acoustic = prepare_acoustics(voice, identity, phrase, &mut *checkpoint)?;
        let frames = match acoustic.prepared.features {
            PreparedModelFeatures::Sv1Local => acoustic
                .prepared
                .phones
                .iter()
                .try_fold(0_usize, |total, phone| total.checked_add(phone.frames)),
            PreparedModelFeatures::Sv2 { .. } => Some(acoustic.pitch.pitch.len()),
        }
        .ok_or_else(|| VoiceError::new("Progressive acoustic frame count overflow"))?;
        let samples = frames
            .checked_mul(HOP_SAMPLES)
            .ok_or_else(|| VoiceError::new("Progressive PCM size overflow"))?;
        let pcm =
            PcmStore::new(phrase.start_seconds, samples, Arc::from(phrase.voiced_spans()))?;
        Ok((acoustic, pcm))
    };
    let reused = if let Some(((_, previous), edit)) = baseline.zip(edit) {
        (|| -> Result<(PreparedRenderAcoustics, PcmStore)> {
            let updated = acoustics::recompute(
                voice,
                models::required_identity(identity)?,
                &phrase,
                previous,
                &edit,
                &mut checkpoint,
            )?;
            let total_frames = updated.splice.total_frames;
            let samples = total_frames
                .checked_mul(HOP_SAMPLES)
                .ok_or_else(|| VoiceError::new("Progressive PCM size overflow"))?;
            let prefix = updated
                .splice
                .prefix_frames
                .checked_mul(HOP_SAMPLES)
                .ok_or_else(|| VoiceError::new("Progressive PCM size overflow"))?;
            let suffix = updated
                .splice
                .new_suffix_start
                .checked_mul(HOP_SAMPLES)
                .ok_or_else(|| VoiceError::new("Progressive PCM size overflow"))?;
            let old_suffix = updated.splice.old_suffix.start
                .checked_mul(HOP_SAMPLES)
                .unwrap_or(0)
                ..updated
                    .splice
                    .old_suffix
                    .end
                    .checked_mul(HOP_SAMPLES)
                    .ok_or_else(|| VoiceError::new("Progressive PCM size overflow"))?;
            let gates = Arc::from(phrase.voiced_spans());
            let pcm = PcmStore::spliced(
                &previous.components,
                samples,
                gates,
                prefix,
                old_suffix,
                suffix,
            )?;
            Ok((
                PreparedRenderAcoustics {
                    prepared: updated.state.prepared,
                    duration: updated.state.duration,
                    pitch: updated.state.pitch,
                    timings: updated.timings,
                },
                pcm,
            ))
        })()
        .ok()
    } else {
        None
    };
    // 局部重算内部自检失败时退回整轨重算，绝不因增量条件判断失误让合成失败。
    let (acoustic, pcm) = match reused {
        Some(pair) => pair,
        None => fresh(voice, identity, &phrase, &mut checkpoint)?,
    };
    let pitch = models::pitch_track(voice, &acoustic.prepared.phrase, acoustic.pitch.clone())?;
    let phonemes =
        RenderedPhonemeTrack::from_phrase(&acoustic.prepared.phrase, &acoustic.duration)?;
    Ok(PreparedRender {
        acoustic,
        pcm,
        pitch,
        phonemes,
        timbre_frames: Default::default(),
    })
}

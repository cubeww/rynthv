//! Prepared per-note/phone context and transposition shared by F0 requests.

use super::{
    F0Stage, TimedPhone,
    features::{ExpandedFeatures, FeatureEncoding, FeatureInputs},
    frontend::FrontendNote,
};
use crate::synthesis::voice::{Result, VoiceError};
use std::sync::{Arc, OnceLock};

/// 整句帧特征的展开结果。
///
/// SV2 的音高按音符边界分窗推理，但每窗都要同一份「整句帧特征」：展开这步是
/// O(整句帧数 × 特征宽度) 的内存写入，分 30 窗就白做 30 遍。这里把第一次的
/// 结果留给后续窗口复用，并用三份时长/位置表校验它确实对应同一条时间线。
#[derive(Clone, Debug)]
pub struct ExpandedCache {
    pub frames: usize,
    pub note_durations: Vec<u32>,
    pub positions: Vec<u32>,
    pub phone_durations: Vec<u32>,
    pub expanded: Arc<ExpandedFeatures>,
}

impl ExpandedCache {
    fn matches(&self, notes: &[u32], positions: &[u32], phones: &[u32]) -> bool {
        self.note_durations == notes && self.positions == positions && self.phone_durations == phones
    }
}

#[derive(Clone, Debug)]
pub struct PreparedPitchFeatures {
    pub encoding: FeatureEncoding,
    pub transpose: Arc<[f32]>,
    expanded: Arc<OnceLock<ExpandedCache>>,
}

impl PreparedPitchFeatures {
    /// 取出（必要时首次展开并记下）整句帧特征。
    pub fn expanded_features(
        &self,
        notes: &[u32],
        positions: &[u32],
        phones: &[u32],
        build: impl FnOnce() -> Result<ExpandedFeatures>,
    ) -> Result<Arc<ExpandedFeatures>> {
        if let Some(cache) = self.expanded.get() {
            if cache.matches(notes, positions, phones) {
                return Ok(cache.expanded.clone());
            }
            return Ok(Arc::new(build()?));
        }
        let expanded = Arc::new(build()?);
        let frames = expanded.frames;
        let _ = self.expanded.set(ExpandedCache {
            frames,
            note_durations: notes.to_vec(),
            positions: positions.to_vec(),
            phone_durations: phones.to_vec(),
            expanded: expanded.clone(),
        });
        Ok(expanded)
    }

    pub fn reuse_rows_from(
        &self,
        previous: &Self,
        notes: &[Option<usize>],
        phones: &[Option<usize>],
    ) -> Result<Self> {
        self.validate()?;
        previous.validate()?;
        let encoding = self
            .encoding
            .reuse_rows_from(&previous.encoding, notes, phones)?;
        let mut transpose = self.transpose.to_vec();
        for (value, &index) in transpose.iter_mut().zip(notes) {
            if let Some(index) = index {
                *value = previous.transpose[index];
            }
        }
        Ok(Self {
            encoding,
            transpose: transpose.into(),
            expanded: Arc::new(OnceLock::new()),
        })
    }

    pub(super) fn validate(&self) -> Result<()> {
        if self.transpose.len() != self.encoding.note_count
            || self.transpose.iter().any(|v| !v.is_finite())
        {
            return Err(VoiceError::new(
                "F0 saved transpositions differ from encoded note rows",
            ));
        }
        Ok(())
    }
}

impl F0Stage<'_> {
    pub fn prepare_features(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
    ) -> Result<PreparedPitchFeatures> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("f0.prepare_features");
        let shift = self
            .session
            .transposition(notes.iter().map(|note| note.pitch + note.pitch_offset))?;
        let transpose: Arc<[f32]> = vec![shift; notes.len()].into();
        let input = self.prepare_input(notes, phones, &transpose)?;
        let encoding = self.features.encode(&FeatureInputs {
            notes: &input.normalized_notes,
            style: Some(&input.fixed_style),
            phone_to_note: &input.phone_to_note,
            phone_ids: &input.phone_ids,
            language_ids: &input.language_ids,
        })?;
        Ok(PreparedPitchFeatures {
            encoding,
            transpose,
            expanded: Arc::new(OnceLock::new()),
        })
    }
}

use crate::synthesis::{
    stages::f0::{
        TimedPhone,
        features::{FeatureEncoding, FeatureInputs, FeatureNetwork},
        frontend::{FrontendNote, NoteFeatures, NoteFrontend},
    },
    voice::{Result, VoiceError},
};

use super::TimbreNetwork;

/// Encoded note/phone rows, before duration expansion or acoustic sampling.
pub type PreparedTimbreFeatures = FeatureEncoding;

pub(super) struct TimbreFeatureInputs<'a> {
    pub network: &'a FeatureNetwork<'a>,
    pub notes: NoteFeatures,
    pub normalized_notes: Vec<f32>,
    pub phone_ids: Vec<usize>,
    pub language_ids: Vec<usize>,
    pub phone_to_note: Vec<usize>,
    pub phone_durations: Vec<u32>,
}

impl TimbreNetwork<'_> {
    /// Prepare the dense note/phone features independently of frame rendering.
    pub fn prepare_features(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
    ) -> Result<PreparedTimbreFeatures> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("timbre.prepare_features");
        let input = self.feature_inputs(notes, phones)?;
        let style = self.feature_style(notes.len())?;
        input.network.encode(&FeatureInputs {
            notes: &input.normalized_notes,
            style: style.as_deref(),
            phone_to_note: &input.phone_to_note,
            phone_ids: &input.phone_ids,
            language_ids: &input.language_ids,
        })
    }

    /// 声库的固定唱法条件：timbre 特征是「每个音符一条」的常量向量。
    /// 部分二代声库（如 ROSE AI 2）的音色特征网络声明了 style 通道，
    /// 老版本没有给这条输入，直接报「Feature note style ... differs from model」。
    pub(super) fn feature_style(&self, notes: usize) -> Result<Option<Vec<f32>>> {
        let width = self.feature_network.configuration().style_channels;
        if width == 0 {
            return Ok(None);
        }
        let tensor = match self.tree.tensor(self.layout.default_style) {
            Ok(tensor) => tensor,
            Err(_) => {
                // 声库没有打包固定唱法节点：以前整轨报错，现在按全零唱法继续。
                crate::diagnostics::note("音色：声库没有固定唱法节点，本次按全零唱法合成");
                let zeros = vec![0.0_f32; notes.saturating_mul(width)];
                return Ok(Some(zeros));
            }
        };
        let vector = match tensor.vector() {
            Some(values) => values,
            None => {
                let (rows, columns) = tensor
                    .matrix_shape()
                    .ok_or_else(|| VoiceError::new("音色的唱法条件不是向量"))?;
                if rows == 0 || columns == 0 {
                    return Err(VoiceError::new("音色的唱法条件维度与特征网络不一致"));
                }
                let _ = rows;
                match tensor {
                    crate::synthesis::voice::TensorStorage::FloatMatrix { values, .. } => {
                        &values[..columns]
                    }
                    _ => return Err(VoiceError::new("音色的唱法条件不是浮点矩阵")),
                }
            }
        };
        // 声库自带的固定唱法向量与特征网络的 style 宽度偶尔差几列（不同版本的声库
        // 打包方式不一样）。以前这里直接报错让整个声库用不了，现在按缺列补零、
        // 多列截断处理，并记一行日志。
        let mut fixed = vec![0.0_f32; width];
        let shared = vector.len().min(width);
        fixed[..shared].copy_from_slice(&vector[..shared]);
        if vector.len() != width {
            crate::diagnostics::note(&format!(
                "音色：声库固定唱法向量 {} 列，特征网络要 {width} 列，已{}",
                vector.len(),
                if vector.len() < width {
                    "补零"
                } else {
                    "截断"
                }
            ));
        }
        let mut output = Vec::with_capacity(notes.saturating_mul(width));
        for _ in 0..notes {
            output.extend_from_slice(&fixed);
        }
        Ok(Some(output))
    }

    /// Rebuild the scalar conditions and validate the current note/phone timing.
    pub(super) fn feature_inputs(
        &self,
        notes: &[FrontendNote],
        phones: &[TimedPhone],
    ) -> Result<TimbreFeatureInputs<'_>> {
        let frontend = NoteFrontend::prepare(self.tree, self.layout.frontend)?;
        let network = &self.feature_network;
        let notes = frontend.encode(notes)?;
        let mut normalized_notes = vec![0.0; notes.values.len()];
        self.tree
            .range_normalizer(frontend.normalizer_node)?
            .normalize(&notes.values, &mut normalized_notes, true)
            .map_err(|error| VoiceError::new(error.to_string()))?;
        let mut phone_ids = Vec::with_capacity(phones.len());
        let mut language_ids = Vec::with_capacity(phones.len());
        let mut phone_to_note = Vec::with_capacity(phones.len());
        let mut phone_durations = Vec::with_capacity(phones.len());
        let mut total_phone_frames = 0_usize;
        let mut last_note = 0;
        for phone in phones {
            if phone.note_index >= notes.frame_counts.len() || phone.note_index < last_note {
                return Err(VoiceError::new(
                    "Timbre phones do not follow their note records",
                ));
            }
            last_note = phone.note_index;
            total_phone_frames = total_phone_frames
                .checked_add(phone.frames)
                .ok_or_else(|| VoiceError::new("Timbre phone length overflows"))?;
            let resolved = self.tree.resolve_phone(&phone.language, &phone.token)?;
            phone_ids.push(resolved.unified_phone_index);
            language_ids.push(resolved.language_index);
            phone_to_note.push(phone.note_index);
            phone_durations.push(
                u32::try_from(phone.frames)
                    .map_err(|_| VoiceError::new("Timbre phone exceeds frame index range"))?,
            );
        }
        if notes.frame_positions.len() != total_phone_frames {
            return Err(VoiceError::new(
                "Timbre notes, phones and F0 do not cover the same frames",
            ));
        }
        Ok(TimbreFeatureInputs {
            network,
            notes,
            normalized_notes,
            phone_ids,
            language_ids,
            phone_to_note,
            phone_durations,
        })
    }
}

use std::sync::Arc;

use crate::synthesis::{
    inference::Sequence,
    stages::f0::{TimedPhone, features::FrameFeatureInputs, frontend::FrontendNote},
    voice::{Result, VoiceError},
};

use super::{
    PreparedTimbreFeatures, PreparedTimbreFrames, TimbreNetwork, TimbreOutput,
    records::{
        AcousticNote, AcousticPhone, FrameControl, PhoneImpulse, RecordsConfig, RecordsInput,
    },
    stream::TimbreStream,
};

pub struct TimbreRequest<'a> {
    pub notes: &'a [FrontendNote],
    pub phones: &'a [TimedPhone],
    pub midi_pitch: &'a [f32],
    pub note_modulation: &'a [AcousticNote],
    /// The duration model's paired boundary/transition predictions.
    pub phone_impulses: Option<&'a [Option<PhoneImpulse>]>,
    pub frame_controls: Option<&'a [FrameControl]>,
    /// Full-rate, full-owner vocal-mode weights in the model's style order.
    pub primary_style_weights: Option<&'a Sequence>,
    pub secondary_style_weights: Option<&'a Sequence>,
    pub requested_frame: usize,
}

impl<'tree> TimbreNetwork<'tree> {
    /// Full local acoustic path from duration-corrected phones and the F0 result.
    pub fn render(
        &self,
        request: &TimbreRequest<'_>,
        config: &RecordsConfig,
    ) -> Result<TimbreOutput> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("timbre.frontend_render");
        let features = self.prepare_features(request.notes, request.phones)?;
        self.render_prepared(request, config, &features)
    }

    /// Render current frame conditions using note/phone rows from this model.
    /// The caller must keep the cached rows aligned with the current notes/phones.
    pub fn render_prepared(
        &self,
        request: &TimbreRequest<'_>,
        config: &RecordsConfig,
        features: &PreparedTimbreFeatures,
    ) -> Result<TimbreOutput> {
        self.render_prepared_until(request, config, features, request.midi_pitch.len())
    }

    /// Keep full prepared record identity while limiting returned acoustic rows.
    /// The pipeline derives required right context from the model's operations.
    pub fn render_prepared_until(
        &self,
        request: &TimbreRequest<'_>,
        config: &RecordsConfig,
        features: &PreparedTimbreFeatures,
        end_frame: usize,
    ) -> Result<TimbreOutput> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("timbre.render_prepared");
        let frames = Arc::new(self.prepare_frame_features(request, features)?);
        self.start_prepared(request, config, frames)?
            .collect_until(end_frame)
    }

    /// Expand the current owner once, leaving frame projection demand-driven.
    pub fn prepare_frame_features(
        &self,
        request: &TimbreRequest<'_>,
        features: &PreparedTimbreFeatures,
    ) -> Result<PreparedTimbreFrames> {
        let notes = request.notes;
        let phones = request.phones;
        let input = self.feature_inputs(notes, phones)?;
        let feature_config = input.network.configuration();
        if feature_config.frame_channels != 128 {
            return Err(VoiceError::new(
                "Timbre frame feature width differs from its program",
            ));
        }
        let style = self.feature_style(notes.len())?;
        if features.note_count != notes.len()
            || features.phone_count != phones.len()
            || features.note_channels != feature_config.note_channels
            || features.phone_channels != feature_config.phone_channels
            || features.note_count.checked_mul(features.note_channels) != Some(features.notes.len())
            || features.phone_count.checked_mul(features.phone_channels)
                != Some(features.phones.len())
        {
            return Err(VoiceError::new(
                "Prepared timbre feature dimensions differ from the request or model",
            ));
        }
        let convert = |values: &[usize]| -> Result<Vec<u32>> {
            values
                .iter()
                .map(|&value| {
                    u32::try_from(value)
                        .map_err(|_| VoiceError::new("Timbre frame index exceeds u32"))
                })
                .collect()
        };
        let note_durations = convert(&input.notes.frame_counts)?;
        let positions = convert(&input.notes.frame_positions)?;
        // 逐帧唱法条件：把「音色」唱法组（用户界面里的唱法/音色滑杆）按帧混进
        // 声库的中性向量。之前这里恒为 None，等于所有唱法都被丢掉，界面怎么调
        // 声音都一样。
        let frame_count: usize = input.notes.frame_counts.iter().sum();
        let condition_width = feature_config.condition_channels;
        let mut condition_values: Vec<f32> = Vec::new();
        if condition_width != 0 && frame_count != 0 {
            // 逐帧唱法条件：中性向量 + 每个唱法行乘权重。权重由声库的唱法数量
            // 决定；只要帧数或列数对不上，就整体退回中性唱法，不能因为一条
            // 权重表不合适就让整个声库合成失败。
            let style_weights = request
                .secondary_style_weights
                .or(request.primary_style_weights);
            let width = self.styles.neutral.len();
            let weights = style_weights.filter(|weights| {
                weights.channels == self.styles.variants.len()
                    && weights.frames == frame_count
                    && weights.values.iter().all(|value| value.is_finite())
            });
            if weights.is_none() && style_weights.is_some() {
                let source = style_weights.expect("checked");
                crate::diagnostics::note(&format!(
                    "音色：唱法权重 {} 帧 × {} 列与乐句 {} 帧 × {} 个唱法对不上，本次按中性唱法继续",
                    source.frames, source.channels, frame_count, self.styles.variants.len()
                ));
            }
            if width == condition_width {
                let mut values = Vec::with_capacity(frame_count * width);
                for frame in 0..frame_count {
                    let mut row = self.styles.neutral.to_vec();
                    if let Some(weights) = weights
                        && let Ok(columns) = weights.frame(frame)
                    {
                        for (variant, &weight) in self.styles.variants.iter().zip(columns) {
                            if weight == 0.0 {
                                continue;
                            }
                            for (target, &offset) in row.iter_mut().zip(variant.iter()) {
                                *target += offset * weight;
                            }
                        }
                    }
                    values.extend_from_slice(&row);
                }
                condition_values = values;
            } else {
                crate::diagnostics::note(&format!(
                    "音色：唱法宽度 {} 与帧条件宽度 {} 不一致，本次按中性唱法继续",
                    width, condition_width
                ));
                condition_values = self
                    .styles
                    .neutral
                    .iter()
                    .copied()
                    .cycle()
                    .take(frame_count * condition_width)
                    .collect();
            }
        }
        let condition = (condition_width != 0 && !condition_values.is_empty()).then(|| {
            crate::synthesis::stages::f0::features::FeatureRows {
                rows: frame_count,
                width: condition_width,
                values: &condition_values,
            }
        });
        let expanded = input.network.expand_encoding(
            &FrameFeatureInputs {
                notes: &input.normalized_notes,
                style: style.as_deref(),
                encoding: features,
                note_durations: &note_durations,
                note_positions: &positions,
                phone_durations: &input.phone_durations,
            },
            condition,
        )?;
        Ok(PreparedTimbreFrames::new(
            expanded,
            feature_config.frame_channels,
            input.notes.frame_counts,
        ))
    }

    /// Prepare a persistent acoustic stream with current-owner frame conditions.
    pub fn start_prepared<'network>(
        &'network self,
        request: &TimbreRequest<'_>,
        config: &RecordsConfig,
        features: Arc<PreparedTimbreFrames>,
    ) -> Result<TimbreStream<'network, 'tree>> {
        if request.notes.len() != request.note_modulation.len()
            || request.notes.len() != features.note_frames.len()
            || request
                .phone_impulses
                .is_some_and(|values| values.len() != request.phones.len())
        {
            return Err(VoiceError::new(
                "Timbre modulation counts differ from notes/phones",
            ));
        }
        if request
            .note_modulation
            .iter()
            .zip(&features.note_frames)
            .any(|(note, &count)| note.frames != count)
            || features.len() != request.midi_pitch.len()
        {
            return Err(VoiceError::new(
                "Timbre notes, phones and F0 do not cover the same frames",
            ));
        }
        let acoustic_phones: Vec<_> = request
            .phones
            .iter()
            .enumerate()
            .map(|(index, phone)| AcousticPhone {
                token: &phone.token,
                frames: phone.frames,
                impulse: request.phone_impulses.and_then(|values| values[index]),
            })
            .collect();
        // 帧步长与噪声通道宽度由声库自己的布局决定：默认值只适用于老库，
        // 新库（19 子节点）的 stride 不是 1，用默认值会让记录条数与特征时间线对不上。
        let config = RecordsConfig {
            stride: self.layout.stride,
            ppg_width: self.layout.ppg_noise_channels,
            timbre_width: self.layout.timbre_noise_channels,
            ..*config
        };
        let records = config.prepare(RecordsInput {
            phones: &acoustic_phones,
            notes: request.note_modulation,
            midi_pitch: request.midi_pitch,
            controls: request.frame_controls,
            requested_frame: request.requested_frame,
        })?;
        TimbreStream::from_prepared(
            self,
            features,
            &records,
            request.primary_style_weights,
            request.secondary_style_weights,
        )
    }
}

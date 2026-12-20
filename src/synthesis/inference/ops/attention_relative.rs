//! Multi-head attention core and learned relative positions.
//!
//! This scalar implementation adds relative-key scores after QK scaling.
//! Changing the accumulation order can change floating-point results.

use std::{fmt, sync::Arc};

use crate::synthesis::inference::matrix::DenseMatrix;

pub const RELATIVE_ATTENTION_TYPE_ID: [u8; 16] = [
    0x33, 0x10, 0xce, 0x95, 0x60, 0x7a, 0x3a, 0x07, 0x63, 0xef, 0xcf, 0xe7, 0x62, 0x7e, 0x01, 0x50,
];

#[derive(Clone, Copy, Debug, Default)]
pub struct AttentionOptions<'a> {
    /// None or zero disables the local window entirely.
    pub window: Option<usize>,
    /// Added to the query index before applying the window and relative index.
    pub position_offset: i32,
    /// One float per key frame; values greater than 0.5 mark padding.
    pub key_padding_mask: Option<&'a [f32]>,
}

#[derive(Clone)]
pub struct RelativeAttention {
    positions: Option<RelativePositions>,
}

#[derive(Clone)]
struct RelativePositions {
    key_channels: usize,
    value_channels: usize,
    entries: usize,
    key: Arc<[f32]>,
    value: Arc<[f32]>,
}

#[derive(Clone, Debug)]
pub enum AttentionError {
    RelativeShape,
    InvalidDimensions,
    InvalidLength(&'static str),
    NonFiniteInput,
    Softmax(String),
}

impl fmt::Display for AttentionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RelativeShape => f.write_str(
                "Relative attention requires two float matrices with matching odd position counts",
            ),
            Self::InvalidDimensions => {
                f.write_str("Attention dimensions are empty, unsupported, or overflow")
            }
            Self::InvalidLength(name) => write!(f, "Invalid attention {name} length"),
            Self::NonFiniteInput => f.write_str("Attention input contains a non-finite value"),
            Self::Softmax(error) => write!(f, "Attention softmax: {error}"),
        }
    }
}

impl std::error::Error for AttentionError {}

impl RelativeAttention {
    /// Matrix rows are channels and columns are relative positions. Preparation
    /// transposes both matrices once into contiguous position vectors.
    pub fn new(
        key: Option<&DenseMatrix>,
        value: Option<&DenseMatrix>,
    ) -> Result<Self, AttentionError> {
        let positions = match (key, value) {
            (None, None) => None,
            (Some(key), Some(value)) => {
                if key.columns() != value.columns()
                    || key.columns().is_multiple_of(2)
                    || key.quantization().is_some()
                    || value.quantization().is_some()
                {
                    return Err(AttentionError::RelativeShape);
                }
                Some(RelativePositions {
                    key_channels: key.rows(),
                    value_channels: value.rows(),
                    entries: key.columns(),
                    key: transpose(key),
                    value: transpose(value),
                })
            }
            _ => return Err(AttentionError::RelativeShape),
        };
        Ok(Self { positions })
    }

    /// Inputs and output are frame-major with contiguous heads within a frame.
    /// Key and value frame counts must match; an optional padding mask has one
    /// float per key frame. Appended extra keys are handled by the calling stage.
    #[allow(clippy::too_many_arguments)]
    pub fn execute(
        &self,
        query: &[f32],
        key: &[f32],
        value: &[f32],
        heads: usize,
        key_channels: usize,
        value_channels: usize,
        options: AttentionOptions<'_>,
    ) -> Result<Vec<f32>, AttentionError> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("kernel.relative_attention");
        let query_width = checked_width(heads, key_channels)?;
        let output_width = checked_width(heads, value_channels)?;
        if !query.len().is_multiple_of(query_width) {
            return Err(AttentionError::InvalidLength("query"));
        }
        if !key.len().is_multiple_of(query_width) {
            return Err(AttentionError::InvalidLength("key"));
        }
        let query_frames = query.len() / query_width;
        let key_frames = key.len() / query_width;
        if query_frames != 0 && key_frames == 0 {
            return Err(AttentionError::InvalidLength(
                "empty keys for nonempty queries",
            ));
        }
        if let Some(mask) = options.key_padding_mask
            && mask.len() != key_frames
        {
            return Err(AttentionError::InvalidLength("padding mask"));
        }
        if key_frames.checked_mul(output_width) != Some(value.len()) {
            return Err(AttentionError::InvalidLength("value"));
        }
        if query_frames > i32::MAX as usize || key_frames > i32::MAX as usize {
            return Err(AttentionError::InvalidDimensions);
        }
        if let Some(positions) = &self.positions
            && (positions.key_channels != key_channels
                || positions.value_channels != value_channels)
        {
            return Err(AttentionError::RelativeShape);
        }
        if query.iter().chain(key).chain(value).any(|v| !v.is_finite()) {
            return Err(AttentionError::NonFiniteInput);
        }
        let output_len = query_frames
            .checked_mul(output_width)
            .ok_or(AttentionError::InvalidDimensions)?;
        let mut output = vec![0.0; output_len];
        let scale = 1.0 / (key_channels as f32).sqrt();
        let positions = self.positions.as_ref();
        // 逐 query 帧互不依赖：帧数够多时按帧切块并行（每线程自带打分缓存，
        // 每帧内部的累加顺序与串行版本完全一致，只是并行推进不同帧）。
        let threads = if query_frames >= 16 {
            crate::synthesis::inference::parallel::pool().map(|pool| pool.current_num_threads())
        } else {
            Ok(1)
        }
        .unwrap_or(1);
        if threads > 1 {
            let grain = query_frames.div_ceil(threads).max(1);
            let failure = std::sync::Mutex::new(None::<AttentionError>);
            let pool = crate::synthesis::inference::parallel::pool()
                .map_err(|error| AttentionError::Softmax(error))?;
            pool.install(|| {
                use rayon::prelude::*;
                output
                    .par_chunks_mut(grain * output_width)
                    .enumerate()
                    .for_each_init(
                        || vec![0.0f32; key_frames],
                        |scores, (chunk, rows)| {
                            let first = chunk * grain;
                            for (offset, frame) in rows.chunks_mut(output_width).enumerate() {
                                if let Err(error) = attention_frame(
                                    first + offset,
                                    query,
                                    key,
                                    value,
                                    heads,
                                    key_channels,
                                    value_channels,
                                    options,
                                    positions,
                                    scale,
                                    scores,
                                    frame,
                                ) {
                                    if let Ok(mut slot) = failure.lock()
                                        && slot.is_none()
                                    {
                                        *slot = Some(error);
                                    }
                                    return;
                                }
                            }
                        },
                    );
            });
            if let Some(error) = failure.into_inner().unwrap_or(None) {
                return Err(error);
            }
            return Ok(output);
        }
        let mut scores = vec![0.0; key_frames];
        for (query_index, frame) in output.chunks_mut(output_width).enumerate() {
            attention_frame(
                query_index,
                query,
                key,
                value,
                heads,
                key_channels,
                value_channels,
                options,
                positions,
                scale,
                &mut scores,
                frame,
            )?;
        }
        Ok(output)
    }
}

/// 一个 query 帧、全部头的打分 + softmax + 加权求和。
#[expect(clippy::too_many_arguments, reason = "注意力核心的显式输入")]
fn attention_frame(
    query_index: usize,
    query: &[f32],
    key: &[f32],
    value: &[f32],
    heads: usize,
    key_channels: usize,
    value_channels: usize,
    options: AttentionOptions<'_>,
    positions: Option<&RelativePositions>,
    scale: f32,
    scores: &mut [f32],
    frame: &mut [f32],
) -> Result<(), AttentionError> {
    let query_width = heads * key_channels;
    let output_width = heads * value_channels;
    for head in 0..heads {
        let query_start = query_index * query_width + head * key_channels;
        let query = &query[query_start..query_start + key_channels];
        for (key_index, score) in scores.iter_mut().enumerate() {
            let key_start = key_index * query_width + head * key_channels;
            *score = dot(query, &key[key_start..key_start + key_channels]) * scale;
            if options
                .key_padding_mask
                .is_some_and(|mask| mask[key_index] > 0.5)
            {
                *score = f32::from_bits(0xd015_02f9);
            }
            let distance = query_index as i64 + i64::from(options.position_offset) - key_index as i64;
            if let Some(window) = options.window.filter(|&window| window != 0)
                && distance.unsigned_abs() > window as u64
            {
                *score = f32::from_bits(0xd015_02f9);
            }
            if let Some(positions) = positions {
                let position = positions.index(distance) * key_channels;
                // The relative dot product is not multiplied by scale.
                *score += relative_dot(query, &positions.key[position..position + key_channels]);
            }
        }
        super::softmax::execute(scores)
            .map_err(|error| AttentionError::Softmax(error.to_string()))?;
        let output_start = head * value_channels;
        let out = &mut frame[output_start..output_start + value_channels];
        for (key_index, &probability) in scores.iter().enumerate() {
            let value_start = key_index * output_width + head * value_channels;
            accumulate(
                out,
                probability,
                &value[value_start..value_start + value_channels],
            );
        }
        // Keep the second accumulation separate to preserve rounding:
        // first A*V finishes, then relative value terms are added.
        if let Some(positions) = positions {
            for (key_index, &probability) in scores.iter().enumerate() {
                let distance = query_index as i64 + i64::from(options.position_offset) - key_index as i64;
                let position = positions.index(distance) * value_channels;
                accumulate(
                    out,
                    probability,
                    &positions.value[position..position + value_channels],
                );
            }
        }
    }
    Ok(())
}

impl RelativePositions {
    fn index(&self, distance: i64) -> usize {
        (distance + (self.entries / 2) as i64).clamp(0, (self.entries - 1) as i64) as usize
    }
}

fn checked_width(heads: usize, channels: usize) -> Result<usize, AttentionError> {
    heads
        .checked_mul(channels)
        .filter(|&n| n != 0)
        .ok_or(AttentionError::InvalidDimensions)
}

fn transpose(matrix: &DenseMatrix) -> Arc<[f32]> {
    let mut output = vec![0.0; matrix.rows() * matrix.columns()];
    for channel in 0..matrix.rows() {
        for (position, &value) in matrix.row(channel).iter().enumerate() {
            output[position * matrix.rows() + channel] = value;
        }
    }
    output.into()
}

/// aarch64 上 q·k 是全曲最热的点积（每帧每头一遍），用 8 路 NEON FMA。
#[cfg(target_arch = "aarch64")]
fn dot(left: &[f32], right: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    let n = left.len().min(right.len());
    // SAFETY: NEON 是 aarch64 基线；只在 n 范围内读取两侧切片。
    unsafe {
        let lp = left.as_ptr();
        let rp = right.as_ptr();
        let mut acc0 = vdupq_n_f32(0.0);
        let mut acc1 = vdupq_n_f32(0.0);
        let mut i = 0_usize;
        while i + 8 <= n {
            acc0 = vfmaq_f32(acc0, vld1q_f32(lp.add(i)), vld1q_f32(rp.add(i)));
            acc1 = vfmaq_f32(acc1, vld1q_f32(lp.add(i + 4)), vld1q_f32(rp.add(i + 4)));
            i += 8;
        }
        while i + 4 <= n {
            acc0 = vfmaq_f32(acc0, vld1q_f32(lp.add(i)), vld1q_f32(rp.add(i)));
            i += 4;
        }
        let mut sum = vaddvq_f32(vaddq_f32(acc0, acc1));
        while i < n {
            sum += *lp.add(i) * *rp.add(i);
            i += 1;
        }
        sum
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn dot(left: &[f32], right: &[f32]) -> f32 {
    left.iter()
        .zip(right)
        .fold(0.0, |sum, (&a, &b)| sum + a * b)
}

/// `target += factor * source`，上下文向量的加权累加，同样走 NEON FMA。
fn accumulate(target: &mut [f32], factor: f32, source: &[f32]) {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::*;
        let n = target.len().min(source.len());
        // SAFETY: 只在 n 范围内读写；NEON 是 aarch64 基线。
        unsafe {
            let tp = target.as_mut_ptr();
            let sp = source.as_ptr();
            let f = vdupq_n_f32(factor);
            let mut i = 0_usize;
            while i + 8 <= n {
                let a = vld1q_f32(tp.add(i));
                let b = vld1q_f32(tp.add(i + 4));
                vst1q_f32(tp.add(i), vfmaq_f32(a, f, vld1q_f32(sp.add(i))));
                vst1q_f32(tp.add(i + 4), vfmaq_f32(b, f, vld1q_f32(sp.add(i + 4))));
                i += 8;
            }
            while i < n {
                *tp.add(i) += factor * *sp.add(i);
                i += 1;
            }
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for (target, &value) in target.iter_mut().zip(source) {
            *target += factor * value;
        }
    }
}

/// Accumulate eight lanes, reduce them in a fixed pairwise order, then add the
/// scalar remainder. Preserve this order for consistent floating-point results.
#[cfg(target_arch = "aarch64")]
fn relative_dot(left: &[f32], right: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    let blocks = left.len().min(right.len()) / 8 * 8;
    // SAFETY: 只在 blocks 范围内读取；NEON 是 aarch64 基线。
    unsafe {
        let lp = left.as_ptr();
        let rp = right.as_ptr();
        let mut low = vdupq_n_f32(0.0);
        let mut high = vdupq_n_f32(0.0);
        let mut start = 0_usize;
        while start < blocks {
            low = vfmaq_f32(low, vld1q_f32(lp.add(start)), vld1q_f32(rp.add(start)));
            high = vfmaq_f32(
                high,
                vld1q_f32(lp.add(start + 4)),
                vld1q_f32(rp.add(start + 4)),
            );
            start += 8;
        }
        let mut sum = ((vgetq_lane_f32::<3>(high) + vgetq_lane_f32::<3>(low))
            + (vgetq_lane_f32::<1>(high) + vgetq_lane_f32::<1>(low)))
            + ((vgetq_lane_f32::<2>(high) + vgetq_lane_f32::<2>(low))
                + (vgetq_lane_f32::<0>(high) + vgetq_lane_f32::<0>(low)));
        for index in blocks..left.len() {
            sum += *lp.add(index) * *rp.add(index);
        }
        sum
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn relative_dot(left: &[f32], right: &[f32]) -> f32 {
    let mut lanes = [0.0; 8];
    let blocks = left.len() / 8 * 8;
    for start in (0..blocks).step_by(8) {
        for lane in 0..8 {
            lanes[lane] += left[start + lane] * right[start + lane];
        }
    }
    let mut sum = ((lanes[7] + lanes[3]) + (lanes[5] + lanes[1]))
        + ((lanes[6] + lanes[2]) + (lanes[4] + lanes[0]));
    for index in blocks..left.len() {
        sum += left[index] * right[index];
    }
    sum
}

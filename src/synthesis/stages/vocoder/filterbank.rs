//! Eight-band analysis/synthesis filter pair.
//!
//! The coefficients are stored in tap order, not reversed. Both banks keep
//! their overlap across calls; `end` supplies the final boundary only once.

use std::sync::Arc;

use crate::synthesis::{
    execution::checkpoint,
    voice::{PreparedTree, Result, VoiceError},
};

pub const BANDS: usize = 8;
pub const TAPS: usize = 65;
pub const HALF_TAPS: usize = TAPS / 2;

pub const ANALYSIS_TYPE_ID: [u8; 16] = [
    0x41, 0x13, 0x61, 0x8e, 0x11, 0x99, 0x35, 0xdc, 0x90, 0xf5, 0x39, 0xfc, 0x8e, 0x9e, 0x46, 0xde,
];
pub const SYNTHESIS_TYPE_ID: [u8; 16] = [
    0x0d, 0x49, 0x6d, 0x65, 0x5f, 0xfe, 0x23, 0xe8, 0x1b, 0x1e, 0x4d, 0xf0, 0x0f, 0xba, 0x72, 0x29,
];

/// Shared immutable tap-major weights, prepared from the actual voice tree.
#[derive(Clone)]
struct Kernels(Arc<[f32]>);

impl Kernels {
    fn prepare(tree: &PreparedTree, index: usize, type_id: [u8; 16]) -> Result<Self> {
        let node = tree.node(index)?;
        if node.type_id != type_id || node.payload_bytes != 0 || node.children.len() != BANDS {
            return Err(VoiceError::new(
                "Expected an eight-band vocoder filter bank",
            ));
        }
        let mut weights = vec![0.0; TAPS * BANDS];
        for (band, &child) in node.children.iter().enumerate() {
            let vector = tree
                .tensor(child)?
                .vector()
                .filter(|vector| vector.len() == TAPS)
                .ok_or_else(|| VoiceError::new("Vocoder filter must contain 65 float taps"))?;
            for (tap, &value) in vector.iter().enumerate() {
                if !value.is_finite() {
                    return Err(VoiceError::new("Vocoder filter contains a non-finite tap"));
                }
                weights[tap * BANDS + band] = value;
            }
        }
        Ok(Self(weights.into()))
    }
}

/// Full-rate mono samples to consecutive eight-channel subband frames.
/// A clone shares weights and snapshots the small streaming overlap.
#[derive(Clone)]
pub struct AnalysisBank {
    kernels: Kernels,
    pending: Vec<f32>,
    finished: bool,
}

impl AnalysisBank {
    pub fn prepare(tree: &PreparedTree, index: usize) -> Result<Self> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.filterbank.analysis.prepare");
        Ok(Self {
            kernels: Kernels::prepare(tree, index, ANALYSIS_TYPE_ID)?,
            pending: vec![0.0; HALF_TAPS],
            finished: false,
        })
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.pending.resize(HALF_TAPS, 0.0);
        self.finished = false;
    }

    /// `y[n, b] = sum_k h[k, b] * x[8*n + k - 32]` with zero boundaries.
    /// Nonfinal calls wait for real right context instead of padding each chunk.
    /// The final total number of frames is `ceil(input_samples / 8)`.
    pub fn process(&mut self, samples: &[f32], end: bool) -> Result<Vec<f32>> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.filterbank.analysis.process");
        validate_input(self.finished, samples)?;
        let padding = if end { HALF_TAPS } else { 0 };
        let additional = samples
            .len()
            .checked_add(padding)
            .ok_or_else(|| VoiceError::new("Analysis filter input length overflow"))?;
        self.pending
            .try_reserve(additional)
            .map_err(|_| VoiceError::new("Could not allocate analysis filter overlap"))?;
        self.pending.extend_from_slice(samples);
        self.pending.resize(self.pending.len() + padding, 0.0);
        let frames = if self.pending.len() < TAPS {
            0
        } else {
            (self.pending.len() - TAPS) / BANDS + 1
        };
        let mut output = zeroes(frames * BANDS)?;
        for (frame, target) in output.as_chunks_mut::<BANDS>().0.iter_mut().enumerate() {
            if frame.is_multiple_of(128) {
                checkpoint()?;
            }
            let window = &self.pending[frame * BANDS..][..TAPS];
            accumulate_analysis(&self.kernels.0, window, target);
        }
        self.pending.drain(..frames * BANDS);
        self.finished = end;
        validate_output(&output)?;
        Ok(output)
    }
}

/// Eight-channel subband frames to full-rate mono PCM by overlap-add.
#[derive(Clone)]
pub struct SynthesisBank {
    kernels: Kernels,
    pending: Vec<f32>,
    /// Sample position of the next input impulse relative to `pending[0]`.
    advance: usize,
    /// One-time removal of the leading half filter.
    skip: usize,
    finished: bool,
}

impl SynthesisBank {
    pub fn prepare(tree: &PreparedTree, index: usize) -> Result<Self> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.filterbank.synthesis.prepare");
        Ok(Self {
            kernels: Kernels::prepare(tree, index, SYNTHESIS_TYPE_ID)?,
            pending: vec![0.0; TAPS - BANDS],
            advance: 0,
            skip: HALF_TAPS,
            finished: false,
        })
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.pending.resize(TAPS - BANDS, 0.0);
        self.advance = 0;
        self.skip = HALF_TAPS;
        self.finished = false;
    }

    /// Input is frame-major `[frame][band]`. Coefficients already include the
    /// synthesis gain: do not multiply the result by eight again.
    /// A completed stream emits exactly `input_frames * 8` samples. Synthesis
    /// retains another 32 samples after the initial 32-sample skip;
    /// finalization releases that pending output and removes the trailing half.
    pub fn process(&mut self, subbands: &[f32], end: bool) -> Result<Vec<f32>> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.filterbank.synthesis.process");
        validate_input(self.finished, subbands)?;
        if !subbands.len().is_multiple_of(BANDS) {
            return Err(VoiceError::new("Incomplete eight-channel vocoder frame"));
        }
        self.pending
            .try_reserve(subbands.len())
            .map_err(|_| VoiceError::new("Could not allocate synthesis filter overlap"))?;
        self.pending
            .resize(self.pending.len() + subbands.len(), 0.0);
        for (frame, input) in subbands.as_chunks::<BANDS>().0.iter().enumerate() {
            if frame.is_multiple_of(128) {
                checkpoint()?;
            }
            let start = self.advance + frame * BANDS;
            accumulate_synthesis(&self.kernels.0, input, &mut self.pending[start..start + TAPS]);
        }
        self.advance += subbands.len();
        if end {
            self.advance += TAPS - 1;
        }
        let skip = self.skip.min(self.advance);
        let count = (self.advance - skip).saturating_sub(HALF_TAPS);
        let consumed = skip + count;
        let output = self.pending[skip..consumed].to_vec();
        self.pending.drain(..consumed);
        self.advance -= consumed;
        self.skip -= skip;
        self.finished = end;
        validate_output(&output)?;
        Ok(output)
    }
}

fn validate_input(finished: bool, values: &[f32]) -> Result<()> {
    if finished {
        return Err(VoiceError::new(
            "Vocoder filter stream has already finished",
        ));
    }
    if values.iter().any(|value| !value.is_finite()) {
        return Err(VoiceError::new("Non-finite vocoder filter input"));
    }
    Ok(())
}

fn validate_output(values: &[f32]) -> Result<()> {
    if values.iter().any(|value| !value.is_finite()) {
        return Err(VoiceError::new("Vocoder filter output overflow"));
    }
    Ok(())
}

fn zeroes(length: usize) -> Result<Vec<f32>> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(length)
        .map_err(|_| VoiceError::new("Could not allocate vocoder filter output"))?;
    values.resize(length, 0.0);
    Ok(values)
}


/// 8 通道 65 抽头分析滤波：把标量 65×8 乘加换成 NEON FMA（两路 tap 展开）。
#[inline]
fn accumulate_analysis(weights: &[f32], window: &[f32], target: &mut [f32; BANDS]) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let wp = weights.as_ptr();
        let xp = window.as_ptr();
        let mut low0 = vdupq_n_f32(0.0);
        let mut high0 = vdupq_n_f32(0.0);
        let mut low1 = vdupq_n_f32(0.0);
        let mut high1 = vdupq_n_f32(0.0);
        let mut tap = 0_usize;
        while tap + 2 <= TAPS {
            let a = vdupq_n_f32(*xp.add(tap));
            let b = vdupq_n_f32(*xp.add(tap + 1));
            let wa = wp.add(tap * BANDS);
            let wb = wp.add((tap + 1) * BANDS);
            low0 = vfmaq_f32(low0, vld1q_f32(wa), a);
            high0 = vfmaq_f32(high0, vld1q_f32(wa.add(4)), a);
            low1 = vfmaq_f32(low1, vld1q_f32(wb), b);
            high1 = vfmaq_f32(high1, vld1q_f32(wb.add(4)), b);
            tap += 2;
        }
        if tap < TAPS {
            let a = vdupq_n_f32(*xp.add(tap));
            let wa = wp.add(tap * BANDS);
            low0 = vfmaq_f32(low0, vld1q_f32(wa), a);
            high0 = vfmaq_f32(high0, vld1q_f32(wa.add(4)), a);
        }
        vst1q_f32(target.as_mut_ptr(), vaddq_f32(low0, low1));
        vst1q_f32(target.as_mut_ptr().add(4), vaddq_f32(high0, high1));
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        target.fill(0.0);
        for (tap, &sample) in window.iter().enumerate() {
            for (value, &weight) in target.iter_mut().zip(&weights[tap * BANDS..][..BANDS]) {
                *value += sample * weight;
            }
        }
    }
}

/// 8 通道 65 抽头综合滤波：输入 8 维向量常驻寄存器，每个抽头算一次点积后
/// 累加到对应的 pending 位置（两抽头并行掩盖归约延迟）。
#[inline]
fn accumulate_synthesis(weights: &[f32], input: &[f32], target: &mut [f32]) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use std::arch::aarch64::*;
        let xp = input.as_ptr();
        let x0 = vld1q_f32(xp);
        let x1 = vld1q_f32(xp.add(4));
        let wp = weights.as_ptr();
        let mut tap = 0_usize;
        while tap + 2 <= TAPS {
            let wa = wp.add(tap * BANDS);
            let wb = wp.add((tap + 1) * BANDS);
            let pa = vaddq_f32(vmulq_f32(x0, vld1q_f32(wa)), vmulq_f32(x1, vld1q_f32(wa.add(4))));
            let pb = vaddq_f32(vmulq_f32(x0, vld1q_f32(wb)), vmulq_f32(x1, vld1q_f32(wb.add(4))));
            target[tap] += vaddvq_f32(pa);
            target[tap + 1] += vaddvq_f32(pb);
            tap += 2;
        }
        if tap < TAPS {
            let wa = wp.add(tap * BANDS);
            let pa = vaddq_f32(vmulq_f32(x0, vld1q_f32(wa)), vmulq_f32(x1, vld1q_f32(wa.add(4))));
            target[tap] += vaddvq_f32(pa);
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for (tap, weights) in weights.as_chunks::<BANDS>().0.iter().enumerate() {
            let mut value = 0.0;
            for (&sample, &weight) in input.iter().zip(weights) {
                value += sample * weight;
            }
            target[tap] += value;
        }
    }
}

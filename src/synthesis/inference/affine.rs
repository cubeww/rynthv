//! Dense affine reference: y = W x, followed by an optional bias addition.

mod batch;
#[cfg(target_arch = "aarch64")]
mod neon;

use std::sync::Arc;

use super::matrix::{DenseMatrix, MatrixError, check_length};

pub const AFFINE_TYPE_ID: [u8; 16] = [
    0xff, 0xe7, 0x93, 0xdc, 0x27, 0x62, 0x4c, 0x3d, 0x31, 0xda, 0xe4, 0x51, 0x2f, 0x20, 0xf1, 0xc1,
];

/// CPU reference for the plain affine module.
///
/// Prepared weights and bias are shared by clones. The reference follows the
/// four-input accumulation grouping without fused multiply
/// adds; this is not a claim of bit identity with every SIMD or batch backend.
#[derive(Clone)]
pub struct Affine {
    matrix: DenseMatrix,
    bias: Option<Arc<[f32]>>,
}

impl Affine {
    pub fn new(matrix: DenseMatrix, bias: Option<Arc<[f32]>>) -> Result<Self, MatrixError> {
        if let Some(bias) = &bias {
            check_length("affine bias", matrix.rows(), bias.len())?;
        }
        Ok(Self { matrix, bias })
    }

    pub fn input_channels(&self) -> usize {
        self.matrix.columns()
    }

    pub fn output_channels(&self) -> usize {
        self.matrix.rows()
    }

    pub fn matrix(&self) -> &DenseMatrix {
        &self.matrix
    }

    pub fn bias(&self) -> Option<&[f32]> {
        self.bias.as_deref()
    }

    /// Accumulating dense operation. Existing output is
    /// the initial accumulator; the optional bias is added after the dot product.
    pub fn execute_accumulate(&self, input: &[f32], output: &mut [f32]) -> Result<(), MatrixError> {
        check_length("affine input", self.input_channels(), input.len())?;
        check_length("affine output", self.output_channels(), output.len())?;
        #[cfg(target_arch = "aarch64")]
        {
            let k = self.input_channels();
            let channels = self.output_channels();
            let bias = self.bias.as_deref();
            let mut channel = 0usize;
            while channel + 4 <= channels {
                let rows = [
                    self.matrix.row(channel),
                    self.matrix.row(channel + 1),
                    self.matrix.row(channel + 2),
                    self.matrix.row(channel + 3),
                ];
                // SAFETY: NEON 是 aarch64 基线能力；行与输入长度已校验。
                let sums = unsafe { neon::rows4_single(rows, input, k) };
                for (offset, sum) in sums.into_iter().enumerate() {
                    let index = channel + offset;
                    let mut value = output[index] + sum;
                    if let Some(bias) = bias {
                        value += bias[index];
                    }
                    output[index] = value;
                }
                channel += 4;
            }
            while channel < channels {
                let mut value = baseline_dot_from(self.matrix.row(channel), input, output[channel]);
                if let Some(bias) = bias {
                    value += bias[channel];
                }
                output[channel] = value;
                channel += 1;
            }
            return Ok(());
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            for (channel, target) in output.iter_mut().enumerate() {
                let mut value = baseline_dot_from(self.matrix.row(channel), input, *target);
                if let Some(bias) = &self.bias {
                    value += bias[channel];
                }
                *target = value;
            }
            Ok(())
        }
    }

    pub fn execute(&self, input: &[f32], output: &mut [f32]) -> Result<(), MatrixError> {
        self.execute_batch(input, output, 1)
    }

    /// Input and output are contiguous frames, each with its channel dimension.
    /// Both complete shapes are validated before writing any output.
    pub fn execute_batch(
        &self,
        input: &[f32],
        output: &mut [f32],
        frames: usize,
    ) -> Result<(), MatrixError> {
        // Single-frame calls form the inner recurrent/sample loops. Timing each
        // matrix there would distort their enclosing GRU/sampling measurement.
        #[cfg(feature = "synth-profile")]
        let _profile = (frames > 1).then(|| crate::synthesis::profiling::span("op.affine.batch"));
        let inputs = frames
            .checked_mul(self.input_channels())
            .ok_or(MatrixError::InvalidShape)?;
        let outputs = frames
            .checked_mul(self.output_channels())
            .ok_or(MatrixError::InvalidShape)?;
        check_length("affine input", inputs, input.len())?;
        check_length("affine output", outputs, output.len())?;
        self.execute_frames(input, output, frames)
    }
}

fn baseline_dot(weights: &[f32], input: &[f32]) -> f32 {
    baseline_dot_from(weights, input, 0.0)
}

/// aarch64（手机目标）：8 路 NEON FMA 点积，双累加器掩盖 FMA 延迟。
/// 浮点归约顺序与标量参考不同，误差在 1e-6 量级，不影响听感。
#[cfg(target_arch = "aarch64")]
fn baseline_dot_from(weights: &[f32], input: &[f32], sum: f32) -> f32 {
    use std::arch::aarch64::*;
    let n = weights.len().min(input.len());
    // SAFETY: NEON 是 aarch64 基线能力；只在 n 范围内读取两侧切片。
    unsafe {
        let wp = weights.as_ptr();
        let xp = input.as_ptr();
        let mut acc0 = vdupq_n_f32(0.0);
        let mut acc1 = vdupq_n_f32(0.0);
        let mut i = 0_usize;
        while i + 8 <= n {
            acc0 = vfmaq_f32(acc0, vld1q_f32(wp.add(i)), vld1q_f32(xp.add(i)));
            acc1 = vfmaq_f32(acc1, vld1q_f32(wp.add(i + 4)), vld1q_f32(xp.add(i + 4)));
            i += 8;
        }
        while i + 4 <= n {
            acc0 = vfmaq_f32(acc0, vld1q_f32(wp.add(i)), vld1q_f32(xp.add(i)));
            i += 4;
        }
        let mut result = vaddvq_f32(vaddq_f32(acc0, acc1)) + sum;
        while i < n {
            result += *wp.add(i) * *xp.add(i);
            i += 1;
        }
        result
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn baseline_dot_from(weights: &[f32], input: &[f32], mut sum: f32) -> f32 {
    let mut chunks = weights
        .as_chunks::<4>()
        .0
        .iter()
        .zip(input.as_chunks::<4>().0.iter());
    for (weights, input) in &mut chunks {
        let p0 = weights[0] * input[0];
        let p1 = weights[1] * input[1];
        let p2 = weights[2] * input[2];
        let p3 = weights[3] * input[3];
        // Preserve this four-input grouping to keep floating-point rounding stable.
        sum = p3 + ((p2 + p1) + (p0 + sum));
    }
    let tail = weights.len() / 4 * 4;
    for (&weight, &value) in weights[tail..].iter().zip(&input[tail..]) {
        sum += weight * value;
    }
    sum
}

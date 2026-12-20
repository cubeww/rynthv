//! Rational sigmoid and SiLU activation kernels.
//!
//! The scalar path uses division; the four-lane SSE path refines a reciprocal
//! estimate. Their rounding can differ, as can implementations that use FMA.

use super::InferenceError;

pub const SIGMOID_TYPE_ID: [u8; 16] = [
    0x03, 0xaa, 0x2a, 0x4f, 0x90, 0xf5, 0xbc, 0x15, 0xf1, 0x04, 0xcc, 0xca, 0x8e, 0x04, 0x6d, 0x77,
];
pub const SILU_TYPE_ID: [u8; 16] = [
    0x2a, 0x79, 0xa4, 0xa9, 0x12, 0xc7, 0x78, 0x99, 0xed, 0x8d, 0x45, 0xdd, 0xc5, 0x59, 0xe1, 0xf8,
];

// Keep the rounded float32 coefficients exact; substituting integer or f64
// coefficients changes intermediate rounding.
const NUMERATOR: [f32; 11] = [
    f32::from_bits(0x4304_0000),
    f32::from_bits(0x4606_1000),
    f32::from_bits(0x48af_f500),
    f32::from_bits(0x4b24_f5b0),
    f32::from_bits(0x4d66_f190),
    f32::from_bits(0x4f75_60a9),
    f32::from_bits(0x5145_2dac),
    f32::from_bits(0x52ea_263d),
    f32::from_bits(0x5443_1fdd),
    f32::from_bits(0x554c_e175),
    f32::from_bits(0x55cc_e175),
];
const DENOMINATOR: [f32; 6] = [
    f32::from_bits(0x4384_0000),
    f32::from_bits(0x492f_f500),
    f32::from_bits(0x4de6_f190),
    f32::from_bits(0x51c5_2dac),
    f32::from_bits(0x54c3_1fdd),
    f32::from_bits(0x564c_e175),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationOperator {
    Sigmoid,
    Silu,
}

impl ActivationOperator {
    pub fn from_type_id(type_id: [u8; 16]) -> Result<Self, InferenceError> {
        match type_id {
            SIGMOID_TYPE_ID => Ok(Self::Sigmoid),
            SILU_TYPE_ID => Ok(Self::Silu),
            _ => Err(InferenceError::UnsupportedModule(type_id)),
        }
    }

    /// Scalar remainder formula, independent of the slice length.
    /// It intentionally differs from the four-lane SSE path at some roundings.
    pub fn execute_reference(
        self,
        input: &[f32],
        output: &mut [f32],
    ) -> Result<(), InferenceError> {
        check_lengths(input, output)?;
        self.scalar_remainder(input, output);
        Ok(())
    }

    /// Non-overlapping baseline kernel: four-element SSE batches,
    /// followed by scalar division for the remaining zero to three elements.
    /// SSE is mandatory on x86_64; the caller's floating-point environment is
    /// preserved, so this assumes the normal round-to-nearest environment.
    #[cfg(target_arch = "x86_64")]
    pub fn execute_baseline(self, input: &[f32], output: &mut [f32]) -> Result<(), InferenceError> {
        check_lengths(input, output)?;
        let vector_len = input.len() / 4 * 4;
        for (source, target) in input[..vector_len]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(output[..vector_len].as_chunks_mut::<4>().0.iter_mut())
        {
            // SAFETY: x86_64 has SSE; both chunks contain exactly four f32
            // elements. Unaligned loads/stores are used and the Rust borrows
            // ensure input/output do not overlap.
            unsafe { self.sse_four(source.as_ptr(), target.as_mut_ptr()) };
        }
        self.scalar_remainder(&input[vector_len..], &mut output[vector_len..]);
        Ok(())
    }

    /// aarch64 版本：与标量参考同一组有理多项式系数，四条 NEON 通道一次
    /// 算 4 个元素（Horner 用 FMA 合并乘加，误差 1e-6 量级）。
    #[cfg(target_arch = "aarch64")]
    pub fn execute_baseline(self, input: &[f32], output: &mut [f32]) -> Result<(), InferenceError> {
        check_lengths(input, output)?;
        let vector_len = input.len() / 4 * 4;
        // SAFETY: NEON 是 aarch64 基线能力；两个切片长度相等且各处理 4 个元素。
        unsafe {
            let mut index = 0usize;
            while index < vector_len {
                let x = vld1q_f32(input.as_ptr().add(index));
                let sigmoid = neon_sigmoid(x);
                let result = match self {
                    Self::Sigmoid => sigmoid,
                    Self::Silu => vmulq_f32(sigmoid, x),
                };
                vst1q_f32(output.as_mut_ptr().add(index), result);
                index += 4;
            }
        }
        self.scalar_remainder(&input[vector_len..], &mut output[vector_len..]);
        Ok(())
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub fn execute_baseline(self, input: &[f32], output: &mut [f32]) -> Result<(), InferenceError> {
        self.execute_reference(input, output)
    }

    fn scalar_remainder(self, input: &[f32], output: &mut [f32]) {
        for (&value, target) in input.iter().zip(output.iter_mut()) {
            let sigmoid = sigmoid_reference(value);
            *target = match self {
                Self::Sigmoid => sigmoid,
                Self::Silu => sigmoid * value,
            };
        }
    }

    #[cfg(target_arch = "x86_64")]
    unsafe fn sse_four(self, input: *const f32, output: *mut f32) {
        use std::arch::x86_64::{
            _mm_add_ps, _mm_loadu_ps, _mm_max_ps, _mm_min_ps, _mm_mul_ps, _mm_rcp_ps, _mm_set1_ps,
            _mm_setzero_ps, _mm_storeu_ps, _mm_sub_ps,
        };

        // SAFETY: the enclosing function's caller guarantees four readable /
        // writable elements, and every intrinsic here requires only SSE.
        unsafe {
            let x = _mm_loadu_ps(input);
            let z = _mm_mul_ps(x, x);
            let mut numerator = _mm_add_ps(x, _mm_set1_ps(NUMERATOR[0]));
            for coefficient in &NUMERATOR[1..] {
                numerator = _mm_add_ps(_mm_mul_ps(numerator, x), _mm_set1_ps(*coefficient));
            }
            let mut denominator = _mm_mul_ps(z, _mm_set1_ps(DENOMINATOR[0]));
            denominator = _mm_add_ps(denominator, _mm_set1_ps(DENOMINATOR[1]));
            for coefficient in &DENOMINATOR[2..] {
                denominator = _mm_add_ps(_mm_mul_ps(denominator, z), _mm_set1_ps(*coefficient));
            }
            // Keep these operations separate: division or FMA changes the
            // result and the behaviour on overflow/underflow.
            let reciprocal = _mm_rcp_ps(denominator);
            let estimate = _mm_mul_ps(numerator, reciprocal);
            let residual = _mm_sub_ps(numerator, _mm_mul_ps(denominator, estimate));
            let refined = _mm_add_ps(_mm_mul_ps(residual, reciprocal), estimate);
            let sigmoid = _mm_min_ps(_mm_max_ps(refined, _mm_setzero_ps()), _mm_set1_ps(1.0));
            let result = match self {
                Self::Sigmoid => sigmoid,
                Self::Silu => _mm_mul_ps(sigmoid, x),
            };
            _mm_storeu_ps(output, result);
        }
    }
}

fn check_lengths(input: &[f32], output: &[f32]) -> Result<(), InferenceError> {
    if input.len() != output.len() {
        return Err(InferenceError::LengthMismatch {
            input: input.len(),
            output: output.len(),
        });
    }
    Ok(())
}

fn sigmoid_reference(x: f32) -> f32 {
    let mut numerator = x + NUMERATOR[0];
    for coefficient in &NUMERATOR[1..] {
        numerator = numerator * x + coefficient;
    }
    let z = x * x;
    let mut denominator = z * DENOMINATOR[0] + DENOMINATOR[1];
    for coefficient in &DENOMINATOR[2..] {
        denominator = denominator * z + coefficient;
    }
    let ratio = numerator / denominator;
    // MAXSS(value, +0) then MINSS(value, +1): a NaN ratio becomes positive
    // zero. f32::clamp would preserve NaN and is therefore incorrect here.
    let nonnegative = if ratio > 0.0 { ratio } else { 0.0 };
    if nonnegative < 1.0 { nonnegative } else { 1.0 }
}


// ---------------------------------------------------------------------------
// aarch64 NEON 逐元素核：sigmoid / silu / tanh / 门控激活
// ---------------------------------------------------------------------------

#[cfg(target_arch = "aarch64")]
use std::arch::aarch64::*;

/// 与标量参考同一组系数（NUMERATOR / DENOMINATOR）的四通道有理 sigmoid。
#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn neon_sigmoid(x: float32x4_t) -> float32x4_t {
    // 极大输入下多项式会溢出成 inf/inf；夹到 ±80 后 sigmoid 仍是精确的 0 / 1。
    let x = vminq_f32(vmaxq_f32(x, vdupq_n_f32(-80.0)), vdupq_n_f32(80.0));
    let mut numerator = vaddq_f32(x, vdupq_n_f32(NUMERATOR[0]));
    for coefficient in &NUMERATOR[1..] {
        numerator = vfmaq_f32(vdupq_n_f32(*coefficient), numerator, x);
    }
    let z = vmulq_f32(x, x);
    let mut denominator = vfmaq_f32(vdupq_n_f32(DENOMINATOR[1]), z, vdupq_n_f32(DENOMINATOR[0]));
    for coefficient in &DENOMINATOR[2..] {
        denominator = vfmaq_f32(vdupq_n_f32(*coefficient), denominator, z);
    }
    let ratio = vdivq_f32(numerator, denominator);
    vminq_f32(vmaxq_f32(ratio, vdupq_n_f32(0.0)), vdupq_n_f32(1.0))
}

/// tanh(x) = 2·sigmoid(2x) − 1，最大误差约 1e-6；|x| > 10 时 tanh 在 f32 下
/// 已经是 ±1，先夹住避免 2x 进入多项式的溢出区。
#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn neon_tanh(x: float32x4_t) -> float32x4_t {
    let clamped = vminq_f32(vmaxq_f32(x, vdupq_n_f32(-10.0)), vdupq_n_f32(10.0));
    let doubled = vaddq_f32(clamped, clamped);
    let sigmoid = neon_sigmoid(doubled);
    let twice = vsubq_f32(vaddq_f32(sigmoid, sigmoid), vdupq_n_f32(1.0));
    vminq_f32(vmaxq_f32(twice, vdupq_n_f32(-1.0)), vdupq_n_f32(1.0))
}

/// 原地逐元素 tanh（GRU 候选激活、Tanh 模块等共用）。长度必须相等。
pub fn tanh_into(input: &[f32], output: &mut [f32]) {
    assert_eq!(input.len(), output.len());
    #[cfg(target_arch = "aarch64")]
    {
        let vector_len = input.len() / 4 * 4;
        // SAFETY: NEON 是基线能力；两侧切片等长且每轮处理 4 个元素。
        unsafe {
            let mut index = 0usize;
            while index < vector_len {
                let x = vld1q_f32(input.as_ptr().add(index));
                vst1q_f32(output.as_mut_ptr().add(index), neon_tanh(x));
                index += 4;
            }
        }
        for (value, target) in input[vector_len..].iter().zip(&mut output[vector_len..]) {
            *target = value.tanh();
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for (value, target) in input.iter().zip(output.iter_mut()) {
            *target = value.tanh();
        }
    }
}

/// 门控激活：out = tanh(signal) * sigmoid(gate)。三侧切片等长。
/// 取代此前逐元素调用平台 libm tanh 的标量循环。
pub fn gated_tanh_sigmoid(signal: &[f32], gate: &[f32], output: &mut [f32]) {
    assert_eq!(signal.len(), gate.len());
    assert_eq!(signal.len(), output.len());
    #[cfg(target_arch = "aarch64")]
    {
        let vector_len = signal.len() / 4 * 4;
        // SAFETY: NEON 是基线能力；三侧切片等长且每轮处理 4 个元素。
        unsafe {
            let mut index = 0usize;
            while index < vector_len {
                let s = vld1q_f32(signal.as_ptr().add(index));
                let g = vld1q_f32(gate.as_ptr().add(index));
                let result = vmulq_f32(neon_tanh(s), neon_sigmoid(g));
                vst1q_f32(output.as_mut_ptr().add(index), result);
                index += 4;
            }
        }
        for index in vector_len..signal.len() {
            output[index] = signal[index].tanh() * sigmoid_reference(gate[index]);
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        for index in 0..signal.len() {
            output[index] = signal[index].tanh() * sigmoid_reference(gate[index]);
        }
    }
}

//! aarch64 版打包卷积内核，与 `sse2.rs` 一一对应。
//!
//! 把 x86-64 的 8 通道打包（两个 __m128）映射成两个 float32x4_t。
//! aarch64 上用 FMA（vfmaq_f32）并把相邻 tap 拆成两路独立累加器掩盖延迟，
//! 结果与 SSE2 标量顺序有 1e-6 量级浮点差异，换来接近 2 倍的乘加吞吐。
//! NEON 是 aarch64 的基线，不需要运行时探测。

use std::arch::aarch64::{
    float32x4_t, vaddq_f32, vdupq_n_f32, vfmaq_f32, vld1q_f32, vst1q_f32,
};

#[derive(Clone, Copy)]
pub(super) struct Output {
    low: float32x4_t,
    high: float32x4_t,
}

impl Output {
    #[inline(always)]
    pub(super) fn zero() -> Self {
        // SAFETY: vdupq_n_f32 不访问内存，NEON 是 aarch64 基线能力。
        unsafe {
            Self {
                low: vdupq_n_f32(0.0),
                high: vdupq_n_f32(0.0),
            }
        }
    }

    #[inline(always)]
    pub(super) fn load(values: &[f32]) -> Self {
        debug_assert!(values.len() <= 8);
        let mut padded = [0.0; 8];
        let source = if values.len() == 8 {
            values
        } else {
            padded[..values.len()].copy_from_slice(values);
            &padded
        };
        // SAFETY: source 至少有 8 个可读 f32；vld1q_f32 无对齐要求，
        // 尾部 lane 不会读到相邻帧的数据。
        unsafe {
            Self {
                low: vld1q_f32(source.as_ptr()),
                high: vld1q_f32(source.as_ptr().add(4)),
            }
        }
    }

    #[inline(always)]
    pub(super) fn store(self, values: &mut [f32]) {
        debug_assert!(values.len() <= 8);
        let mut padded = [0.0; 8];
        let target = if values.len() == 8 {
            &mut *values
        } else {
            &mut padded
        };
        // SAFETY: target 至少有 8 个可写 f32，vst1q_f32 无对齐要求。
        unsafe {
            vst1q_f32(target.as_mut_ptr(), self.low);
            vst1q_f32(target.as_mut_ptr().add(4), self.high);
        }
        if values.len() != 8 {
            values.copy_from_slice(&padded[..values.len()]);
        }
    }

    #[inline(always)]
    pub(super) fn add(&mut self, value: Self) {
        // SAFETY: 纯寄存器运算，不解引用内存。
        unsafe {
            self.low = vaddq_f32(self.low, value.low);
            self.high = vaddq_f32(self.high, value.high);
        }
    }
}

#[inline(always)]
pub(super) fn accumulate_one(weights: &[f32], source: &[f32], sum: &mut Output) {
    debug_assert_eq!(weights.len() / 8, source.len());
    let chunks = weights.as_chunks::<8>().0;
    // SAFETY: 每个权重块有 8 个可读 f32；sample 来自安全迭代器；NEON 是基线能力。
    unsafe {
        let mut low0 = vdupq_n_f32(0.0);
        let mut high0 = vdupq_n_f32(0.0);
        let mut low1 = vdupq_n_f32(0.0);
        let mut high1 = vdupq_n_f32(0.0);
        let mut iter = chunks.iter().zip(source);
        loop {
            let Some((weights, &a)) = iter.next() else { break };
            let av = vdupq_n_f32(a);
            low0 = vfmaq_f32(low0, vld1q_f32(weights.as_ptr()), av);
            high0 = vfmaq_f32(high0, vld1q_f32(weights.as_ptr().add(4)), av);
            let Some((weights, &b)) = iter.next() else { break };
            let bv = vdupq_n_f32(b);
            low1 = vfmaq_f32(low1, vld1q_f32(weights.as_ptr()), bv);
            high1 = vfmaq_f32(high1, vld1q_f32(weights.as_ptr().add(4)), bv);
        }
        sum.low = vaddq_f32(sum.low, vaddq_f32(low0, low1));
        sum.high = vaddq_f32(sum.high, vaddq_f32(high0, high1));
    }
}

#[inline(always)]
pub(super) fn accumulate_four(weights: &[f32], source: [&[f32]; 4], sums: &mut [Output; 4]) {
    debug_assert!(source.iter().all(|row| row.len() == weights.len() / 8));
    // SAFETY: 每个权重块提供两个四元素向量；输入样本来自安全切片迭代器。
    unsafe {
        let rows = weights
            .as_chunks::<8>()
            .0
            .iter()
            .zip(source[0])
            .zip(source[1])
            .zip(source[2])
            .zip(source[3]);
        for ((((weights, &a), &b), &c), &d) in rows {
            let low = vld1q_f32(weights.as_ptr());
            let high = vld1q_f32(weights.as_ptr().add(4));
            let a = vdupq_n_f32(a);
            sums[0].low = vfmaq_f32(sums[0].low, low, a);
            sums[0].high = vfmaq_f32(sums[0].high, high, a);
            let b = vdupq_n_f32(b);
            sums[1].low = vfmaq_f32(sums[1].low, low, b);
            sums[1].high = vfmaq_f32(sums[1].high, high, b);
            let c = vdupq_n_f32(c);
            sums[2].low = vfmaq_f32(sums[2].low, low, c);
            sums[2].high = vfmaq_f32(sums[2].high, high, c);
            let d = vdupq_n_f32(d);
            sums[3].low = vfmaq_f32(sums[3].low, low, d);
            sums[3].high = vfmaq_f32(sums[3].high, high, d);
        }
    }
}

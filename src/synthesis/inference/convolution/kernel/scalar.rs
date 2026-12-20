//! 通用标量内核：给既没有 x86-64 SSE2、也没有 aarch64 NEON 的目标兜底
//! （例如 32 位 ARM、wasm）。累加顺序与向量版完全相同，结果逐位一致。

#[derive(Clone, Copy)]
pub(super) struct Output {
    values: [f32; 8],
}

impl Output {
    #[inline(always)]
    pub(super) fn zero() -> Self {
        Self { values: [0.0; 8] }
    }

    #[inline(always)]
    pub(super) fn load(values: &[f32]) -> Self {
        debug_assert!(values.len() <= 8);
        let mut lanes = [0.0; 8];
        lanes[..values.len()].copy_from_slice(values);
        Self { values: lanes }
    }

    #[inline(always)]
    pub(super) fn store(self, values: &mut [f32]) {
        debug_assert!(values.len() <= 8);
        values.copy_from_slice(&self.values[..values.len()]);
    }

    #[inline(always)]
    pub(super) fn add(&mut self, value: Self) {
        for (lane, addend) in self.values.iter_mut().zip(value.values) {
            *lane += addend;
        }
    }
}

#[inline(always)]
pub(super) fn accumulate_one(weights: &[f32], source: &[f32], sum: &mut Output) {
    debug_assert_eq!(weights.len() / 8, source.len());
    for (weights, &sample) in weights.as_chunks::<8>().0.iter().zip(source) {
        for (lane, weight) in sum.values.iter_mut().zip(weights) {
            *lane += weight * sample;
        }
    }
}

#[inline(always)]
pub(super) fn accumulate_four(weights: &[f32], source: [&[f32]; 4], sums: &mut [Output; 4]) {
    debug_assert!(source.iter().all(|row| row.len() == weights.len() / 8));
    let rows = weights
        .as_chunks::<8>()
        .0
        .iter()
        .zip(source[0])
        .zip(source[1])
        .zip(source[2])
        .zip(source[3]);
    for ((((weights, &a), &b), &c), &d) in rows {
        for (index, sample) in [a, b, c, d].into_iter().enumerate() {
            for (lane, weight) in sums[index].values.iter_mut().zip(weights) {
                *lane += weight * sample;
            }
        }
    }
}
//! Parallelize independent frames, retaining the reduction order of every dot.

use super::{Affine, MatrixError, baseline_dot};
use crate::synthesis::{
    execution::{self, Cancellation},
    inference::parallel,
};
use rayon::prelude::*;

// 手机是 4 大核 + 4 小核，池上限 4。原来 2M MAC 才开并行，音高网络里
// 32×32、64×64 这一档的层（每帧 1K–4K MAC、整句上百万）全被挡在门外，
// 只能单线程跑。降一档让中等层也吃到多核，分块仍按帧切、归约顺序不变。
const MIN_PARALLEL_MACS: usize = 768 * 1024;
const MIN_TASK_MACS: usize = 96 * 1024;

impl Affine {
    pub(super) fn execute_frames(
        &self,
        input: &[f32],
        output: &mut [f32],
        frames: usize,
    ) -> Result<(), MatrixError> {
        // GRU/sample loops call one frame at a time. Keep them free of pool
        // dispatch and per-call TLS cloning; their outer loops check cancellation.
        if frames < 8 {
            return self.execute_block(input, output, None);
        }
        let cancellation = execution::current();
        let macs = self.input_channels().saturating_mul(self.output_channels());
        if frames.saturating_mul(macs) < MIN_PARALLEL_MACS {
            return self.execute_block(input, output, cancellation.as_ref());
        }
        let pool = parallel::pool().map_err(MatrixError::Parallel)?;
        let grain = frames
            .div_ceil(pool.current_num_threads() * 2)
            .max(MIN_TASK_MACS.div_ceil(macs))
            .min(frames);
        if pool.current_num_threads() == 1 || grain == frames {
            return self.execute_block(input, output, cancellation.as_ref());
        }
        #[cfg(feature = "synth-profile")]
        let work = crate::synthesis::profiling::parallel_work("kernel.affine.blocks");
        pool.install(|| {
            output
                .par_chunks_mut(grain * self.output_channels())
                .enumerate()
                .try_for_each(|(index, target)| {
                    let first = index * grain * self.input_channels();
                    let count = target.len() / self.output_channels() * self.input_channels();
                    #[cfg(feature = "synth-profile")]
                    return work.measure(|| {
                        self.execute_block(
                            &input[first..first + count],
                            target,
                            cancellation.as_ref(),
                        )
                    });
                    #[cfg(not(feature = "synth-profile"))]
                    self.execute_block(&input[first..first + count], target, cancellation.as_ref())
                })
        })
    }

    /// aarch64：4 帧一组的权重复用内核，单帧时一次算 4 行。
    #[cfg(target_arch = "aarch64")]
    fn execute_block(
        &self,
        input: &[f32],
        output: &mut [f32],
        cancellation: Option<&Cancellation>,
    ) -> Result<(), MatrixError> {
        use super::neon;
        let k = self.input_channels();
        let n = self.output_channels();
        let frames = input.len() / k;
        let bias = self.bias.as_deref();
        let mut f = 0usize;
        while f + 4 <= frames {
            if cancellation.is_some_and(Cancellation::is_cancelled) {
                return Err(MatrixError::Cancelled);
            }
            let x0 = &input[f * k..(f + 1) * k];
            let x1 = &input[(f + 1) * k..(f + 2) * k];
            let x2 = &input[(f + 2) * k..(f + 3) * k];
            let x3 = &input[(f + 3) * k..(f + 4) * k];
            let mut r = 0usize;
            while r + 4 <= n {
                let rows = [
                    self.matrix.row(r),
                    self.matrix.row(r + 1),
                    self.matrix.row(r + 2),
                    self.matrix.row(r + 3),
                ];
                // SAFETY: NEON 是 aarch64 基线能力；行宽与输入宽度都已校验为 k。
                let sums = unsafe { neon::block_4x4(rows, [x0, x1, x2, x3], k) };
                for row in 0..4 {
                    let add = bias.map_or(0.0, |bias| bias[r + row]);
                    for frame in 0..4 {
                        output[(f + frame) * n + r + row] = sums[row * 4 + frame] + add;
                    }
                }
                r += 4;
            }
            while r < n {
                let weight = self.matrix.row(r);
                let add = bias.map_or(0.0, |bias| bias[r]);
                for (frame, frame_values) in [x0, x1, x2, x3].iter().enumerate() {
                    output[(f + frame) * n + r] = baseline_dot(weight, frame_values) + add;
                }
                r += 1;
            }
            f += 4;
        }
        while f < frames {
            if cancellation.is_some_and(Cancellation::is_cancelled) {
                return Err(MatrixError::Cancelled);
            }
            let x = &input[f * k..(f + 1) * k];
            let mut r = 0usize;
            while r + 4 <= n {
                let rows = [
                    self.matrix.row(r),
                    self.matrix.row(r + 1),
                    self.matrix.row(r + 2),
                    self.matrix.row(r + 3),
                ];
                // SAFETY: NEON 是 aarch64 基线能力；行宽与输入宽度都已校验为 k。
                let sums = unsafe { neon::rows4_single(rows, x, k) };
                for (offset, sum) in sums.into_iter().enumerate() {
                    let add = bias.map_or(0.0, |bias| bias[r + offset]);
                    output[f * n + r + offset] = sum + add;
                }
                r += 4;
            }
            while r < n {
                let add = bias.map_or(0.0, |bias| bias[r]);
                output[f * n + r] = baseline_dot(self.matrix.row(r), x) + add;
                r += 1;
            }
            f += 1;
        }
        Ok(())
    }

    #[cfg(not(target_arch = "aarch64"))]
    fn execute_block(
        &self,
        input: &[f32],
        output: &mut [f32],
        cancellation: Option<&Cancellation>,
    ) -> Result<(), MatrixError> {
        for (input, output) in input
            .chunks_exact(self.input_channels())
            .zip(output.chunks_exact_mut(self.output_channels()))
        {
            if cancellation.is_some_and(Cancellation::is_cancelled) {
                return Err(MatrixError::Cancelled);
            }
            for (channel, target) in output.iter_mut().enumerate() {
                let mut value = baseline_dot(self.matrix.row(channel), input);
                // Bias remains after the dot product, matching the scalar path.
                if let Some(bias) = &self.bias {
                    value += bias[channel];
                }
                *target = value;
            }
        }
        Ok(())
    }
}

//! The postfilter's independent `minstd_rand` / polar-normal stream.
//!
//! Only the integer seed persists between calls. The cached second normal
//! is local to each call; unlike the acoustic
//! sampler, this generator is neither PCG nor a persistent normal cache.
//!
//! SV2（AI 2）声码器另有逐帧种子模式，见 `compatible_noise.rs`。

use crate::synthesis::voice::{Result, VoiceError};

#[derive(Clone)]
pub(super) struct PostfilterNoise {
    state: u32,
    /// SV2 的逐帧种子源；`None` 时保持 SV1 的连续流。
    streamed: Option<super::compatible_noise::CompatibleNoise>,
    rows_per_frame: usize,
}

impl Default for PostfilterNoise {
    fn default() -> Self {
        Self {
            state: 1,
            streamed: None,
            rows_per_frame: 1,
        }
    }
}

impl PostfilterNoise {
    /// 切到 SV2 的逐帧种子模式，`rows_per_frame` 是一个声学帧里的频带行数。
    pub(super) fn set_streamed(&mut self, rows_per_frame: usize) {
        self.rows_per_frame = rows_per_frame.max(1);
        self.streamed = Some(super::compatible_noise::CompatibleNoise::streamed(
            self.rows_per_frame,
        ));
    }

    pub(super) fn append_frame_seeds(&mut self, seeds: &[u64]) -> Result<()> {
        self.streamed
            .as_mut()
            .ok_or_else(|| VoiceError::new("噪声源不是逐帧种子模式，不能追加种子"))?
            .append(seeds)
    }

    /// Reset the deterministic random stream to its initial seed.
    pub(super) fn reset(&mut self) {
        self.state = 1;
        if let Some(streamed) = &mut self.streamed {
            streamed.reset();
        }
    }

    /// Fill the noise portion of a process batch in frame/channel order.
    /// A final unconsumed pair member is discarded when this call returns,
    /// since normal-distribution state is local to the call. Eight bands
    /// make each frame even, so filling consecutive frames is identical
    /// to filling their concatenated batch.
    pub(super) fn fill(&mut self, output: &mut [f32]) -> Result<()> {
        if let Some(streamed) = &mut self.streamed {
            return streamed.fill(output);
        }
        for chunk in output.chunks_mut(2) {
            let [x, y] = self.pair();
            chunk[0] = x;
            if let Some(sample) = chunk.get_mut(1) {
                *sample = y;
            }
        }
        Ok(())
    }

    fn symmetric_uniform(&mut self) -> f32 {
        self.state = (u64::from(self.state) * 48_271 % 2_147_483_647) as u32;
        // Integer -> f32 precedes scaling by exactly 2^-31;
        // do not combine this in f64.
        let uniform = (self.state - 1) as f32 * f32::from_bits(0x3000_0000);
        uniform + uniform - 1.0
    }

    fn pair(&mut self) -> [f32; 2] {
        loop {
            let x = self.symmetric_uniform();
            let y = self.symmetric_uniform();
            let radius_squared = x * x + y * y;
            // A squared radius of exactly one is accepted.
            if radius_squared > 1.0 || radius_squared == 0.0 {
                continue;
            }
            let scale = ((radius_squared.ln() * -2.0) / radius_squared).sqrt();
            // Preserve pair order and normalize negative zero in each output.
            return [x * scale + 0.0, y * scale + 0.0];
        }
    }
}

//! SV2（AI 2）声码器的逐帧噪声源。
//!
//! SV1 的噪声是一条固定种子的 `minstd` 连续流；AI 2 的原版编辑器按声学帧给出
//! 种子（由音素文本派生），噪声因此在每个帧边界重新起算。这里照抄原版的 PCG
//! 派生方式，种子由上层按帧喂进来。

use std::collections::VecDeque;
use std::sync::Arc;

use crate::synthesis::voice::{Result, VoiceError};

const MULTIPLIER: u64 = 0x5851_f42d_4c95_7f2d;
const FRAME_INCREMENT: u64 = 0xda3e_39cb_94b9_5bdb;
const NORMAL_INCREMENT: u64 = 0x7fff_fffd;
const FIRST_FRAME_STATE: u64 = 0x08f5_dc87_e5c0_7d8a;
const BANDS: usize = 8;

#[derive(Clone)]
pub(super) struct CompatibleNoise {
    frame_state: u64,
    state: u64,
    rows_per_frame: usize,
    remaining: usize,
    seeds: Option<Arc<[u64]>>,
    frame: usize,
    queued: Option<VecDeque<u64>>,
}

impl CompatibleNoise {
    /// 固定种子模式：不用外部种子，只按帧递增内部状态（兼容声库用）。
    pub(super) fn new(rows_per_frame: usize) -> Self {
        Self {
            frame_state: FIRST_FRAME_STATE,
            state: 0,
            rows_per_frame: rows_per_frame.max(1),
            remaining: 0,
            seeds: None,
            frame: 0,
            queued: None,
        }
    }

    /// 流式种子模式：每帧的种子由 `append` 排队喂进来。
    pub(super) fn streamed(rows_per_frame: usize) -> Self {
        let mut noise = Self::new(rows_per_frame);
        noise.queued = Some(VecDeque::new());
        noise
    }

    pub(super) fn reset(&mut self) {
        let queued = self.queued.is_some();
        *self = Self::new(self.rows_per_frame);
        if queued {
            self.queued = Some(VecDeque::new());
        }
    }

    pub(super) fn append(&mut self, seeds: &[u64]) -> Result<()> {
        let queue = self
            .queued
            .as_mut()
            .ok_or_else(|| VoiceError::new("噪声源不是流式种子模式，不能追加种子"))?;
        queue.extend(seeds.iter().copied());
        Ok(())
    }

    /// 填满一个 8 频带的观测行。
    pub(super) fn fill(&mut self, output: &mut [f32]) -> Result<()> {
        if output.len() != BANDS {
            return Err(VoiceError::new("声码器后置滤波需要八频带"));
        }
        if self.remaining == 0 {
            self.state = if let Some(queue) = &mut self.queued {
                // 种子用尽不该让整首歌失败：退回内部推进状态，听感几乎无差别。
                queue.pop_front().unwrap_or(self.frame_state)
            } else if let Some(seeds) = &self.seeds {
                *seeds
                    .get(self.frame)
                    .ok_or_else(|| VoiceError::new("噪声种子时间轴提前结束"))?
            } else {
                self.frame_state
            };
            self.frame_state = self
                .frame_state
                .wrapping_mul(MULTIPLIER)
                .wrapping_add(FRAME_INCREMENT);
            self.frame += 1;
            self.remaining = self.rows_per_frame;
        }
        self.remaining -= 1;
        for (index, pair) in output.chunks_mut(2).enumerate() {
            let _ = index;
            pair.copy_from_slice(&self.pair());
        }
        Ok(())
    }

    fn word(&mut self) -> u32 {
        let old = self.state;
        self.state = old.wrapping_mul(MULTIPLIER).wrapping_add(NORMAL_INCREMENT);
        (((old >> 45) ^ (old >> 27)) as u32).rotate_right((old >> 59) as u32)
    }

    fn pair(&mut self) -> [f32; 2] {
        let (mut x, mut y, mut radius) = loop {
            let first = self.word();
            let second = self.word();
            let y = symmetric(second);
            if y == 0.0 {
                continue;
            }
            let x = symmetric(first);
            let radius = x * x + y * y;
            if x != 0.0 && radius < 1.0 {
                break (x, y, radius);
            }
        };
        let logarithm = if radius <= 0.0001 {
            let exponent = ((x.abs().max(y.abs()).to_bits() >> 23) & 0xff) as i32 - 127;
            let scale = 2.0_f32.powi(-exponent);
            x *= scale;
            y *= scale;
            radius = x * x + y * y;
            exponent as f32 * f32::from_bits(0x3fb1_7218) + radius.ln()
        } else {
            radius.ln()
        };
        let factor = (logarithm * -2.0 / radius).sqrt();
        [x * factor + 0.0, y * factor + 0.0]
    }
}

fn symmetric(word: u32) -> f32 {
    let uniform = (word >> 8) as f32 * f32::from_bits(0x3380_0000);
    uniform + uniform - 1.0
}
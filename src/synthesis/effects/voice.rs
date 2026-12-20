//! 立体声 → 四通道编码、效果链、再解码回立体声。
//!
//! 上游为歌声渲染维护主分量与气声分量两条并行效果链；本机歌声 PCM 只有
//! 一路立体声，因此只保留主分量处理，编码/解码与上游 `effects/voice.rs`
//! 完全一致（四通道含义：中间、侧向、纵深方向、高度方向）。

use super::{Configuration, Processor, room::Room};

pub(crate) fn encode_center(value: f32) -> [f32; 4] {
    #[cfg(target_arch = "x86_64")]
    let inverse = unsafe {
        use std::arch::x86_64::{_mm_cvtss_f32, _mm_rsqrt_ss, _mm_set_ss};
        _mm_cvtss_f32(_mm_rsqrt_ss(_mm_set_ss(1.0)))
    };
    #[cfg(not(target_arch = "x86_64"))]
    let inverse = 1.0_f32;
    let factor = (inverse * -0.5) * (inverse * inverse - 3.0);
    [value, 0.0, value * factor, 0.0]
}

pub(crate) fn encode_stereo(value: [f32; 2]) -> [f32; 4] {
    let center = (value[0] + value[1]) * 0.5;
    let mut encoded = encode_center(center);
    encoded[1] = (value[1] - value[0]) * 0.5;
    encoded
}

const BLOCK_FRAMES: usize = 4096;

pub struct VoiceProcessor {
    room: Option<Room>,
    primary: Processor,
}

impl VoiceProcessor {
    pub fn new(configuration: &Configuration) -> Self {
        Self {
            room: configuration.room.map(|p| Room::new(p, true)),
            primary: Processor::new(configuration),
        }
    }

    /// 原地处理四通道帧（已编码）。
    pub fn process_encoded(&mut self, frames: &mut [[f32; 4]]) {
        let _environment = super::floating_point::Guard::enter();
        if let Some(room) = &mut self.room {
            room.process(frames);
        }
        self.primary.process(frames);
    }

    /// 原地处理一段立体声帧。分块进行，避免长音频占用大量中间内存。
    pub fn process_stereo(&mut self, frames: &mut [[f32; 2]]) {
        let mut scratch: Vec<[f32; 4]> = Vec::with_capacity(BLOCK_FRAMES.min(frames.len()));
        for chunk in frames.chunks_mut(BLOCK_FRAMES) {
            scratch.clear();
            scratch.extend(chunk.iter().map(|&[left, right]| encode_stereo([left, right])));
            self.process_encoded(&mut scratch);
            for (decoded, output) in scratch.iter().zip(chunk.iter_mut()) {
                *output = self.decode(*decoded);
            }
        }
    }

    pub fn decode(&self, v: [f32; 4]) -> [f32; 2] {
        let z = if self.room.is_some() {
            v[3] * 0.5
        } else {
            v[3] * 0.0
        };
        let second = z + v[2] * 0.0;
        [second + (-v[1] + v[0]), second + (v[1] + v[0])]
    }

    pub fn room_enabled(&self) -> bool {
        self.room.is_some()
    }
}
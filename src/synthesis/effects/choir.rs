//! 齐唱：把一条歌声音轨叠成多声部。
//!
//! 上游把齐唱做在合成端（每个成员各渲染一遍，靠不同的重录种子让彼此不同）。
//! 本机声库没有重录种子，整句渲染一遍要几秒，叠 4 声部就是 4 倍开销；这里
//! 改用等价的听觉模型：把已渲染的干声按座位表复制若干份，每份带一点延迟
//! （座位前后距离）与缓慢的延迟摆动（各人不必完全同频），再按 1/√n 归一到
//! 单声部的电平。摆动带来细微的音高漂移，听感就是几个人一起唱，而不会像
//! 单纯复制那样出现梳状滤波。
//!
//! 座位参数沿用上游工程里的键名，桌面版工程里的齐唱设置可以直接读出来。

use crate::synthesis::audio::{ChannelLayout, RenderedAudio};
use serde_json::Value;

/// 齐唱设置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// 声部数（含原始声部），1 表示不叠加。
    pub stems: usize,
    /// 座位分离度（米），越大各声部时间差与音高漂移越明显。
    pub separation: f32,
    /// 座位随机种子。
    pub seed: u32,
}

impl Settings {
    /// 从 `mixer.choir`（或上游 `voice`）对象读取；未启用返回 `None`。
    pub fn read(value: &Value) -> Result<Option<Self>, String> {
        let Some(object) = value.as_object() else {
            return Ok(None);
        };
        let enabled = object.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let stems = object
            .get("stems")
            .or_else(|| object.get("choirNumStems"))
            .and_then(Value::as_i64)
            .unwrap_or(1);
        let separation = object
            .get("separation")
            .or_else(|| object.get("choirSeatingSeparation"))
            .and_then(Value::as_f64)
            .unwrap_or(0.7);
        let seed = object
            .get("seed")
            .or_else(|| object.get("choirSeatingSeed"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if !(-1..=64).contains(&stems) {
            return Err("齐唱声部数必须在 1 到 16 之间".into());
        }
        if !separation.is_finite() || !(0.0..=4.0).contains(&separation) {
            return Err("齐唱分离度必须在 0 到 4 米之间".into());
        }
        let settings = Self {
            stems: stems.clamp(1, 16) as usize,
            separation: separation as f32,
            seed: seed.rem_euclid(1 << 31) as u32,
        };
        Ok((enabled && settings.stems > 1).then_some(settings))
    }

    /// 某个声部的延迟（毫秒）、摆幅（毫秒）与摆动频率（赫兹）。
    fn seat(&self, index: usize) -> (f32, f32, f32) {
        if index == 0 {
            return (0.0, 0.0, 0.0);
        }
        let mut state = (self.seed.wrapping_mul(0x9e37_79b9))
            .wrapping_add((index as u32).wrapping_mul(0x85eb_ca6b))
            .wrapping_add(0x1656_67b1);
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 8) as f32 / 16_777_216.0
        };
        // 分离度 0.7 米约合 8 毫秒的座位差；再叠一点随机，避免整齐的梳状滤波。
        let spread = 4.0 + self.separation * 9.0;
        let delay = spread * (0.55 + 0.7 * next());
        let depth = 0.9 + 0.5 * self.separation * next();
        let rate = 0.11 + 0.22 * next();
        (delay, depth, rate)
    }

    /// 平均延迟（毫秒）：用来把整组声部对齐回原来的时间点，避免整体后移。
    fn center(&self) -> f32 {
        let total: f32 = (1..self.stems).map(|seat| self.seat(seat).0).sum();
        if self.stems > 1 {
            total / (self.stems - 1) as f32
        } else {
            0.0
        }
    }
}

/// 把干声叠成齐唱；`offset` 是该段在整轨里的起始帧号，用来接续摆动相位。
pub fn apply(
    audio: &RenderedAudio,
    settings: Settings,
    offset: usize,
) -> Result<RenderedAudio, String> {
    if settings.stems <= 1 {
        return Ok(audio.clone());
    }
    let channels = audio.layout().channels();
    let frames = audio.frames();
    let rate = audio.sample_rate() as f32;
    let source = audio.samples();
    let mut output = vec![0.0f32; source.len()];
    let gain = 1.0 / (settings.stems as f32).sqrt();
    let center = settings.center();
    // 第 0 声部就是干声，其余声部按座位表延迟并摆动。
    for channel in 0..channels {
        for frame in 0..frames {
            output[frame * channels + channel] += source[frame * channels + channel] * gain;
        }
    }
    for seat in 1..settings.stems {
        let (delay, depth, rate_hz) = settings.seat(seat);
        let base = (delay - center) * rate / 1000.0;
        let swing = depth * rate / 1000.0;
        let step = std::f32::consts::TAU * rate_hz / rate;
        let phase = (offset as f32) * step;
        for frame in 0..frames {
            let position =
                frame as f32 - base - swing * (phase + frame as f32 * step).sin();
            let index = position.floor();
            let fraction = position - index;
            if index + 1.0 < 0.0 {
                continue;
            }
            let left = (index.max(0.0) as usize).min(frames - 1);
            let right = (left + 1).min(frames - 1);
            for channel in 0..channels {
                let from = source[left * channels + channel];
                let to = source[right * channels + channel];
                let value = from + (to - from) * fraction.clamp(0.0, 1.0);
                output[frame * channels + channel] += value * gain;
            }
        }
    }
    let start = audio.start_seconds();
    let layout = if channels == 2 {
        ChannelLayout::Stereo
    } else {
        ChannelLayout::Mono
    };
    RenderedAudio::new(audio.sample_rate(), start, layout, output)
        .map_err(|error| format!("齐唱处理失败：{error}"))
}

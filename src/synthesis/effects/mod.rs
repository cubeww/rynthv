//! 轨道效果链：空间声学（房间）、均衡、压缩、混响。
//!
//! 实现移植自上游 RynthV 的 `synthesis/effects`（房角反射路径、TPT 状态变量
//! 滤波器、反馈延迟网络混响、前馈压缩器）。本移植版本只处理单路立体声
//! PCM：先把左右声道编码成四通道中间/侧向 + 方向向量，经过效果链后再解码
//! 回立体声。

pub mod choir;
pub mod compressor;
mod configuration;
pub(crate) mod floating_point;
pub mod equalizer;
pub mod reverb;
pub mod room;
pub mod voice;

pub use choir::Settings as Choir;
pub use configuration::Configuration;
pub use voice::VoiceProcessor;
pub(crate) use voice::encode_stereo;

use crate::synthesis::audio::{ChannelLayout, RenderedAudio};

/// 与上游一致的效果延迟尾部长度（48 kHz 帧数）：0.5 秒基础 + 混响衰减时间。
pub fn tail(configuration: &Configuration) -> usize {
    (24_000 + configuration.reverb.map_or(0, |p| (p.decay * 48_000.0) as usize)).min(960_000)
}

/// 均衡 → 压缩 → 混响 的串联处理器。四个通道分别独立维护状态。
pub struct Processor {
    equalizer: Vec<equalizer::Filter>,
    compressor: Option<compressor::Compressor>,
    reverb: Option<reverb::Reverb>,
}

impl Processor {
    pub fn new(configuration: &Configuration) -> Self {
        let mut filters = configuration.equalizer.map(Vec::from).unwrap_or_default();
        // 与上游相同的排序：增益 <1 dB 的滤波器先处理，再按品质因数升序。
        filters.sort_by(|a, b| {
            (a.gain >= 1.0)
                .cmp(&(b.gain >= 1.0))
                .then_with(|| a.quality().total_cmp(&b.quality()))
        });
        Self {
            equalizer: filters
                .into_iter()
                .map(|p| equalizer::Filter::new(p, 48_000))
                .collect(),
            compressor: configuration
                .compressor
                .map(|p| compressor::Compressor::new(p, 48_000)),
            reverb: configuration.reverb.map(reverb::Reverb::new),
        }
    }

    pub fn process(&mut self, frames: &mut [[f32; 4]]) {
        for filter in &mut self.equalizer {
            filter.process(frames);
        }
        if let Some(compressor) = &mut self.compressor {
            compressor.process(frames);
        }
        if let Some(reverb) = &mut self.reverb {
            reverb.process(frames);
        }
    }
}

/// 对一段 48 kHz PCM（单声道或立体声）整段应用效果链，输出立体声。
/// `with_tail` 为真时在末尾追加 [`tail`] 帧，让混响/房间尾音完整释放。
pub fn process_audio(
    audio: &RenderedAudio,
    configuration: &Configuration,
    with_tail: bool,
) -> Result<RenderedAudio, String> {
    if audio.sample_rate() != 48_000 {
        return Err(format!(
            "效果处理要求 48000 Hz PCM，收到 {} Hz",
            audio.sample_rate()
        ));
    }
    let channels = audio.layout().channels();
    let frames = audio.frames();
    let extra = if with_tail { tail(configuration) } else { 0 };
    let mut stereo: Vec<[f32; 2]> = Vec::with_capacity(frames + extra);
    for frame in audio.samples().chunks_exact(channels) {
        stereo.push([frame[0], frame[channels - 1]]);
    }
    stereo.resize(frames + extra, [0.0, 0.0]);
    let mut processor = VoiceProcessor::new(configuration);
    processor.process_stereo(&mut stereo);
    let mut samples = Vec::with_capacity(stereo.len() * 2);
    for [left, right] in stereo {
        samples.push(left);
        samples.push(right);
    }
    RenderedAudio::new(
        48_000,
        audio.start_seconds(),
        ChannelLayout::Stereo,
        samples,
    )
    .map_err(|error| format!("效果处理输出无效：{error}"))
}
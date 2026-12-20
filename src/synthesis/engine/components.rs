//! The two native PCM components are retained independently for phase matching.
//! Playback sums the primary and secondary components after publication/cropping.

use crate::synthesis::{
    audio::{ChannelLayout, RenderedAudio},
    score::SAMPLE_RATE,
    stages::vocoder::VocoderOutput,
    voice::{Result, VoiceError},
};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct PcmComponents {
    pub start_seconds: f64,
    pub primary: Arc<[f32]>,
    pub secondary: Arc<[f32]>,
    /// 允许出声的时间区间（音符区间）。空表示不设门（旧行为）。
    pub(crate) gates: Arc<[(f64, f64)]>,
}

impl PcmComponents {
    pub fn new(start_seconds: f64, output: VocoderOutput) -> Result<Self> {
        Self::with_gates(start_seconds, output, Arc::from(Vec::new()))
    }

    /// 带「只在音符上出声」的门：门外的样本在发布时压成静音。
    pub fn with_gates(
        start_seconds: f64,
        output: VocoderOutput,
        gates: Arc<[(f64, f64)]>,
    ) -> Result<Self> {
        if !start_seconds.is_finite()
            || output.primary.values.len() != output.secondary.values.len()
            || output
                .primary
                .values
                .iter()
                .chain(&output.secondary.values)
                .any(|v| !v.is_finite())
        {
            return Err(VoiceError::new("Invalid vocoder component timeline"));
        }
        Ok(Self {
            start_seconds,
            primary: output.primary.values.into(),
            secondary: output.secondary.values.into(),
            gates,
        })
    }

    pub fn publish(&self, begin_seconds: f64, end_seconds: Option<f64>) -> Result<RenderedAudio> {
        let rate = f64::from(SAMPLE_RATE);
        let first = ((begin_seconds.max(0.0) - self.start_seconds) * rate)
            .ceil()
            .clamp(0.0, self.primary.len() as f64) as usize;
        let end = end_seconds.map_or(self.primary.len(), |end| {
            ((end - self.start_seconds) * rate)
                .floor()
                .clamp(0.0, self.primary.len() as f64) as usize
        });
        if first >= end || self.primary.len() != self.secondary.len() {
            return Err(VoiceError::new(
                "Rendered components have no visible samples",
            ));
        }
        let mut samples: Vec<f32> = self.primary[first..end]
            .iter()
            .zip(&self.secondary[first..end])
            .map(|(&a, &b)| a + b)
            .collect();
        self.gate(&mut samples, self.start_seconds + first as f64 / rate);
        if samples.iter().any(|value| !value.is_finite()) {
            return Err(VoiceError::new("Vocoder produced non-finite mono samples"));
        }
        RenderedAudio::new(
            SAMPLE_RATE,
            self.start_seconds + first as f64 / rate,
            ChannelLayout::Mono,
            samples,
        )
        .map_err(|error| VoiceError::new(error.to_string()))
    }

    /// 把音符区间以外的样本压成静音，边界用 6 ms 淡入淡出，避免爆音。
    fn gate(&self, samples: &mut [f32], origin_seconds: f64) {
        gate_samples(samples, origin_seconds, &self.gates);
    }

    pub fn memory_bytes(&self) -> usize {
        std::mem::size_of_val(self.primary.as_ref())
            .saturating_add(std::mem::size_of_val(self.secondary.as_ref()))
    }
}

/// 音符门限的独立实现，渐进渲染的 PCM 环也复用它。
///
/// 只在「真正的空档」里静音：连着的音符、气口很短的换字一律不碰，
/// 否则每个音符接缝都会有一次增益塌陷，听起来就是割裂感。
pub fn gate_samples(samples: &mut [f32], origin_seconds: f64, gates: &[(f64, f64)]) {
    if gates.is_empty() || samples.is_empty() {
        return;
    }
    let rate = f64::from(SAMPLE_RATE);
    let len = samples.len();
    let index = |time: f64| {
        (((time - origin_seconds) * rate).round()).clamp(0.0, len as f64) as usize
    };
    // 音符两端留的余量。擦音（s / sh / f / h）的字头能到 150 ms，而且时长模型
    // 会把前置辅音往音符起点之前放，余量不够就是直接吃掉字头。
    let lead = (0.160 * rate) as usize;
    let release = (0.140 * rate) as usize;
    // 交叉淡化要短：15 ms 的斜坡本身就等于给每个字头做了个淡入。
    let fade = ((0.006 * rate) as usize).max(8);
    // 小于这个长度的空隙当作连唱，一律不压，免得把连音节里的辅音切断。
    let keep_gap = (0.100 * rate) as usize;
    let mut cursor = 0usize;
    let mut muted_samples = 0usize;
    let mut muted_peak = 0.0_f32;
    let mut muted_spans = 0usize;
    let mut cut = |region: &mut [f32], muted: &mut usize, peak: &mut f32, spans: &mut usize| {
        if region.is_empty() {
            return;
        }
        *spans += 1;
        *muted += region.len();
        for value in region.iter() {
            *peak = peak.max(value.abs());
        }
        mute(region, fade);
    };
    for &(start, end) in gates.iter() {
        let open = index(start).saturating_sub(lead);
        if open > cursor.saturating_add(keep_gap) {
            cut(
                &mut samples[cursor..open],
                &mut muted_samples,
                &mut muted_peak,
                &mut muted_spans,
            );
        }
        cursor = cursor.max(index(end).saturating_add(release).min(len));
        if cursor >= len {
            break;
        }
    }
    if cursor < len {
        cut(
            &mut samples[cursor..],
            &mut muted_samples,
            &mut muted_peak,
            &mut muted_spans,
        );
    }
    if muted_spans > 0 && report_once() {
        crate::diagnostics::note(&format!(
            "门限：静音 {} 段 · {:.0} ms · 被压掉的最大峰值 {:.3}",
            muted_spans,
            muted_samples as f64 / rate * 1000.0,
            muted_peak
        ));
    }
}

/// 门限诊断只报前几次，一首歌几百个片段不必刷屏。
fn report_once() -> bool {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SEEN: AtomicUsize = AtomicUsize::new(0);
    SEEN.fetch_add(1, Ordering::Relaxed) < 6
}

/// 把一段区间压静音，两端做等长交叉淡化，避免爆音与台阶。
fn mute(region: &mut [f32], fade: usize) {
    if region.is_empty() {
        return;
    }
    let len = region.len();
    let ramp = fade.min(len / 2).max(1);
    for offset in 0..ramp {
        let gain = 1.0 - offset as f32 / ramp as f32;
        let head = offset;
        let tail = len - 1 - offset;
        region[head] *= gain;
        if tail > head {
            region[tail] *= gain;
        }
    }
    if len > 2 * ramp {
        region[ramp..len - ramp].fill(0.0);
    }
}

//! Complete export mixing and sparse live preview publication. Neither path
//! synthesizes, resamples, normalizes, or limits PCM. Pan uses a conventional
//! equal-power mono law / unity-center stereo balance.

mod live;
mod recordings;
pub(super) use live::LiveMixer;
pub(super) use recordings::{RecordingMix, recordings};

use crate::{
    model::Extra,
    synthesis::{
        audio::{AudioLayer, ChannelLayout, RenderedAudio},
        effects::{self, Choir, Configuration, VoiceProcessor, choir, encode_stereo},
        render_cache::PublishedOwner,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const NATIVE_SAMPLE_RATE: u32 = 48_000;

/// 软限幅：|x| ≤ 0.9 完全直通；超过后以双曲正切平滑压到 ±1 以内，
/// 拐点处斜率连续，不会产生新的谐波突变。
pub(super) fn limit_output(samples: &mut [f32]) {
    const KNEE: f32 = 0.9;
    let range = 1.0 - KNEE;
    for sample in samples {
        let value = *sample;
        if !value.is_finite() {
            *sample = 0.0;
            continue;
        }
        let magnitude = value.abs();
        if magnitude <= KNEE {
            continue;
        }
        let excess = (magnitude - KNEE) / range;
        *sample = value.signum() * (KNEE + range * excess.tanh());
    }
}

struct Controls {
    mute: bool,
    solo: bool,
    gain: f64,
    pan: f64,
    /// 已启用的轨道效果链（`mixer.fxParams`）；全部关闭或未设置时为 `None`。
    effects: Option<Configuration>,
    /// 已启用的齐唱（`mixer.choir`）。
    choir: Option<Choir>,
}

struct Span {
    audio: Arc<RenderedAudio>,
    output_start: usize,
    source_start: usize,
    frames: usize,
    left: f64,
    right: f64,
}

/// 同一音轨上启用效果的全部片段，按轨连续处理（均衡/压缩/混响状态跨
/// 音符组连续），并在末尾追加混响尾音。
struct EffectTrack {
    configuration: Configuration,
    spans: Vec<Span>,
}

/// Mix current publications using the complete project's solo set, including
/// solo tracks whose synthesis has not finished. Frame zero remains project
/// time zero; silence before the first owner is retained for transport seeks.
pub(super) fn mix(
    owners: &[PublishedOwner],
    solo_tracks: &BTreeSet<u64>,
) -> Result<Option<Arc<RenderedAudio>>, String> {
    mix_with_recordings(owners, solo_tracks, &[])
}

pub(super) fn mix_with_recordings(
    owners: &[PublishedOwner],
    solo_tracks: &BTreeSet<u64>,
    recordings: &[AudioLayer],
) -> Result<Option<Arc<RenderedAudio>>, String> {
    let mut spans = Vec::new();
    let mut effect_tracks: BTreeMap<u64, EffectTrack> = BTreeMap::new();
    spans
        .try_reserve_exact(owners.len())
        .map_err(|error| format!("无法分配混音片段：{error}"))?;
    let mut output_frames = 0;
    for owner in owners {
        if owner.audio.sample_rate() != NATIVE_SAMPLE_RATE {
            return Err(format!(
                "音符组 {} 的 PCM 采样率为 {} Hz，混音要求所有音符组使用 48000 Hz",
                owner.owner.0,
                owner.audio.sample_rate()
            ));
        }
        let controls = Controls::read(&owner.controls.mixer)
            .map_err(|error| format!("音轨 {}：{error}", owner.controls.track_id))?;
        if controls.solo != solo_tracks.contains(&owner.controls.track_id) {
            return Err(format!(
                "音轨 {} 的独奏状态与项目混音快照不一致",
                owner.controls.track_id
            ));
        }
        if owner.controls.reference_muted
            || controls.mute
            || (!solo_tracks.is_empty() && !controls.solo)
        {
            continue;
        }
        let effects = controls.effects.clone();
        let Some(span) = prepare_span(owner, controls)? else {
            continue;
        };
        output_frames = output_frames.max(
            span.output_start
                .checked_add(span.frames)
                .ok_or("混音结束位置溢出")?,
        );
        if let Some(configuration) = effects {
            let track = owner.controls.track_id;
            effect_tracks
                .entry(track)
                .or_insert_with(|| EffectTrack {
                    configuration: configuration.clone(),
                    spans: Vec::new(),
                })
                .spans
                .push(span);
        } else {
            spans.push(span);
        }
    }
    for layer in recordings {
        output_frames = output_frames.max(layer.end_frame());
        spans.push(Span {
            audio: layer.audio.clone(),
            output_start: layer.start_frame,
            source_start: 0,
            frames: layer.frames,
            left: f64::from(layer.gains[0]),
            right: f64::from(layer.gains[1]),
        });
    }
    if spans.is_empty() && effect_tracks.is_empty() {
        return Ok(None);
    }
    let mut total_frames = output_frames;
    for track in effect_tracks.values() {
        let start = track.spans.iter().map(|s| s.output_start).min().unwrap_or(0);
        let end = track
            .spans
            .iter()
            .map(|s| s.output_start.saturating_add(s.frames))
            .max()
            .unwrap_or(start);
        total_frames = total_frames.max(end.saturating_add(effects::tail(&track.configuration)));
    }
    let sample_count = total_frames.checked_mul(2).ok_or("混音样本数量溢出")?;
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(sample_count)
        .map_err(|error| format!("无法分配立体声混音缓冲区：{error}"))?;
    samples.resize(sample_count, 0.0_f32);
    for span in spans {
        let channels = span.audio.layout().channels();
        let source = &span.audio.samples()
            [span.source_start * channels..(span.source_start + span.frames) * channels];
        let destination =
            &mut samples[span.output_start * 2..(span.output_start + span.frames) * 2];
        for (input, output) in source
            .chunks_exact(channels)
            .zip(destination.as_chunks_mut::<2>().0)
        {
            let right = input[channels - 1];
            output[0] = (f64::from(output[0]) + f64::from(input[0]) * span.left) as f32;
            output[1] = (f64::from(output[1]) + f64::from(right) * span.right) as f32;
        }
    }
    for track in effect_tracks.values() {
        apply_effect_track(track, &mut samples)?;
    }
    // 效果器（房间反射 / 混响叠加）与多轨叠加可能超过 0 dBFS；在写盘前做
    // 透明软限幅，避免输出设备硬削波产生的爆音/杂音，预览路径使用同一函数。
    limit_output(&mut samples);
    RenderedAudio::new(NATIVE_SAMPLE_RATE, 0.0, ChannelLayout::Stereo, samples)
        .map(Arc::new)
        .map(Some)
        .map_err(|error| format!("混音输出无效：{error}"))
}

/// 效果在音轨音量/声像之前作用于干声（与上游导出一致）：先把该轨所有片段
/// 叠加编码成四通道，经过房间 → 均衡 → 压缩 → 混响，再解码回立体声并乘以
/// 该片段的音量/声像增益。尾部追加 0.5 秒 + 混响衰减时间。
fn apply_effect_track(track: &EffectTrack, samples: &mut [f32]) -> Result<(), String> {
    const BLOCK: usize = 4096;
    let start = track.spans.iter().map(|s| s.output_start).min().unwrap_or(0);
    let end = track
        .spans
        .iter()
        .map(|s| s.output_start.saturating_add(s.frames))
        .max()
        .unwrap_or(start);
    let total = end.saturating_add(effects::tail(&track.configuration)).min(samples.len() / 2);
    let mut processor = VoiceProcessor::new(&track.configuration);
    let mut block: Vec<[f32; 4]> = Vec::with_capacity(BLOCK);
    let mut left_gain: Vec<f64> = Vec::with_capacity(BLOCK);
    let mut right_gain: Vec<f64> = Vec::with_capacity(BLOCK);
    let first_span = &track.spans[0];
    let mut cursor = start;
    while cursor < total {
        let count = (total - cursor).min(BLOCK);
        block.clear();
        block.resize(count, [0.0; 4]);
        left_gain.clear();
        left_gain.resize(count, first_span.left);
        right_gain.clear();
        right_gain.resize(count, first_span.right);
        for span in &track.spans {
            let span_end = span.output_start.saturating_add(span.frames);
            let from = span.output_start.max(cursor);
            let to = span_end.min(cursor + count);
            if to <= from {
                continue;
            }
            let channels = span.audio.layout().channels();
            let audio = span.audio.samples();
            for position in from..to {
                let index = position - span.output_start + span.source_start;
                let frame = &audio[index * channels..(index + 1) * channels];
                let encoded = encode_stereo([frame[0], frame[channels - 1]]);
                let target = &mut block[position - cursor];
                for lane in 0..4 {
                    target[lane] += encoded[lane];
                }
                left_gain[position - cursor] = span.left;
                right_gain[position - cursor] = span.right;
            }
        }
        processor.process_encoded(&mut block);
        for index in 0..count {
            let [left, right] = processor.decode(block[index]);
            let output = &mut samples[(cursor + index) * 2..(cursor + index) * 2 + 2];
            output[0] = (f64::from(output[0]) + f64::from(left) * left_gain[index]) as f32;
            output[1] = (f64::from(output[1]) + f64::from(right) * right_gain[index]) as f32;
        }
        cursor += count;
    }
    Ok(())
}

fn prepare_span(owner: &PublishedOwner, controls: Controls) -> Result<Option<Span>, String> {
    let coverage = owner.coverage;
    if coverage.sample_rate == 0 || coverage.sample_end.0 < coverage.sample_start.0 {
        return Err(format!("音符组 {} 的音频覆盖范围无效", owner.owner.0));
    }
    // Select native sample timestamps inside the half-open project interval.
    // Integer arithmetic avoids drift when a project uses, for example, 44100 Hz.
    let first = native_bound(coverage.sample_start.0, coverage.sample_rate)?;
    let last = native_bound(coverage.sample_end.0, coverage.sample_rate)?;
    let origin = (owner.audio.start_seconds() * f64::from(NATIVE_SAMPLE_RATE)).round();
    // `as usize` saturates; check before conversion rather than accepting a
    // silently truncated placement. Vec's signed address limit is stricter.
    if !origin.is_finite() || origin < 0.0 || origin >= isize::MAX as f64 {
        return Err(format!(
            "音符组 {} 的 PCM 开始位置超出地址范围",
            owner.owner.0
        ));
    }
    let origin = origin as usize;
    let end = origin
        .checked_add(owner.audio.frames())
        .ok_or("音符组 PCM 结束位置溢出")?;
    let output_start = first.max(origin);
    let output_end = last.min(end);
    if output_end <= output_start {
        return Ok(None);
    }
    let (left, right) = controls.gains(owner.audio.layout());
    let audio = match controls.choir {
        Some(choir) => Arc::new(choir::apply(&owner.audio, choir, output_start)?),
        None => owner.audio.clone(),
    };
    Ok(Some(Span {
        audio,
        output_start,
        source_start: output_start - origin,
        frames: output_end - output_start,
        left,
        right,
    }))
}

impl Controls {
    fn gains(&self, layout: ChannelLayout) -> (f64, f64) {
        let (left, right) = match layout {
            ChannelLayout::Mono => {
                let angle = (self.pan + 1.0) * std::f64::consts::FRAC_PI_4;
                (angle.cos(), angle.sin())
            }
            ChannelLayout::Stereo if self.pan < 0.0 => {
                (1.0, (self.pan * std::f64::consts::FRAC_PI_2).cos())
            }
            ChannelLayout::Stereo => ((self.pan * std::f64::consts::FRAC_PI_2).cos(), 1.0),
        };
        (self.gain * left, self.gain * right)
    }
}

fn native_bound(project_sample: i64, project_rate: u32) -> Result<usize, String> {
    let numerator = i128::from(project_sample.max(0)) * i128::from(NATIVE_SAMPLE_RATE);
    let denominator = i128::from(project_rate);
    let frame = (numerator + denominator - 1) / denominator;
    usize::try_from(frame).map_err(|_| "音符组覆盖范围超出地址范围".into())
}

impl Controls {
    fn read(extra: &Extra) -> Result<Self, String> {
        crate::synthesis::mixing_options::validate_mixer(extra)?;
        let mute = boolean(extra, "mute")?;
        let solo = boolean(extra, "solo")?;
        let decibels = number(extra, "gainDecibel")?;
        let pan = number(extra, "pan")?;
        if !(-1.0..=1.0).contains(&pan) {
            return Err("声像 pan 必须在 -1 到 1 之间".into());
        }
        let gain = 10.0_f64.powf(decibels / 20.0);
        if !gain.is_finite() {
            return Err("gainDecibel 产生了非有限增益".into());
        }
        let effects = extra
            .get("fxParams")
            .map(Configuration::read)
            .transpose()?
            .filter(Configuration::enabled);
        let choir = extra.get("choir").map(Choir::read).transpose()?.flatten();
        Ok(Self {
            mute,
            solo,
            gain,
            pan,
            effects,
            choir,
        })
    }
}

fn boolean(extra: &Extra, field: &str) -> Result<bool, String> {
    extra
        .get(field)
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| format!("混音字段 {field} 缺失或不是布尔值"))
}

fn number(extra: &Extra, field: &str) -> Result<f64, String> {
    extra
        .get(field)
        .and_then(serde_json::Value::as_f64)
        .filter(|number| number.is_finite())
        .ok_or_else(|| format!("混音字段 {field} 缺失或不是有限数值"))
}

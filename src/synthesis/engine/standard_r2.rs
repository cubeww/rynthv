//! R2 标准版（单元拼接）渲染适配层。
//!
//! 工程侧的乐句先翻译成 r2_std 自己的 `Phrase`（tick 记谱 + 速度表），
//! 再由原生渲染器完成音素切分、单元选择、音高变换与重叠加窗。
//! 本机没有共享 F0 模型，因此固定用 `HostComplete`（宿主给完整音高）模式。
use crate::synthesis::{
    audio::{ChannelLayout, RenderedAudio},
    plan::OwnerInput,
    rendered::{PitchTrack, RenderedClip, RenderedPhonemeTrack, RenderVisuals, Waveform},
    r2_std::{
        ControlProvider, ControlSample, NativeRenderer, Note, NoteFailure, Phrase, PitchMode,
        RealizedPhone, Resources, Tempo,
    },
    voice::{Result, VoiceError},
};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

/// 一次标准版整句渲染的结果。
pub struct StdRender {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub origin_seconds: f64,
    pub pitch_origin_seconds: f64,
    pub pitch_hop_seconds: f64,
    pub pitch_hz: Vec<f32>,
    pub phones: Vec<RealizedPhone>,
    pub failures: Vec<NoteFailure>,
}

/// 标准版渲染器句柄。
pub type Renderer = NativeRenderer;

pub fn open(bank: &Path, classifier: &Path, f0_model: &Path) -> Result<Renderer> {
    NativeRenderer::open(Resources {
        bank_path: bank.to_owned(),
        clf_directory: classifier.to_owned(),
        shared_f0_path: f0_model.to_owned(),
    })
    .map_err(|error| VoiceError::new(format!("标准版渲染器初始化失败：{error}")))
}

/// 把 `tick` 换算成秒：按速度表分段累加。
fn seconds_at(tempos: &[Tempo], tick: i64) -> f64 {
    const TICKS_PER_QUARTER: f64 = 705_600_000.0;
    let mut seconds = 0.0;
    let mut previous_tick = 0i64;
    let mut bpm = tempos.first().map(|tempo| tempo.bpm).unwrap_or(120.0);
    for tempo in tempos {
        if tempo.tick >= tick {
            break;
        }
        seconds += (tempo.tick - previous_tick) as f64 / TICKS_PER_QUARTER * 60.0 / bpm;
        previous_tick = tempo.tick;
        bpm = tempo.bpm;
    }
    seconds + (tick - previous_tick) as f64 / TICKS_PER_QUARTER * 60.0 / bpm
}

/// 按记谱音高逐帧给出 MIDI 音高：宿主完整音高模式不读自动 F0 模型。
struct HostControls {
    spans: Vec<(f64, f64, f64)>,
}

impl ControlProvider for HostControls {
    fn pitch_mode(&self) -> PitchMode {
        PitchMode::HostComplete
    }

    fn sample(&self, seconds: f64, predicted: Option<f64>) -> crate::synthesis::r2_std::Result<ControlSample> {
        let fallback = self
            .spans
            .first()
            .map(|span| span.2)
            .ok_or_else(|| crate::synthesis::r2_std::Error::Text("标准版乐句没有音符".into()))?;
        let midi = self
            .spans
            .iter()
            .rev()
            .find(|(start, _, _)| *start <= seconds)
            .map(|(_, end, midi)| if seconds < *end { *midi } else { *midi })
            .unwrap_or(fallback);
        Ok(ControlSample {
            midi_pitch: predicted.or(Some(midi)),
            pitch_deviation_semitones: 0.0,
            jitter: 1.0,
            loudness_db: 0.0,
            tension: 0.0,
            breathiness: 0.0,
            voicing: 1.0,
            gender: 0.0,
            tone_shift_cents: 0.0,
        })
    }
}

/// 把工程乐句翻译成 r2_std 的乐句结构。
pub fn phrase(input: &OwnerInput) -> Result<Phrase> {
    let mut notes = Vec::with_capacity(input.notes.len());
    for note in &input.notes {
        let start = note
            .onset
            .0
            .checked_add(input.content_offset.0)
            .ok_or_else(|| VoiceError::new("标准版：音符起点溢出"))?;
        let pitch = note
            .pitch
            .checked_add(input.pitch_offset)
            .filter(|pitch| (1..=127).contains(pitch))
            .ok_or_else(|| VoiceError::new("标准版：音符音高超出范围"))?;
        let lyric = if note.lyrics.trim().is_empty() {
            "a".to_owned()
        } else {
            note.lyrics.clone()
        };
        notes.push(Note {
            local_tick: start,
            duration_ticks: note.duration,
            midi_pitch: pitch as u8,
            lyric,
            pronunciation: (!note.phonemes.trim().is_empty()).then(|| note.phonemes.trim().to_owned()),
        });
    }
    if notes.is_empty() {
        return Err(VoiceError::new("标准版：乐句里没有可唱音符"));
    }
    let mut tempos: Vec<Tempo> = input
        .tempo
        .points
        .iter()
        .map(|point| Tempo {
            tick: point.position.0,
            bpm: point.bpm,
        })
        .collect();
    if tempos.first().is_none_or(|tempo| tempo.tick != 0) {
        let bpm = tempos.first().map(|tempo| tempo.bpm).unwrap_or(120.0);
        tempos.insert(0, Tempo { tick: 0, bpm });
    }
    Ok(Phrase {
        notes,
        tempos,
        anchor_tick: 0,
    })
}

/// 整句渲染。返回的 PCM 是 r2_std 的原始采样率（44.1 kHz）。
pub fn render(renderer: &mut Renderer, input: &OwnerInput, cancel: &AtomicBool) -> Result<StdRender> {
    let phrase = phrase(input)?;
    let spans = phrase
        .notes
        .iter()
        .map(|note| {
            let start = seconds_at(&phrase.tempos, note.local_tick);
            let end = seconds_at(&phrase.tempos, note.local_tick + note.duration_ticks);
            (start, end, f64::from(note.midi_pitch))
        })
        .collect::<Vec<_>>();
    let controls = HostControls { spans };
    let rendered = renderer
        .render_source_stream(&phrase, &controls, cancel, &mut |_| Ok(()))
        .map_err(|error| VoiceError::new(format!("标准版合成失败：{error}")))?;
    if cancel.load(Ordering::Relaxed) {
        return Err(VoiceError::new("标准版合成已取消"));
    }
    Ok(StdRender {
        samples: rendered.samples,
        sample_rate: rendered.sample_rate,
        origin_seconds: rendered.origin_seconds,
        pitch_origin_seconds: rendered.pitch_origin_seconds,
        pitch_hop_seconds: rendered.pitch_hop_seconds,
        pitch_hz: rendered.generated_pitch_hz,
        phones: rendered.phones,
        failures: rendered.note_failures,
    })
}

/// 线性插值重采样：标准版输出 44.1 kHz，播放与混音链路固定 48 kHz。
fn resample(samples: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || samples.is_empty() {
        return samples.to_vec();
    }
    let ratio = f64::from(to) / f64::from(from);
    let frames = (samples.len() as f64 * ratio).round().max(1.0) as usize;
    let last = samples.len() - 1;
    let mut out = Vec::with_capacity(frames);
    for index in 0..frames {
        let position = index as f64 / ratio;
        let left = position.floor() as usize;
        let frac = (position - left as f64) as f32;
        let a = samples[left.min(last)];
        let b = samples[(left + 1).min(last)];
        out.push(a + (b - a) * frac);
    }
    out
}

/// 把整句结果包成管线认识的片段：标准版没有神经上下文，`state` 留空。
pub fn to_clip(render: StdRender) -> Result<RenderedClip> {
    let rate = crate::synthesis::score::SAMPLE_RATE;
    let samples = resample(&render.samples, render.sample_rate, rate);
    if samples.is_empty() {
        return Err(VoiceError::new("标准版合成没有输出音频"));
    }
    let audio = RenderedAudio::new(
        rate,
        render.origin_seconds.max(0.0),
        ChannelLayout::Mono,
        samples,
    )
    .map_err(|error| VoiceError::new(format!("标准版音频无效：{error}")))?;
    let values: Vec<f32> = render
        .pitch_hz
        .into_iter()
        .map(|hz| if hz.is_finite() && hz > 0.0 { hz } else { 0.0 })
        .collect();
    let segments = values
        .iter()
        .enumerate()
        .fold(Vec::new(), |mut spans: Vec<std::ops::Range<usize>>, (index, hz)| {
            if *hz > 0.0 {
                match spans.last_mut() {
                    Some(span) if span.end == index => span.end = index + 1,
                    _ => spans.push(index..index + 1),
                }
            }
            spans
        });
    let visuals = RenderVisuals {
        pitch: PitchTrack {
            start_seconds: render.pitch_origin_seconds,
            frame_seconds: render.pitch_hop_seconds,
            values: values.into(),
            segments,
        },
        phonemes: RenderedPhonemeTrack {
            phones: std::sync::Arc::from(Vec::new()),
        },
        waveform: Waveform::new(&audio),
    };
    Ok(RenderedClip {
        audio: std::sync::Arc::new(audio),
        visuals: std::sync::Arc::new(visuals),
        state: None,
    })
}

//! 音频分析：曲速与节拍检测。

pub mod tempo;

use crate::synthesis::audio::RenderedAudio;

pub use tempo::{TempoAnalysis, detect_tempo, track_beats_for_bpm};

/// 把交错排列的多声道采样折算成单声道。
pub fn to_mono(audio: &RenderedAudio) -> Vec<f32> {
    let channels = audio.layout().channels().max(1);
    let samples = audio.samples();
    if channels == 1 {
        return samples.to_vec();
    }
    let scale = 1.0 / channels as f32;
    samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() * scale)
        .collect()
}

/// 对整段音频或 `range`（秒）截取的一段做曲速检测。
pub fn analyze_audio(
    audio: &RenderedAudio,
    range: Option<(f64, f64)>,
) -> Result<TempoAnalysis, String> {
    let Some((begin, end)) = range else {
        return Ok(detect_tempo(audio, 0.0));
    };
    if !begin.is_finite() || !end.is_finite() || begin < 0.0 || end <= begin {
        return Err("检测范围无效".into());
    }
    let rate = f64::from(audio.sample_rate());
    let first = ((begin * rate).round() as usize).min(audio.frames());
    let last = ((end * rate).round() as usize).min(audio.frames());
    let channels = audio.layout().channels();
    if last <= first {
        return Err("检测范围超出音频长度".into());
    }
    let segment = RenderedAudio::new(
        audio.sample_rate(),
        0.0,
        audio.layout(),
        audio.samples()[first * channels..last * channels].to_vec(),
    )
    .map_err(|error| error.to_string())?;
    Ok(detect_tempo(&segment, begin))
}

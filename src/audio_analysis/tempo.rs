use std::f64::consts::PI;

use rustfft::{FftPlanner, num_complex::Complex};

use crate::synthesis::audio::RenderedAudio;

use super::to_mono;

const MIN_BPM: f64 = 60.0;
const MAX_BPM: f64 = 200.0;
const MAX_ALTERNATIVES: usize = 3;
const CHUNK_SECONDS: usize = 600;
const MEL_BANDS: usize = 128;
const COMB_FEEDBACK: f32 = 0.79;
const DIFF_LEAKY: f32 = 0.99;
const BEAT_REFINE_TOLERANCE: f64 = 0.01;

/// Symmetric 28-tap FIR filter weights for onset detection function smoothing.
const ODF_SMOOTH_28: [f32; 28] = [
    0.0,
    0.00089543,
    0.00353683,
    0.00779173,
    0.01344679,
    0.02021844,
    0.02776711,
    0.03571429,
    0.04366146,
    0.05121014,
    0.05798179,
    0.06363685,
    0.06789175,
    0.07053314,
    0.07142857,
    0.07053314,
    0.06789175,
    0.06363684,
    0.05798177,
    0.05121012,
    0.04366145,
    0.03571427,
    0.02776709,
    0.02021845,
    0.0134468,
    0.00779173,
    0.00353683,
    0.00089543,
];

/// 7-tap raised-cosine histogram smoother for tempo period estimation.
const HIST_SMOOTH_7: [f32; 7] = [
    0.036611658,
    0.12500001,
    0.21338838,
    0.25000003,
    0.21338835,
    0.12500001,
    0.036611628,
];

/// Tempo detection and beat grid result for an imported audio clip.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TempoAnalysis {
    pub bpm: f64,
    pub alternative_bpms: Vec<f64>,
    pub beat_locations: Vec<f64>,
}

struct OdfSeries {
    values: Vec<f32>,
    sample_rate: u32,
    hop: usize,
    fps: f64,
}

/// Detects candidate tempos (`alternative_bpms`, up to 3) and beat grid for `audio`.
pub fn detect_tempo(audio: &RenderedAudio, onset_seconds: f64) -> TempoAnalysis {
    let duration = audio.duration_seconds();
    if audio.frames() == 0 || audio.sample_rate() == 0 || duration <= 0.0 {
        return TempoAnalysis {
            bpm: 120.0,
            alternative_bpms: vec![120.0],
            beat_locations: Vec::new(),
        };
    }

    let mono = to_mono(audio);
    let odf = extract_odf(&mono, audio.sample_rate());
    let alternatives = estimate_bpm_candidates(&odf);
    let primary_hint = alternatives.first().copied().unwrap_or(120.0);
    let (bpm, beat_locations) =
        track_beats_from_odf(&odf, primary_hint, duration, onset_seconds);

    let mut ordered_alts = Vec::with_capacity(alternatives.len().max(1));
    ordered_alts.push(bpm);
    for alt in alternatives.into_iter().skip(1) {
        if ordered_alts
            .iter()
            .all(|&existing: &f64| (existing - alt).abs() >= 0.15)
        {
            ordered_alts.push(alt);
        }
    }

    TempoAnalysis {
        bpm,
        alternative_bpms: ordered_alts,
        beat_locations,
    }
}

/// Tracks a uniform beat grid anchored to comb/phase estimation around `bpm_hint`.
pub fn track_beats_for_bpm(
    audio: &RenderedAudio,
    bpm_hint: f64,
    onset_seconds: f64,
) -> (f64, Vec<f64>) {
    let duration = audio.duration_seconds();
    if audio.frames() == 0 || audio.sample_rate() == 0 || duration <= 0.0 || bpm_hint <= 1.0 {
        return (bpm_hint.clamp(MIN_BPM, MAX_BPM), Vec::new());
    }
    let mono = to_mono(audio);
    let odf = extract_odf(&mono, audio.sample_rate());
    track_beats_from_odf(&odf, bpm_hint, duration, onset_seconds)
}

fn hz_to_slaney_mel(hz: f64) -> f64 {
    if hz >= 1000.0 {
        15.0 + (hz / 1000.0).ln() / 0.068_751_775
    } else {
        hz / 66.666_664
    }
}

fn slaney_mel_to_hz(mel: f64) -> f64 {
    if mel >= 15.0 {
        1000.0 * ((mel - 15.0) * 0.068_751_775).exp()
    } else {
        66.666_664 * mel
    }
}

fn build_slaney_filterbank(sample_rate: u32, fft_size: usize) -> Vec<Vec<(usize, f32)>> {
    let bins = fft_size / 2 + 1;
    let mel_min = hz_to_slaney_mel(0.0);
    let mel_max = hz_to_slaney_mel(sample_rate as f64 * 0.5);
    let edges: Vec<f64> = (0..=MEL_BANDS + 1)
        .map(|i| {
            let t = i as f64 / (MEL_BANDS + 1) as f64;
            slaney_mel_to_hz(mel_min + t * (mel_max - mel_min))
        })
        .collect();

    let freq_step = sample_rate as f64 / fft_size as f64;
    let mut filterbank = Vec::with_capacity(MEL_BANDS);
    for band in 0..MEL_BANDS {
        let f_lo = edges[band];
        let f_center = edges[band + 1];
        let f_hi = edges[band + 2];
        let norm = (2.0 / (f_hi - f_lo).max(1e-6)) as f32;
        let lo_denom = (f_center - f_lo).max(1e-6);
        let hi_denom = (f_hi - f_center).max(1e-6);

        let mut weights = Vec::new();
        for bin in 0..bins {
            let freq = bin as f64 * freq_step;
            let tri = ((freq - f_lo) / lo_denom).min((f_hi - freq) / hi_denom);
            if tri > 0.0 {
                weights.push((bin, tri as f32 * norm));
            }
        }
        filterbank.push(weights);
    }
    filterbank
}

fn extract_odf(mono: &[f32], sample_rate: u32) -> OdfSeries {
    let hop = ((sample_rate as usize) + 100) / 200;
    let fps = sample_rate as f64 / hop.max(1) as f64;
    let fft_size = ((sample_rate as f64 * 0.04).floor() as usize)
        .max(16)
        .next_power_of_two();
    let chunk_len = CHUNK_SECONDS.saturating_mul(sample_rate as usize).max(fft_size);

    let window: Vec<f32> = (0..fft_size)
        .map(|n| 0.5 * (1.0 - ((2.0 * PI * n as f64) / fft_size as f64).cos()) as f32)
        .collect();
    let filterbank = build_slaney_filterbank(sample_rate, fft_size);
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_size);
    let mut spectrum = vec![Complex::new(0.0f32, 0.0); fft_size];
    let mut scratch = vec![Complex::new(0.0f32, 0.0); fft.get_inplace_scratch_len()];
    let mut log_mel_prev = vec![0.0f32; MEL_BANDS];
    let mut log_mel_curr = vec![0.0f32; MEL_BANDS];
    let mut power = vec![0.0f32; fft_size / 2 + 1];
    let inv_fft = 1.0 / fft_size as f32;

    let mut raw_flux = Vec::new();

    for chunk in mono.chunks(chunk_len) {
        let peak = chunk.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        let gain = 0.1 / (peak + 0.005);
        if chunk.len() < fft_size {
            continue;
        }
        let n_frames = (chunk.len() - fft_size) / hop + 1;
        for frame in 0..n_frames {
            let start = frame * hop;
            for (dst, (&src, &win)) in spectrum
                .iter_mut()
                .zip(chunk[start..start + fft_size].iter().zip(&window))
            {
                *dst = Complex::new(src * gain * win, 0.0);
            }
            fft.process_with_scratch(&mut spectrum, &mut scratch);
            for (dst, z) in power.iter_mut().zip(&spectrum[..fft_size / 2 + 1]) {
                *dst = (z.re * z.re + z.im * z.im) * inv_fft;
            }
            for (band, weights) in filterbank.iter().enumerate() {
                let mut energy = 0.0f32;
                for &(bin, w) in weights {
                    energy += power[bin] * w;
                }
                log_mel_curr[band] = energy.max(1e-5).ln();
            }
            if frame > 0 {
                let mut sum = 0.0f32;
                for band in 0..MEL_BANDS {
                    let prev_max = log_mel_prev[band.saturating_sub(1)]
                        .max(log_mel_prev[band])
                        .max(log_mel_prev[(band + 1).min(MEL_BANDS - 1)]);
                    let diff = log_mel_curr[band] - prev_max;
                    if diff > 0.0 {
                        sum += diff;
                    }
                }
                raw_flux.push(sum / MEL_BANDS as f32);
            }
            std::mem::swap(&mut log_mel_prev, &mut log_mel_curr);
        }
    }

    let values = smooth_odf(&raw_flux);
    OdfSeries {
        values,
        sample_rate,
        hop,
        fps,
    }
}

fn smooth_odf(raw: &[f32]) -> Vec<f32> {
    if raw.is_empty() {
        return Vec::new();
    }
    // Center index of ODF_SMOOTH_28 is 14; zero-pad ends so length matches raw frame count.
    let center = 14isize;
    let n = raw.len() as isize;
    let mut out = vec![0.0f32; raw.len()];
    for (t, output_value) in out.iter_mut().enumerate().take(raw.len()) {
        let mut acc = 0.0f32;
        for (tap_idx, &w) in ODF_SMOOTH_28.iter().enumerate() {
            let src = t as isize + tap_idx as isize - center;
            if src >= 0 && src < n {
                acc += raw[src as usize] * w;
            }
        }
        (*output_value) = acc;
    }
    out
}

fn parabolic_peak(slice: &[f32], idx: usize) -> Option<(f64, f32)> {
    if idx == 0 || idx + 1 >= slice.len() {
        return None;
    }
    let y0 = slice[idx - 1];
    let y1 = slice[idx];
    let y2 = slice[idx + 1];
    if y1 <= y0 || y1 < y2 || y1 <= 0.0 {
        return None;
    }
    let denom = y0 - 2.0 * y1 + y2;
    let delta = if denom.abs() > 1e-12 {
        (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5) as f64
    } else {
        0.0
    };
    let height = y1 - 0.25 * (y0 - y2) * delta as f32;
    Some((idx as f64 + delta, height))
}

fn estimate_bpm_candidates(odf: &OdfSeries) -> Vec<f64> {
    let lag_min = (60.0 * odf.fps / MAX_BPM).floor().max(1.0) as usize;
    let lag_max = ((60.0 * odf.fps / MIN_BPM).ceil() as usize).max(lag_min + 3);
    let num_lags = lag_max - lag_min + 1;

    if odf.values.len() <= lag_min + 4 {
        return vec![120.0];
    }

    let n = odf.values.len();
    let mut best_lag = vec![0usize; n];
    let mut best_val = vec![f32::NEG_INFINITY; n];
    let mut comb = vec![0.0f32; n];

    for (lag_idx, lag) in (lag_min..=lag_max).enumerate() {
        for t in 0..n {
            let prev = if t >= lag { comb[t - lag] } else { 0.0 };
            let y = COMB_FEEDBACK * prev + odf.values[t];
            comb[t] = y;
            if t >= lag && y > best_val[t] {
                best_val[t] = y;
                best_lag[t] = lag_idx;
            }
        }
    }

    let mut histogram = vec![0.0f32; num_lags];
    for t in lag_min..n {
        if best_val[t] > 0.0 {
            histogram[best_lag[t]] += 1.0;
        }
    }

    let mut smoothed = vec![0.0f32; num_lags];
    for (i, smoothed_value) in smoothed.iter_mut().enumerate().take(num_lags) {
        let mut acc = 0.0f32;
        for (k, &w) in HIST_SMOOTH_7.iter().enumerate() {
            let src = i as isize + k as isize - 3;
            if src >= 0 && (src as usize) < num_lags {
                acc += histogram[src as usize] * w;
            }
        }
        (*smoothed_value) = acc;
    }

    let mut peaks: Vec<(f32, f64)> = Vec::new();
    for i in 1..num_lags.saturating_sub(1) {
        if let Some((pos, height)) = parabolic_peak(&smoothed, i) {
            let bpm = (60.0 * odf.fps / (lag_min as f64 + pos)).clamp(MIN_BPM, MAX_BPM);
            peaks.push((height, (bpm * 100.0).round() / 100.0));
        }
    }

    if peaks.is_empty()
        && let Some((best_idx, &best_h)) = smoothed
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            && best_h > 0.0 {
                let bpm = 60.0 * odf.fps / (lag_min as f64 + best_idx as f64);
                peaks.push((best_h, (bpm * 100.0).round() / 100.0));
            }

    peaks.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut result = Vec::with_capacity(MAX_ALTERNATIVES);
    for (_, bpm) in peaks {
        if result
            .iter()
            .all(|&existing: &f64| (existing - bpm).abs() >= 0.15)
        {
            result.push(bpm);
            if result.len() == MAX_ALTERNATIVES {
                break;
            }
        }
    }
    if result.is_empty() {
        result.push(120.0);
    }
    result
}

fn comb_and_diff_score(odf: &[f32], lag: usize) -> (f32, Vec<f32>, Vec<f32>) {
    let n = odf.len();
    let mut comb = vec![0.0f32; n];
    let mut diff = vec![0.0f32; n];
    let mut prev_comb = 0.0f32;
    let mut prev_diff = 0.0f32;
    for t in 0..n {
        let delayed = if t >= lag { comb[t - lag] } else { 0.0 };
        let y = COMB_FEEDBACK * delayed + odf[t];
        comb[t] = y;
        let d = DIFF_LEAKY * prev_diff + (y - prev_comb);
        diff[t] = d;
        prev_comb = y;
        prev_diff = d;
    }

    let mut folded = vec![0.0f32; lag];
    let mut counts = vec![0.0f32; lag];
    for (t, (&y, &d)) in comb.iter().zip(&diff).enumerate() {
        let slot = t % lag;
        folded[slot] += y + d.max(0.0) * 0.25;
        counts[slot] += 1.0;
    }
    let mut max_folded = 0.0f32;
    for (f, c) in folded.iter_mut().zip(counts) {
        if c > 0.0 {
            *f /= c;
        }
        max_folded = max_folded.max(*f);
    }
    (max_folded, comb, diff)
}

fn track_beats_from_odf(
    odf: &OdfSeries,
    bpm_hint: f64,
    duration_seconds: f64,
    onset_seconds: f64,
) -> (f64, Vec<f64>) {
    if odf.values.is_empty() || bpm_hint <= 1.0 {
        return (bpm_hint, Vec::new());
    }

    let t_hint = 60.0 * odf.fps / bpm_hint;
    let center_lag = (t_hint.round() as isize).max(4) as usize;
    let search = (0.01 * t_hint).round().max(1.0) as usize;
    let lag_lo = center_lag.saturating_sub(search).max(4);
    let lag_hi = (center_lag + search).min(odf.values.len().saturating_sub(1).max(lag_lo));

    let mut scores = Vec::with_capacity(lag_hi - lag_lo + 1);
    let mut best_lag_idx = 0usize;
    let mut best_score = f32::NEG_INFINITY;
    for (i, lag) in (lag_lo..=lag_hi).enumerate() {
        let (score, _, _) = comb_and_diff_score(&odf.values, lag);
        if score > best_score {
            best_score = score;
            best_lag_idx = i;
        }
        scores.push(score);
    }

    let refined_lag = if let Some((pos, _)) = parabolic_peak(&scores, best_lag_idx) {
        lag_lo as f64 + pos
    } else {
        (lag_lo + best_lag_idx) as f64
    };
    let candidate_bpm = 60.0 * odf.fps / refined_lag.max(1.0);
    let refined_bpm = if (candidate_bpm - bpm_hint).abs() / bpm_hint < BEAT_REFINE_TOLERANCE {
        (candidate_bpm * 100.0).round() / 100.0
    } else {
        (bpm_hint * 100.0).round() / 100.0
    };

    let period_sec = 60.0 / refined_bpm;
    let period_frames = period_sec * odf.fps;
    let best_int_lag = (lag_lo + best_lag_idx).max(4);
    let (_, comb, diff) = comb_and_diff_score(&odf.values, best_int_lag);

    let bins = best_int_lag.max(16);
    let mut phase_profile = vec![0.0f32; bins];
    let mut phase_counts = vec![0.0f32; bins];
    for t in 0..odf.values.len() {
        let phi = ((t as f64).rem_euclid(period_frames) / period_frames) * bins as f64;
        let idx = (phi.floor() as usize) % bins;
        let energy = comb[t] + diff[t].max(0.0) * 0.25;
        phase_profile[idx] += energy;
        phase_counts[idx] += 1.0;
    }
    for (v, c) in phase_profile.iter_mut().zip(phase_counts) {
        if c > 0.0 {
            *v /= c;
        }
    }

    let mut wrapped = vec![0.0f32; bins + 2];
    wrapped[0] = phase_profile[bins - 1];
    wrapped[1..=bins].copy_from_slice(&phase_profile);
    wrapped[bins + 1] = phase_profile[0];

    let max_bin = phase_profile
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| i)
        .unwrap_or(0);
    let phase_pos = parabolic_peak(&wrapped, max_bin + 1)
        .map(|(pos, _)| pos - 1.0)
        .unwrap_or(max_bin as f64);

    let first_beat_frames = (phase_pos / bins as f64) * period_frames;
    let first_beat_sec = ((first_beat_frames * odf.hop as f64) / odf.sample_rate as f64)
        .rem_euclid(period_sec);

    let mut beats = Vec::new();
    let mut k = 0usize;
    loop {
        let rel_sec = first_beat_sec + k as f64 * period_sec;
        if rel_sec > duration_seconds + 1e-6 {
            break;
        }
        beats.push(onset_seconds + rel_sec);
        k += 1;
    }

    (refined_bpm, beats)
}

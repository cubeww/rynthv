//! Frame-aligned source-shape and spectral-envelope controls.

use crate::synthesis::voice::{Result, VoiceError};

use super::{fourier::Complex, voice_control_tension};

fn note(message: String) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message);
    #[cfg(not(target_os = "android"))]
    let _ = message;
}

/// Controls applied to the learned filter spectra, before excitation filtering.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceControl {
    /// Signed LF-shape adjustment; increasing vocal tension uses a negative value.
    pub tension: f32,
    pub primary_gain: f32,
    pub secondary_gain: f32,
    pub formant_ratio: f32,
}

impl Default for VoiceControl {
    fn default() -> Self {
        Self {
            tension: 0.0,
            primary_gain: 1.0,
            secondary_gain: 1.0,
            formant_ratio: 1.0,
        }
    }
}

impl VoiceControl {
    pub(super) fn validate(self) -> Result<()> {
        if !self.tension.is_finite()
            || !self.primary_gain.is_finite()
            || self.primary_gain < 0.0
            || !self.secondary_gain.is_finite()
            || self.secondary_gain < 0.0
            || !self.formant_ratio.is_finite()
            || self.formant_ratio <= 0.0
        {
            return Err(VoiceError::new("Invalid vocoder voice control"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SpectralControl {
    pub voice: VoiceControl,
    pub f0_hz: f32,
    pub shape: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Component {
    Primary,
    Secondary,
}

/// Scratch belongs to each filter so frame-window latency never changes which
/// control record is paired with a learned frequency response.
#[derive(Debug)]
pub(super) struct SpectralControlFilter {
    component: Component,
    nyquist_hz: f32,
    frequencies: Vec<f32>,
    magnitudes: Vec<f32>,
    warped: Vec<f32>,
    /// 每台滤波器只在第一次真正施加张力修正时打一条日志，便于现场核对量级。
    tension_logged: bool,
}

impl SpectralControlFilter {
    pub fn new(component: Component, sample_rate: u32, fft_size: usize) -> Self {
        let count = fft_size / 2;
        let nyquist_hz = sample_rate as f32 * 0.5;
        Self {
            component,
            nyquist_hz,
            frequencies: (0..count)
                .map(|i| i as f32 * nyquist_hz / count as f32)
                .collect(),
            magnitudes: vec![0.0; count],
            warped: vec![0.0; count],
            tension_logged: false,
        }
    }

    pub fn apply(&mut self, spectrum: &mut [Complex], control: SpectralControl) -> Result<()> {
        let voice = control.voice;
        if voice == VoiceControl::default() {
            return Ok(());
        }
        let count = self.frequencies.len();
        let warp = (voice.formant_ratio - 1.0).abs() > 0.01;
        for (target, value) in self.magnitudes.iter_mut().zip(&spectrum[..count]) {
            *target = value[0].hypot(value[1]).max(f32::MIN_POSITIVE).ln();
        }
        if warp {
            // Keep the fundamental and the upper spectrum anchored while the
            // middle formants move. This changes magnitude, never FFT phase.
            let last = self.frequencies[count - 1];
            let source = [
                0.0,
                control.f0_hz,
                (4000.0 * voice.formant_ratio).clamp(100.0, 7000.0),
                8000.0,
                last,
            ];
            let destination = [0.0, control.f0_hz, 4000.0, 8000.0, last];
            for (i, &frequency) in self.frequencies.iter().enumerate() {
                let coordinate = piecewise(&source, &destination, frequency);
                self.warped[i] = uniform(
                    &self.magnitudes,
                    coordinate * count as f32 / self.nyquist_hz,
                );
            }
        } else {
            self.warped.copy_from_slice(&self.magnitudes);
        }
        match self.component {
            Component::Primary => {
                // `voice.tension` 是带符号的 LF 形状控制：负值把形状推向 0.1
                // （脉冲更尖，高次谐波增强 = 更紧、更有力气），正值推向 3.0
                // （高次谐波衰减 = 更松）。界面上的正张力在采样时已取反成负值，
                // 所以这里直接使用 voice.tension，不能再取反。
                // 基准形状先夹到 0.3..2.7：0.1 端 LF 脉冲方程会退化（ra→1e-6），
                // 3.0 端会切到另一套形状公式，两头都容易出毛刺。
                let base = control.shape.clamp(0.3, 2.7);
                let adjusted = adjusted_shape(base, voice.tension);
                if (adjusted - base).abs() > 0.01 {
                    // 极端形状下脉冲方程可能无解；这时跳过修正，不让整段合成失败。
                    if let Ok(ratio) = voice_control_tension::log_ratio(
                        control.f0_hz,
                        base,
                        adjusted,
                        self.nyquist_hz,
                        &self.frequencies,
                    ) {
                        let mut lowest = f32::INFINITY;
                        let mut highest = f32::NEG_INFINITY;
                        for (magnitude, change) in self.warped.iter_mut().zip(ratio) {
                            // 单个谐波最多 ±1.5（约 4.5 倍）的谱形修正，再大就会
                            // 把高频顶成毛刺，听感就是沙哑。
                            let change = change.clamp(-1.5, 1.5);
                            lowest = lowest.min(change);
                            highest = highest.max(change);
                            *magnitude += change;
                        }
                        if !self.tension_logged && voice.tension != 0.0 {
                            self.tension_logged = true;
                            note(format!(
                                "张力：张力系数 {:.2} · LF 形状 {:.2}→{:.2} · 谱修正 {:.1}..{:.1} dB",
                                voice.tension,
                                base,
                                adjusted,
                                f64::from(lowest) * 8.685_889,
                                f64::from(highest) * 8.685_889
                            ));
                        }
                    }
                } else if voice.tension.abs() > 0.02 {
                    // 形状已经顶在 0.3 / 2.7 的端点上（不同声库的 LF 形状落点差别很大，
                    // 常有声库整句都贴着同一端），再推形状没有余量，修正量恒为 0，
                    // 听感就是「调张力没反应」。这里改用等效的高频倾斜保证方向：
                    // 正张力（tension<0）高频上扬、更紧；负张力高频衰减、更松。
                    let decibels = -6.0 * voice.tension;
                    for (i, magnitude) in self.warped.iter_mut().enumerate().skip(1) {
                        let weight = ((self.frequencies[i] - 1000.0) / 7000.0).clamp(0.0, 1.0);
                        if weight > 0.0 {
                            *magnitude += decibels * weight / 8.685_889;
                        }
                    }
                    if !self.tension_logged && voice.tension != 0.0 {
                        self.tension_logged = true;
                        note(format!(
                            "张力：张力系数 {:.2} · LF 形状 {:.2} 已到端点 · 改用高频倾斜 {:+.1} dB",
                            voice.tension, base, decibels
                        ));
                    }
                }
                for (i, value) in spectrum.iter_mut().take(count).enumerate() {
                    let magnitude = self.warped[i].exp() * voice.primary_gain;
                    replace_magnitude(value, magnitude);
                }
                spectrum[count][0] *= voice.primary_gain;
                spectrum[count][1] *= voice.primary_gain;
            }
            Component::Secondary => {
                let ratio = (f64::from(voice.secondary_gain) + 1e-8)
                    / (f64::from(voice.primary_gain) + 1e-8);
                let ratio = ratio as f32;
                let amount = ratio.log2().abs().min(1.0);
                // 气声支路也要跟着张力走一点：收紧时气息噪声偏亮（最多 3 dB），
                // 放松时偏暗。张力为 0 时系数恒为 1，与 0.12.30 完全一致。
                let tension_gain = -voice.tension * 3.0;
                for (i, value) in spectrum.iter_mut().take(count).enumerate() {
                    let frequency = self.frequencies[i];
                    let ramp = if ratio >= 1.0 {
                        ((frequency - 500.0) / 1500.0).clamp(0.0, 1.0)
                    } else {
                        ((frequency - 3000.0) / 4000.0).clamp(0.0, 1.0)
                    };
                    let weight =
                        ((f64::from(ramp) * 0.3 + 0.7 - 1.0) * f64::from(amount) + 1.0) as f32;
                    let mut gain = if voice.secondary_gain < 1.0 {
                        f64::from((1.0 - weight) * (1.0 - voice.secondary_gain))
                            + f64::from(voice.secondary_gain)
                            + 1e-8
                    } else {
                        (f64::from(weight) * (f64::from(voice.secondary_gain) + 1e-8).ln()).exp()
                    } as f32;
                    if tension_gain != 0.0 {
                        let tilt = ((frequency - 500.0) / 7500.0).clamp(0.0, 1.0);
                        gain *= 10.0_f32.powf(tension_gain * tilt / 20.0);
                    }
                    let magnitude = self.warped[i].exp() * gain;
                    replace_magnitude(value, magnitude);
                }
            }
        }
        if spectrum[..=count]
            .iter()
            .flatten()
            .any(|value| !value.is_finite())
        {
            return Err(VoiceError::new(
                "Vocoder voice controls produced a non-finite response",
            ));
        }
        Ok(())
    }
}

fn adjusted_shape(shape: f32, control: f32) -> f32 {
    // 0.1 端在 LF 脉冲里会退化（ra 直接取 1e-6），3.0 端会切到另一套形状公式，
    // 两头都容易出毛刺，留一点余量。
    let base = shape.clamp(0.3, 2.7);
    let control = control.clamp(-1.0, 1.0);
    let adjusted = base
        + control
            * if control > 0.0 {
                3.0 - base
            } else {
                base - 0.1
            };
    let convert = |value: f32| (value + 0.0749).ln() * -3.1276 - 6.7906;
    let original = convert(base);
    let difference = convert(adjusted) - original;
    let difference = if difference > 0.0 {
        ((f64::from(difference) / 3.0).tanh() * 3.0) as f32
    } else {
        difference
    };
    (((difference + original + 6.7906) / -3.1276).exp() - 0.0749).clamp(0.3, 2.7)
}

fn piecewise(x: &[f32; 5], y: &[f32; 5], value: f32) -> f32 {
    if value <= x[0] {
        return y[0];
    }
    let mut lower = 0;
    while lower + 1 < x.len() && x[lower + 1] < value {
        lower += 1;
    }
    if lower + 1 == x.len() {
        return y[lower];
    }
    (value - x[lower]) * (y[lower + 1] - y[lower]) / (x[lower + 1] - x[lower]) + y[lower]
}

fn uniform(values: &[f32], position: f32) -> f32 {
    if position <= 0.0 {
        return values[0];
    }
    if position + 1.01 >= values.len() as f32 {
        return values[values.len() - 1];
    }
    let lower = position as usize;
    values[lower] + (values[lower + 1] - values[lower]) * (position - lower as f32)
}

fn replace_magnitude(value: &mut Complex, magnitude: f32) {
    let phase = value[1].atan2(value[0]);
    let (sin, cos) = phase.sin_cos();
    *value = [magnitude * cos, magnitude * sin];
}

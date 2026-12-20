//! 四段均衡器：三个峰值频段 + 一个低频搁架，TPT 状态变量滤波器实现（与上游一致）。

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    LowShelf,
    Peak,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parameters {
    pub kind: Kind,
    pub frequency: f32,
    pub gain: f32,
    pub q: f32,
}

impl Parameters {
    pub fn quality(self) -> f32 {
        let root = (f64::from(self.gain.max(-60.0)) * 0.16609640474436813)
            .exp2()
            .sqrt();
        match self.kind {
            Kind::Peak => f64::from(self.q) * root,
            Kind::LowShelf => {
                1.0 / (((root + 1.0 / root) * (1.0 / f64::from(self.q) - 1.0) + 2.0).max(1e-5)).sqrt()
            }
        }
        .clamp(0.01, 100.0) as f32
    }

    /// 返回 `[a1, a2, a2*g, m0, m1, m2]` 六个系数。
    pub fn coefficients(self, sample_rate: u32) -> [f32; 6] {
        let normalized = (self.frequency / (sample_rate as f32 * 0.5)).clamp(0.001, 0.999);
        let mut g = (std::f32::consts::FRAC_PI_2 * normalized).tan();
        let amplitude = if self.gain > -60.0 {
            (0.166_096_4_f32 * self.gain).exp2()
        } else {
            0.0
        };
        let k = 1.0 / self.quality();
        let (m0, m1, m2) = match self.kind {
            Kind::Peak => (1.0, (amplitude - 1.0) * k, 0.0),
            Kind::LowShelf => {
                g /= amplitude.max(1e-5).sqrt().sqrt();
                let amplitude = amplitude.min(100.0);
                (1.0, (amplitude.sqrt() - 1.0) * k, amplitude - 1.0)
            }
        };
        let a1 = 1.0 / ((k + g) * g + 1.0);
        let a2 = a1 * g;
        [a1, a2, a2 * g, m0, m1, m2]
    }

    /// 数值求幅频响应（dB），供界面绘制均衡曲线。直接对单通道脉冲响应做 DFT，
    /// 与 [`Filter::process`] 使用同一组系数，因此曲线与实际听感一致。
    pub fn response_db(self, sample_rate: u32, frequencies: &[f32]) -> Vec<f32> {
        const TAPS: usize = 1024;
        let c = self.coefficients(sample_rate);
        let (mut i1, mut i2) = (0.0_f32, 0.0_f32);
        let mut impulse = [0.0_f32; TAPS];
        for (index, out) in impulse.iter_mut().enumerate() {
            let input = if index == 0 { 1.0 } else { 0.0 };
            let v3 = input - i2;
            let v1 = i1 * c[0] + v3 * c[1];
            let v2 = (i1 * c[1] + i2) + v3 * c[2];
            i1 = v1 + v1 - i1;
            i2 = v2 + v2 - i2;
            *out = (v1 * c[4] + input * c[3]) + v2 * c[5];
        }
        let rate = f64::from(sample_rate);
        frequencies
            .iter()
            .map(|&frequency| {
                let omega = 2.0 * std::f64::consts::PI * f64::from(frequency) / rate;
                // 用复旋转递推代替逐点 sin/cos：每个频点只需两次三角函数。
                let (sin_step, cos_step) = omega.sin_cos();
                let (mut cosine, mut sine) = (1.0_f64, 0.0_f64);
                let (mut real, mut imag) = (0.0_f64, 0.0_f64);
                for &value in &impulse {
                    real += f64::from(value) * cosine;
                    imag -= f64::from(value) * sine;
                    let next_cosine = cosine * cos_step - sine * sin_step;
                    let next_sine = sine * cos_step + cosine * sin_step;
                    cosine = next_cosine;
                    sine = next_sine;
                }
                let magnitude = (real * real + imag * imag).sqrt();
                (20.0 * magnitude.max(1e-6).log10()) as f32
            })
            .collect()
    }
}

pub struct Filter {
    parameters: Parameters,
    sample_rate: u32,
    previous: Option<[f32; 6]>,
    integrator1: [f32; 4],
    integrator2: [f32; 4],
}

impl Filter {
    pub fn new(parameters: Parameters, sample_rate: u32) -> Self {
        Self {
            parameters,
            sample_rate,
            previous: None,
            integrator1: [0.0; 4],
            integrator2: [0.0; 4],
        }
    }

    pub fn set_parameters(&mut self, parameters: Parameters) {
        self.parameters = parameters;
    }

    pub fn reset(&mut self) {
        self.previous = None;
        self.integrator1 = [0.0; 4];
        self.integrator2 = [0.0; 4];
    }

    pub fn process(&mut self, frames: &mut [[f32; 4]]) {
        let target = self.parameters.coefficients(self.sample_rate);
        let previous = self.previous.replace(target).unwrap_or(target);
        let reciprocal = 1.0 / frames.len().max(1) as f32;
        for (index, frame) in frames.iter_mut().enumerate() {
            let position = (index + 1) as f32;
            let c: [f32; 6] = std::array::from_fn(|i| {
                ((target[i] - previous[i]) * position) * reciprocal + previous[i]
            });
            for (lane, sample) in frame.iter_mut().enumerate() {
                let input = *sample;
                let v3 = input - self.integrator2[lane];
                let v1 = self.integrator1[lane] * c[0] + v3 * c[1];
                let v2 = (self.integrator1[lane] * c[1] + self.integrator2[lane]) + v3 * c[2];
                self.integrator1[lane] = v1 + v1 - self.integrator1[lane];
                self.integrator2[lane] = v2 + v2 - self.integrator2[lane];
                *sample = (v1 * c[4] + input * c[3]) + v2 * c[5];
            }
        }
    }
}
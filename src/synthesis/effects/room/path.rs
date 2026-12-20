//! 单条声学传播路径：按距离计算延迟、空气吸收与方向向量，输出 4 通道到
//! 主声像与三个方向维度（与上游 `effects/room/path.rs` 一致）。

const RING: usize = 1455;
const AIR: [f32; 4] = [-0.001, -0.005, -0.03, -0.231];
// 方向/增益向量与分数延迟读取做平滑，避免拉链噪声。
const VECTOR_STEP: f32 = f32::from_bits(0x39da740e);
const DELAY_STEP: f64 = 0.01;

#[derive(Clone, Copy, PartialEq)]
struct Geometry {
    delay: f64,
    gain: [f32; 4],
    direction: [f32; 3],
}

impl Geometry {
    fn new(position: [f32; 3], db: [f32; 4], invert: bool) -> Self {
        let x = position[0] - (-1.0);
        let y = position[1];
        let z = position[2] - 2.0;
        let distance = ((x * x + y * y) + z * z).sqrt().max(1e-5);
        let inverse = 1.0 / distance;
        let direction = [y * inverse, z * inverse, x * inverse];
        let seconds = (distance as f64 * 0.002_915_451_895_043_731_7).min(30.0) as f32;
        let delay = ((seconds as f64 * 48_000.0).round() as usize).min(RING - 1) as f64;
        let attenuation = distance.log10() * (-20.0);
        let gain = std::array::from_fn(|i| {
            let value = ((attenuation + db[i]) + (distance + (-1.0)) * AIR[i]) * 0.166_096_4_f32;
            let gain = value.exp2();
            let gain = if gain < 0.001 { 0.0 } else { gain };
            if invert { -gain } else { gain }
        });
        Self {
            delay,
            gain,
            direction,
        }
    }
}

pub(super) struct Path {
    ring: Vec<[f32; 4]>,
    cursor: usize,
    current: Geometry,
    target: Geometry,
}

impl Path {
    pub fn new(position: [f32; 3], db: [f32; 4], invert: bool) -> Self {
        let geometry = Geometry::new(position, db, invert);
        Self {
            ring: vec![[0.0; 4]; RING],
            cursor: 0,
            current: geometry,
            target: geometry,
        }
    }

    pub fn set_parameters(&mut self, position: [f32; 3], db: [f32; 4], invert: bool) {
        self.target = Geometry::new(position, db, invert);
    }

    pub fn add(&mut self, input: [f32; 4], output: &mut [f32; 4]) {
        self.ring[self.cursor] = input;
        slew(&mut self.current.gain, self.target.gain);
        slew(&mut self.current.direction, self.target.direction);
        let difference = self.target.delay - self.current.delay;
        self.current.delay = if difference.abs() > DELAY_STEP {
            (DELAY_STEP / difference.abs()).max(1e-5) * difference + self.current.delay
        } else {
            self.target.delay
        };
        let wrap = if (self.cursor as f64) < self.current.delay {
            RING as f64
        } else {
            0.0
        };
        let read = (wrap - self.current.delay + self.cursor as f64).clamp(0.0, (RING - 1) as f64);
        let first = read.floor() as usize;
        let next = (first + 1) % RING;
        let fraction = (read - first as f64) as f32;
        let sample: [f32; 4] = std::array::from_fn(|index| {
            (self.ring[next][index] - self.ring[first][index]) * fraction + self.ring[first][index]
        });
        self.cursor = (self.cursor + 1) % RING;
        for (i, value) in sample.into_iter().enumerate() {
            let value = value * self.current.gain[i];
            output[0] += value;
            for channel in 0..3 {
                output[channel + 1] += value * self.current.direction[channel];
            }
        }
    }
}

fn slew<const N: usize>(current: &mut [f32; N], target: [f32; N]) {
    let difference = current
        .iter()
        .zip(target)
        .map(|(current, target)| (target - current).abs())
        .fold(0.0_f32, f32::max);
    if difference <= VECTOR_STEP {
        *current = target;
        return;
    }
    let fraction = (VECTOR_STEP / difference).max(1e-5);
    for (current, target) in current.iter_mut().zip(target) {
        *current = fraction * (target - *current) + *current;
    }
}

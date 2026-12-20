//! 房间声学用的四频带分频网络（三个 Linkwitz-Riley 分频点，共 6 个二阶节）。

const FILTERS: [[f32; 5]; 6] = [
    [0.465_153_07, -0.930_306_14, 0.465_153_07, -0.620_204_1, 0.240_408_21],
    [0.155_051_02, 0.310_102_05, 0.155_051_02, -0.620_204_1, 0.240_408_21],
    [0.830_898_05, -1.661_796_1, 0.830_898_05, -1.632_993_2, 0.690_598_9],
    [0.014_401_440_5, 0.028_802_881, 0.014_401_440_5, -1.632_993_2, 0.690_598_9],
    [0.954_774, -1.909_548, 0.954_774, -1.907_501_6, 0.911_594_5],
    [0.001_023_217_7, 0.002_046_435_4, 0.001_023_217_7, -1.907_501_6, 0.911_594_5],
];

#[derive(Default)]
pub(super) struct Crossover {
    state: [[f32; 4]; 6],
    initialized: bool,
}

impl Crossover {
    fn cascade(&mut self, index: usize, input: f32) -> f32 {
        let [b0, b1, b2, a1, a2] = FILTERS[index];
        let state = &mut self.state[index];
        let first = b0 * input + state[0];
        state[0] = (b1 * input + state[1]) - a1 * first;
        state[1] = b2 * input - a2 * first;
        let second = b0 * first + state[2];
        state[2] = (b1 * first + state[3]) - a1 * second;
        state[3] = b2 * first - a2 * second;
        second
    }

    /// 输出 `[低频, 中低频, 中高频, 高频]`。
    pub fn process(&mut self, input: f32) -> [f32; 4] {
        if !self.initialized {
            let b0 = FILTERS[0][0];
            self.state[0] = [input * (-b0), input * b0, input * (-b0), input * b0];
            self.initialized = true;
        }
        let high = self.cascade(0, input);
        let low = self.cascade(1, input);
        let middle_high = self.cascade(2, low);
        let low = self.cascade(3, low);
        let middle_low = self.cascade(4, low);
        let low = self.cascade(5, low);
        [low, middle_low, middle_high, high]
    }
}

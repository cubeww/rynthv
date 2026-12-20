//! 与上游 `inference/slicer2.py` 对齐的静音切片器：按 20 ms 一帧的 RMS 找出
//! 静音段，把长音频切成若干段分别送进模型（`threshold=-40 dB`、`min_length=1000 ms`、
//! `min_interval=200 ms`、`max_sil_kept=100 ms`）。

/// 一段待推理的音频，`offset` 为它在原始波形里的起始秒数。
#[derive(Clone, Debug)]
pub struct Chunk {
    pub offset: f64,
    pub begin: usize,
    pub end: usize,
}

pub struct Slicer {
    sr: usize,
    threshold: f32,
    hop_size: usize,
    win_size: usize,
    min_length: usize,
    min_interval: usize,
    max_sil_kept: usize,
}

fn rounded(value: f64) -> usize {
    value.round().max(0.0) as usize
}

/// 与 `numpy.argmin` 一致：并列时取最靠前的下标。
fn argmin(values: &[f32]) -> usize {
    let mut best = 0usize;
    for (index, value) in values.iter().enumerate() {
        if *value < values[best] {
            best = index;
        }
    }
    best
}

/// 逐帧 RMS（居中窗口，边界补零），与上游 `get_rms` 的滑窗一致。
fn frame_rms(samples: &[f32], win_size: usize, hop_size: usize) -> Vec<f32> {
    let length = samples.len();
    let pad = win_size / 2;
    let frames = (length + hop_size) / hop_size;
    let mut out = Vec::with_capacity(frames);
    for frame in 0..frames {
        let origin = frame * hop_size;
        let mut sum = 0.0f64;
        // 窗口覆盖 padded[origin .. origin + win_size]，映射回原数组是
        // samples[origin + j - pad]。
        let first = origin as isize - pad as isize;
        let mut j = 0usize;
        while j < win_size {
            let index = first + j as isize;
            if index >= 0 && (index as usize) < length {
                let value = f64::from(samples[index as usize]);
                sum += value * value;
            }
            j += 1;
        }
        out.push((sum / win_size as f64).sqrt() as f32);
    }
    out
}

impl Slicer {
    /// 取上游 extract 命令的默认参数（采样率按模型要求传入，通常是 44100）。
    pub fn for_extract(sr: usize) -> Self {
        let min_interval_ms = 200.0f64;
        let hop_ms = 20.0f64;
        let min_interval_raw = sr as f64 * min_interval_ms / 1000.0;
        let hop_size = rounded(sr as f64 * hop_ms / 1000.0).max(1);
        let win_size = rounded(min_interval_raw).min(4 * hop_size).max(1);
        Self {
            sr,
            threshold: 10f32.powf(-40.0 / 20.0),
            hop_size,
            win_size,
            min_length: rounded(sr as f64 * 1000.0 / 1000.0 / hop_size as f64),
            min_interval: rounded(min_interval_raw / hop_size as f64),
            max_sil_kept: rounded(sr as f64 * 100.0 / 1000.0 / hop_size as f64),
        }
    }

    fn slice_range(&self, begin: usize, end: usize) -> Chunk {
        let hop = self.hop_size;
        Chunk {
            offset: (begin * hop) as f64 / self.sr as f64,
            begin: begin * hop,
            end: end.saturating_mul(hop),
        }
    }

    /// 先按静音切片，再把超过 `max_seconds` 的片段在低能量处切开。
    pub fn split_with_limit(&self, samples: &[f32], max_seconds: f64) -> Vec<Chunk> {
        let chunks = self.slice(samples);
        split_long_chunks(samples, self.sr, chunks, max_seconds)
    }

    pub fn slice(&self, samples: &[f32]) -> Vec<Chunk> {
        let hop = self.hop_size;
        if samples.len().div_ceil(hop) <= self.min_length {
            return vec![Chunk {
                offset: 0.0,
                begin: 0,
                end: samples.len(),
            }];
        }
        let rms_list = frame_rms(samples, self.win_size, hop);
        let mut sil_tags: Vec<(usize, usize)> = Vec::new();
        let mut silence_start: Option<usize> = None;
        let mut clip_start = 0usize;
        for (index, rms) in rms_list.iter().enumerate() {
            if *rms < self.threshold {
                if silence_start.is_none() {
                    silence_start = Some(index);
                }
                continue;
            }
            let Some(start) = silence_start else {
                continue;
            };
            let is_leading_silence = start == 0 && index > self.max_sil_kept;
            let need_slice_middle = index - start >= self.min_interval
                && index - clip_start >= self.min_length;
            if !is_leading_silence && !need_slice_middle {
                silence_start = None;
                continue;
            }
            if index - start <= self.max_sil_kept {
                let pos = argmin(&rms_list[start..=index]) + start;
                if start == 0 {
                    sil_tags.push((0, pos));
                } else {
                    sil_tags.push((pos, pos));
                }
                clip_start = pos;
            } else if index - start <= self.max_sil_kept * 2 {
                let window_from = index - self.max_sil_kept;
                let window_to = start + self.max_sil_kept + 1;
                let pos = argmin(&rms_list[window_from..window_to]) + window_from;
                let pos_l = argmin(&rms_list[start..start + self.max_sil_kept + 1]) + start;
                let pos_r = argmin(&rms_list[window_from..=index]) + window_from;
                if start == 0 {
                    sil_tags.push((0, pos_r));
                    clip_start = pos_r;
                } else {
                    sil_tags.push((pos_l.min(pos), pos_r.max(pos)));
                    clip_start = pos_r.max(pos);
                }
            } else {
                let pos_l = argmin(&rms_list[start..start + self.max_sil_kept + 1]) + start;
                let window_from = index - self.max_sil_kept;
                let pos_r = argmin(&rms_list[window_from..=index]) + window_from;
                if start == 0 {
                    sil_tags.push((0, pos_r));
                } else {
                    sil_tags.push((pos_l, pos_r));
                }
                clip_start = pos_r;
            }
            silence_start = None;
        }
        let total_frames = rms_list.len();
        if let Some(start) = silence_start
            && total_frames - start >= self.min_interval
        {
            let silence_end = total_frames.min(start + self.max_sil_kept);
            let pos = argmin(&rms_list[start..=silence_end.min(total_frames - 1)]) + start;
            sil_tags.push((pos, total_frames + 1));
        }
        if sil_tags.is_empty() {
            return vec![Chunk {
                offset: 0.0,
                begin: 0,
                end: samples.len(),
            }];
        }
        let mut chunks = Vec::new();
        let mut push = |chunk: Chunk| {
            let end = chunk.end.min(samples.len());
            if chunk.begin < end {
                chunks.push(Chunk { end, ..chunk });
            }
        };
        if sil_tags[0].0 > 0 {
            push(self.slice_range(0, sil_tags[0].0));
        }
        for pair in sil_tags.windows(2) {
            push(self.slice_range(pair[0].1, pair[1].0));
        }
        if sil_tags[sil_tags.len() - 1].1 < total_frames {
            push(self.slice_range(sil_tags[sil_tags.len() - 1].1, total_frames));
        }
        chunks
    }
}

/// 把超过 `max_seconds` 的片段再切开：在每段允许的前 50%–100% 区间里
/// 找能量最低的帧作为切点，尽量落在字间/换气处，避免整段注意力矩阵
/// 在手机上把内存撑爆。
pub fn split_long_chunks(
    samples: &[f32],
    sr: usize,
    chunks: Vec<Chunk>,
    max_seconds: f64,
) -> Vec<Chunk> {
    let max_samples = (max_seconds * sr as f64) as usize;
    let hop = (sr as f64 * 0.02).round().max(1.0) as usize;
    if max_samples < hop * 4 {
        return chunks;
    }
    let mut out = Vec::new();
    for chunk in chunks {
        let mut position = chunk.begin;
        let chunk_end = chunk.end.min(samples.len());
        while chunk_end.saturating_sub(position) > max_samples {
            let limit = (position + max_samples).min(chunk_end);
            let frames = (limit - position) / hop;
            let from_frame = frames / 2;
            let mut best_frame = frames;
            let mut best_energy = f64::INFINITY;
            for frame in from_frame..frames {
                let start = position + frame * hop;
                let slice = &samples[start..start + hop];
                let energy: f64 = slice.iter().map(|v| f64::from(*v) * f64::from(*v)).sum();
                if energy < best_energy {
                    best_energy = energy;
                    best_frame = frame;
                }
            }
            let cut = position + best_frame * hop;
            if cut > position {
                out.push(Chunk {
                    offset: position as f64 / sr as f64,
                    begin: position,
                    end: cut,
                });
                position = cut;
            } else {
                let cut = limit;
                out.push(Chunk {
                    offset: position as f64 / sr as f64,
                    begin: position,
                    end: cut,
                });
                position = cut;
            }
        }
        if chunk_end > position {
            out.push(Chunk {
                offset: position as f64 / sr as f64,
                begin: position,
                end: chunk_end,
            });
        }
    }
    out
}
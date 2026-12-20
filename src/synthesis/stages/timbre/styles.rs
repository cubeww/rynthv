use std::sync::Arc;

use crate::synthesis::{
    inference::Sequence,
    voice::{PreparedTree, Result, VoiceError},
};

/// Form each style vector as the neutral row plus weighted style rows.
pub struct TimbreStyles {
    pub neutral: Arc<[f32]>,
    pub variants: Vec<Arc<[f32]>>,
}

impl TimbreStyles {
    pub fn prepare(tree: &PreparedTree, node: usize) -> Result<Self> {
        let children = &tree.node(node)?.children;
        if children.len() != 2 {
            return Err(VoiceError::new(
                "Timbre style map requires the vector list and coefficients",
            ));
        }
        let vectors: Vec<Arc<[f32]>> = tree
            .node(children[0])?
            .children
            .iter()
            .map(|&index| {
                tree.tensor(index)?
                    .vector()
                    .map(Arc::from)
                    .ok_or_else(|| VoiceError::new("Timbre style row is not a float vector"))
            })
            .collect::<Result<_>>()?;
        let (neutral, variants) = vectors
            .split_first()
            .ok_or_else(|| VoiceError::new("Timbre style map has no neutral row"))?;
        if neutral.is_empty() || variants.iter().any(|row| row.len() != neutral.len()) {
            return Err(VoiceError::new(
                "Timbre style rows have incompatible dimensions",
            ));
        }
        Ok(Self {
            neutral: Arc::clone(neutral),
            variants: variants.to_vec(),
        })
    }

    /// Weights are the already resolved per-style coefficients for this branch.
    /// A primary and a secondary branch may use different weights.
    pub fn blend(&self, weights: &[f32]) -> Result<Vec<f32>> {
        if weights.len() != self.variants.len() || weights.iter().any(|x| !x.is_finite()) {
            return Err(VoiceError::new(
                "Timbre style coefficient count or value is invalid",
            ));
        }
        let mut output = self.neutral.to_vec();
        for (row, &weight) in self.variants.iter().zip(weights) {
            for (target, &value) in output.iter_mut().zip(row.iter()) {
                *target += value * weight;
            }
        }
        Ok(output)
    }

    /// Read weights at absolute source frames.
    ///
    /// 唱法权重表可能只覆盖当前推进的一段（分段渲染时每段重新准备条件），也可能
    /// 与模型的唱法列数不一致。这类形状差异不该让整台声库合成失败：能对上的按
    /// 绝对帧取，对不上的按比例映射，缺的列按 0 处理，只在首次记一行日志。
    pub fn sample_frames(
        &self,
        weights: Option<&Sequence>,
        total_frames: usize,
        first_frame: usize,
        positions: &[usize],
    ) -> Result<Sequence> {
        if positions.iter().any(|&position| position >= total_frames) {
            return Err(VoiceError::new("Vocal-mode frame lies outside its owner"));
        }
        let width = self.neutral.len();
        let span = total_frames.saturating_sub(first_frame).max(1);
        let usable = weights.filter(|weights| {
            weights.frames != 0
                && weights.channels != 0
                && weights.values.iter().all(|value| value.is_finite())
        });
        if let Some(weights) = usable
            && (weights.frames != total_frames
                || weights.frames != span
                || weights.channels != self.variants.len())
        {
            report_mismatch(weights.frames, weights.channels, span, self.variants.len());
        }
        let columns = usable.map_or(0, |weights| weights.channels.min(self.variants.len()));
        let map = |position: usize| -> usize {
            let Some(weights) = usable else { return 0 };
            let last = weights.frames - 1;
            if weights.frames == total_frames {
                position.min(last)
            } else if weights.frames == span {
                position.saturating_sub(first_frame).min(last)
            } else {
                (position.saturating_sub(first_frame))
                    .saturating_mul(weights.frames)
                    .checked_div(span)
                    .unwrap_or(0)
                    .min(last)
            }
        };
        let mut output = Sequence::zeros(positions.len(), width)?;
        for (target, &position) in output.values.chunks_exact_mut(width).zip(positions) {
            target.copy_from_slice(&self.neutral);
            let Some(weights) = usable else { continue };
            let index = map(position);
            let Some(row) = weights.frame(index).ok() else {
                continue;
            };
            for (variant, &weight) in self.variants.iter().zip(row).take(columns) {
                if weight == 0.0 {
                    continue;
                }
                for (value, &offset) in target.iter_mut().zip(variant.iter()) {
                    *value += offset * weight;
                }
            }
        }
        Ok(output)
    }
}

fn report_mismatch(frames: usize, channels: usize, span: usize, variants: usize) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static ONCE: AtomicBool = AtomicBool::new(false);
    if ONCE.swap(true, Ordering::Relaxed) {
        return;
    }
    crate::diagnostics::note(&format!(
        "音色：唱法权重 {frames} 帧 × {channels} 列对齐到 {span} 帧 × {variants} 个唱法，按最近帧取值"
    ));
}

//! Current-owner frame conditioning, projected only as the stream consumes it.
use std::{ops::Range, sync::OnceLock};

use crate::synthesis::{
    inference::Sequence,
    stages::f0::features::ExpandedFeatures,
    voice::{Result, VoiceError},
};

use super::TimbreNetwork;

const BLOCK_FRAMES: usize = 256;

/// 一块帧特征。16 子节点网络还要一份「点式」分支（无卷积上下文），
/// 它和卷积分支行数相同但数值不同，不能互相顶替。
struct FrameBlock {
    convolutional: Sequence,
    pointwise: Option<Vec<f32>>,
}

impl FrameBlock {
    fn slice_values(&self, rows: Range<usize>, pointwise: bool) -> Result<&[f32]> {
        if rows.start > rows.end || rows.end > self.convolutional.frames {
            return Err(VoiceError::new("音色特征块的行区间越界"));
        }
        let values = if pointwise {
            self.pointwise.as_deref().ok_or_else(|| {
                VoiceError::new("16 子节点均值投影缺少单独的点式特征分支")
            })?
        } else {
            &self.convolutional.values
        };
        let width = self.convolutional.channels;
        let selected = &values[rows.start * width..rows.end * width];
        if pointwise && selected.iter().any(|value| !value.is_finite()) {
            return Err(VoiceError::new("点式音色特征含非法数值"));
        }
        Ok(selected)
    }
}

/// Frame conditions shared by all cursors of one immutable owner revision.
/// The blocks contain independent projection results, never recurrent state or
/// a previous edit's synthesis result. Dropping the prepared owner releases all.
pub struct PreparedTimbreFrames {
    expanded: ExpandedFeatures,
    channels: usize,
    pub(super) note_frames: Vec<usize>,
    blocks: Vec<OnceLock<FrameBlock>>,
}

impl PreparedTimbreFrames {
    pub(super) fn new(
        expanded: ExpandedFeatures,
        channels: usize,
        note_frames: Vec<usize>,
    ) -> Self {
        let blocks = (0..expanded.frames.div_ceil(BLOCK_FRAMES))
            .map(|_| OnceLock::new())
            .collect();
        Self {
            expanded,
            channels,
            note_frames,
            blocks,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.expanded.frames
    }

    pub(super) fn rows(
        &self,
        network: &TimbreNetwork<'_>,
        range: Range<usize>,
    ) -> Result<Sequence> {
        self.branch_rows(network, range, false)
    }

    /// 16 子节点网络用的点式分支（不带卷积上下文）。
    pub(super) fn pointwise_rows(
        &self,
        network: &TimbreNetwork<'_>,
        range: Range<usize>,
    ) -> Result<Sequence> {
        self.branch_rows(network, range, true)
    }

    fn branch_rows(
        &self,
        network: &TimbreNetwork<'_>,
        range: Range<usize>,
        pointwise: bool,
    ) -> Result<Sequence> {
        if range.start > range.end || range.end > self.len() {
            return Err(VoiceError::new("音色特征区间越界"));
        }
        let mut values = Vec::with_capacity(range.len() * self.channels);
        let mut position = range.start;
        while position < range.end {
            let index = position / BLOCK_FRAMES;
            let block_start = index * BLOCK_FRAMES;
            let block_end = (block_start + BLOCK_FRAMES).min(self.len());
            let slot = &self.blocks[index];
            if slot.get().is_none() {
                crate::synthesis::execution::checkpoint()?;
                // project_range reads the real convolution support from the
                // complete owner's expansion before cropping these rows.
                let projected = network
                    .feature_network
                    .project_range(&self.expanded, block_start..block_end)?;
                if projected
                    .convolutional
                    .iter()
                    .any(|value| !value.is_finite())
                {
                    return Err(VoiceError::new("Invalid timbre projected feature value"));
                }
                let block = FrameBlock {
                    convolutional: Sequence::new(
                        projected.frames,
                        self.channels,
                        projected.convolutional,
                    )?,
                    pointwise: projected.pointwise,
                };
                // Concurrent readers may compute the same immutable block.
                // Publication keeps only the first successful result.
                let _ = slot.set(block);
            }
            let block = slot.get().expect("projected block was published above");
            let end = range.end.min(block_end);
            values.extend_from_slice(block.slice_values(
                position - block_start..end - block_start,
                pointwise,
            )?);
            position = end;
        }
        Sequence::new(range.len(), self.channels, values)
    }
}

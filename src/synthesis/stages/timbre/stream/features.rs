use std::{ops::Range, sync::Arc};

use super::super::{PreparedTimbreFrames, TimbreNetwork};
use crate::synthesis::{
    inference::Sequence,
    voice::{Result, VoiceError},
};

pub(super) enum Features {
    Dense(Sequence),
    Prepared {
        source: Arc<PreparedTimbreFrames>,
        first_frame: usize,
    },
}

impl Features {
    /// 16 子节点音色网络的 PPG 均值分支只认「按块缓存的点式特征」。
    pub fn pointwise_slice_frames(
        &self,
        network: &TimbreNetwork<'_>,
        range: Range<usize>,
    ) -> Result<Sequence> {
        if range.start > range.end || range.end > self.frames() {
            return Err(VoiceError::new("点式音色特征区间越界"));
        }
        match self {
            Self::Dense(_) => Err(VoiceError::new(
                "16 子节点带均值投影时必须提供单独缓存的点式特征",
            )),
            Self::Prepared {
                source,
                first_frame,
            } => source.pointwise_rows(network, first_frame + range.start..first_frame + range.end),
        }
    }

    pub fn frames(&self) -> usize {
        match self {
            Self::Dense(rows) => rows.frames,
            Self::Prepared {
                source,
                first_frame,
            } => source.len() - first_frame,
        }
    }

    pub fn slice_frames(
        &self,
        network: &TimbreNetwork<'_>,
        range: Range<usize>,
    ) -> Result<Sequence> {
        if range.start > range.end || range.end > self.frames() {
            return Err(VoiceError::new(
                "Timbre stream feature interval is out of bounds",
            ));
        }
        match self {
            Self::Dense(rows) => rows.slice_frames(range),
            Self::Prepared {
                source,
                first_frame,
            } => source.rows(network, first_frame + range.start..first_frame + range.end),
        }
    }
}

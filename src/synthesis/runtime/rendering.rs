//! 已经排进合成队列、但音频还没出来的时间区间。
//!
//! 手机合成慢，一首歌要几十秒才出声。编排和钢琴窗按这里返回的区间画一层浅色
//! 遮罩，用户就能看到「这一段还在算」，而不是干等。

use super::Runtime;
use crate::synthesis::{
    audio::live::{LIVE_BLOCK_FRAMES, LiveBlock},
    plan::{Coverage, OwnerId},
};
use std::ops::Range;

impl Runtime {
    /// 返回某个音符组在 `visible`（blick）范围内仍然待合成的时间区间。
    pub fn rendering_ranges(&self, track: u64, owner: OwnerId, visible: Range<i64>) -> Vec<Range<i64>> {
        if self.stats.running == 0 && self.stats.queued == 0 {
            return Vec::new();
        }
        let plan = self.planner.plan();
        let Some(request) = plan.requests.get(&owner) else {
            return Vec::new();
        };
        if plan
            .output_controls
            .get(&owner)
            .is_none_or(|controls| controls.track_id != track || controls.reference_muted)
        {
            return Vec::new();
        }
        let Some(voice) = self.routes.get(&owner).and_then(|key| self.voices.get(key)) else {
            return Vec::new();
        };
        if voice.error.is_some() || voice.failures.iter().any(|(failed, _)| *failed == owner) {
            return Vec::new();
        }
        let coverage = request.coverage;
        if coverage.sample_rate == 0 || coverage.sample_end.0 <= coverage.sample_start.0 {
            return Vec::new();
        }
        // 不看「是否已发布」：改过的组还挂着上一版的发布记录，但音频确实没算好。
        // 已经填好的块不是 Pending，遮罩会自己消失。
        let mut ranges = Vec::new();
        match voice.live.as_ref() {
            // 已经在逐块出音频：只遮还没填的块，能看到遮罩一段段退去。
            Some(live) => {
                let first = block_at(coverage.sample_start.0);
                let last = block_at(coverage.sample_end.0).min(live.block_count());
                let mut pending: Option<usize> = None;
                for block in first..last {
                    let waiting = live
                        .block(block)
                        .is_none_or(|state| matches!(*state, LiveBlock::Pending));
                    match (waiting, pending) {
                        (true, None) => pending = Some(block),
                        (false, Some(start)) => {
                            push(&mut ranges, &coverage, start, block, &visible);
                            pending = None;
                        }
                        _ => {}
                    }
                }
                if let Some(start) = pending {
                    push(&mut ranges, &coverage, start, last, &visible);
                }
            }
            // 还没开始出音频：整段都算待合成。
            None => push(&mut ranges, &coverage, first_block(&coverage), last_block(&coverage), &visible),
        }
        merge(ranges)
    }
}

impl Runtime {
    /// 整首歌还剩多少没算完（按已发布的音频块估算），给状态栏用。
    pub fn render_percent(&self) -> Option<u8> {
        if self.stats.running == 0 && self.stats.queued == 0 {
            return None;
        }
        let mut total = 0_usize;
        let mut done = 0_usize;
        for voice in self.voices.values() {
            let Some(live) = &voice.live else {
                continue;
            };
            for index in 0..live.block_count() {
                total += 1;
                if live
                    .block(index)
                    .is_some_and(|state| !matches!(*state, LiveBlock::Pending))
                {
                    done += 1;
                }
            }
        }
        (total > 0).then(|| (done.saturating_mul(100) / total) as u8)
    }
}

fn block_at(sample: i64) -> usize {
    usize::try_from(sample.max(0)).unwrap_or(usize::MAX) / LIVE_BLOCK_FRAMES
}

fn first_block(coverage: &Coverage) -> usize {
    block_at(coverage.sample_start.0)
}

fn last_block(coverage: &Coverage) -> usize {
    block_at(coverage.sample_end.0).max(first_block(coverage) + 1)
}

/// 采样帧 → blick：按这组自己的覆盖范围线性映射，不用经过曲速表。
fn to_blick(coverage: &Coverage, frame: i64) -> i64 {
    let span = coverage.sample_end.0 - coverage.sample_start.0;
    if span <= 0 {
        return coverage.start.0;
    }
    let offset = (frame - coverage.sample_start.0).clamp(0, span);
    let beats = coverage.end.0 - coverage.start.0;
    coverage.start.0 + (offset as i128 * beats as i128 / span as i128) as i64
}

fn push(ranges: &mut Vec<Range<i64>>, coverage: &Coverage, first: usize, last: usize, visible: &Range<i64>) {
    if last <= first {
        return;
    }
    let start = to_blick(coverage, first as i64 * LIVE_BLOCK_FRAMES as i64);
    let end = to_blick(coverage, last as i64 * LIVE_BLOCK_FRAMES as i64);
    let start = start.max(visible.start);
    let end = end.min(visible.end);
    if start < end {
        ranges.push(start..end);
    }
}

fn merge(mut ranges: Vec<Range<i64>>) -> Vec<Range<i64>> {
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<i64>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(previous) = merged.last_mut()
            && range.start <= previous.end
        {
            previous.end = previous.end.max(range.end);
            continue;
        }
        merged.push(range);
    }
    merged
}

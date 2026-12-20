//! SV2（AI 2）声码器的逐帧噪声种子。
//!
//! 原版编辑器给每个声学帧一个由音素文本派生的种子，噪声因此逐帧重新起算；
//! SV1 则是一条固定种子的连续流。这里按同样的意图生成：先用整段音素文本
//! 定一个基态，再按帧推进 LCG，保证同一首歌重渲染结果一致。

use crate::synthesis::score::PreparedPhrase;

const MULTIPLIER: u64 = 0x5851_f42d_4c95_7f2d;
const FRAME_INCREMENT: u64 = 0x8765_4321;

/// 为 `frames` 个声学帧准备种子。
pub fn for_phrase(phrase: &PreparedPhrase, first_frame: usize, frames: usize) -> Vec<u64> {
    let mut state = text_signature(phrase);
    let mut seeds = Vec::with_capacity(frames.saturating_sub(first_frame));
    for index in 0..frames {
        state = state.wrapping_mul(MULTIPLIER).wrapping_add(FRAME_INCREMENT);
        if index >= first_frame {
            seeds.push(state);
        }
    }
    seeds
}

/// 音素文本的 64 位签名（FNV-1a 变体），同一段歌词必得同一个基态。
fn text_signature(phrase: &PreparedPhrase) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for note in &phrase.notes {
        for phone in &note.phones {
            for byte in phone.as_bytes() {
                hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash = (hash ^ u64::from(b','))
                .wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash = (hash ^ u64::from(b'_'))
            .wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
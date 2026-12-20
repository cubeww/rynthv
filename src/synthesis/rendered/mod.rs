//! Immutable synthesis output and the display data prepared alongside its PCM.
//!
//! Waveform queries share the rendered samples and use a peak pyramid. Neither
//! painting nor owner-cache publication needs to scan or copy an entire clip.

pub mod patch;
mod phonemes;
mod pitch;
mod snapshot;
mod waveform;

pub use phonemes::{PhonemeSnapshot, RenderedPhoneme, RenderedPhonemeTrack, SourcePhone};
pub use pitch::PitchTrack;
pub use snapshot::{VisualFlash, VisualPatch, VisualPiece, VisualSnapshot, VisualTimeline};
pub use waveform::Waveform;

use super::{audio::RenderedAudio, engine::OwnerSynthesis};
use std::sync::Arc;

#[derive(Debug)]
pub struct RenderedClip {
    pub audio: Arc<RenderedAudio>,
    pub visuals: Arc<RenderVisuals>,
    /// 神经阶段的可复用中间结果。标准版（单元拼接）没有这些阶段，
    /// 整句渲染完就不再需要声学上下文，因此这里是可选的。
    pub state: Option<Arc<OwnerSynthesis>>,
}

impl RenderedClip {
    /// Shared PCM is counted once, even though the waveform also retains it.
    /// Prepared synthesis context is retained for the next completed edit.
    pub fn memory_bytes(&self) -> usize {
        std::mem::size_of_val(self.audio.samples())
            .saturating_add(self.visuals.memory_bytes())
            .saturating_add(
                self.state
                    .as_deref()
                    .map_or(0, |state| state.memory_bytes()),
            )
    }
}

#[derive(Debug)]
pub struct RenderVisuals {
    pub pitch: PitchTrack,
    pub phonemes: RenderedPhonemeTrack,
    pub waveform: Waveform,
}

impl RenderVisuals {
    /// Additional display storage; the clip owns the shared PCM allocation.
    pub fn memory_bytes(&self) -> usize {
        self.pitch
            .memory_bytes()
            .saturating_add(self.phonemes.memory_bytes())
            .saturating_add(self.waveform.memory_bytes())
    }
}

//! Persistent vocoder feature inference with branch-latency alignment.

use std::collections::VecDeque;

use crate::synthesis::{
    inference::{ModelRuntime, Sequence, recurrent::GruState},
    voice::{Result, VoiceError},
};

use super::{
    condition::CHANNELS,
    excitation::ExcitationFrame,
    metadata,
    output::FrameMetadata,
    source,
    spectral_heads::SpectralHeads,
    stage::{VocoderParameters, VocoderStage},
    stream_queue::FrameQueue,
    voice_control::{SpectralControl, VoiceControl},
};

/// All queues share input-frame zero. A branch may get ahead of another, but
/// neither its local batch length nor its latency can change frame pairing.
pub(crate) struct ParameterStream<'a> {
    pub(crate) stage: VocoderStage<'a>,
    pub(crate) runtime: ModelRuntime<'a>,
    positional: Option<GruState>,
    heads: SpectralHeads,
    input_frames: usize,
    output_frames: usize,
    finished: bool,
    physical: FrameQueue,
    logits: FrameQueue,
    normalized: FrameQueue,
    spectra: [FrameQueue; 3],
    harmonic: FrameQueue,
    excitation: VecDeque<ExcitationFrame>,
    metadata: VecDeque<FrameMetadata>,
    voice_controls: VecDeque<SpectralControl>,
}

impl<'a> ParameterStream<'a> {
    pub(crate) fn new(stage: VocoderStage<'a>) -> Result<Self> {
        let heads = SpectralHeads::prepare(stage.tree, stage.modules.spectral_heads)?;
        if heads.head_count() != 3 || heads.channels() != 512 {
            return Err(VoiceError::new(
                "Vocoder requires three 512-channel spectral heads",
            ));
        }
        let positional = stage.positional.as_ref().map(|model| model.new_state());
        let runtime = ModelRuntime::new(stage.tree);
        Ok(Self {
            stage,
            runtime,
            positional,
            heads,
            input_frames: 0,
            output_frames: 0,
            finished: false,
            physical: FrameQueue::new(CHANNELS),
            logits: FrameQueue::new(1),
            normalized: FrameQueue::new(CHANNELS),
            spectra: std::array::from_fn(|_| FrameQueue::new(512)),
            harmonic: FrameQueue::new(10),
            excitation: VecDeque::new(),
            metadata: VecDeque::new(),
            voice_controls: VecDeque::new(),
        })
    }

    /// Accept consecutive physical and metadata frames. Position conditioning
    /// and the GRU remain continuous even when downstream convolutions delay
    /// output. Only a final batch flushes right context and closes the stream.
    pub(crate) fn process(
        &mut self,
        physical: &Sequence,
        controls: Option<&Sequence>,
        voice_controls: Option<&[VoiceControl]>,
        final_batch: bool,
    ) -> Result<VocoderParameters> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.prepare_parameters");
        if self.finished {
            return Err(VoiceError::new(
                "Vocoder parameter stream has already finished",
            ));
        }
        physical.validate()?;
        let metadata = metadata::from_timbre(controls, physical.frames)?;
        let normalized = self.stage.condition.normalize(physical)?;
        if voice_controls.is_some_and(|values| values.len() != physical.frames) {
            return Err(VoiceError::new(
                "Vocoder voice controls do not align with acoustic frames",
            ));
        }
        for frame in 0..physical.frames {
            let voice = voice_controls.map_or_else(VoiceControl::default, |values| values[frame]);
            voice.validate()?;
            let row = physical.frame(frame)?;
            if !row[2].is_finite() {
                return Err(VoiceError::new("Invalid vocoder physical source shape"));
            }
            self.voice_controls.push_back(SpectralControl {
                voice,
                f0_hz: row[1],
                shape: row[2],
            });
        }
        let input_frames = self
            .input_frames
            .checked_add(physical.frames)
            .ok_or_else(|| VoiceError::new("Vocoder frame count overflows"))?;
        // An empty initial stream has no model context to flush. Likewise an
        // empty non-final batch cannot make any pending future context ready.
        if physical.frames == 0 && (!final_batch || self.input_frames == 0) {
            self.finished = final_batch;
            return self.take_ready(final_batch);
        }
        self.metadata.extend(metadata);
        self.physical.push(physical.clone())?;
        self.normalized.push(normalized.clone())?;
        let features = {
            #[cfg(feature = "synth-profile")]
            let _profile = crate::synthesis::profiling::span("vocoder.conditioned_network");
            if let Some(model) = &self.stage.positional {
                let positions = (self.input_frames..input_frames)
                    .map(|position| {
                        u32::try_from(position)
                            .map_err(|_| VoiceError::new("Vocoder frame position exceeds u32"))
                    })
                    .collect::<Result<Vec<_>>>()?;
                let recurrent = model.execute(
                    &normalized,
                    &positions,
                    self.positional.as_mut().expect("prepared positional state"),
                )?;
                self.runtime.execute_conditioned(
                    self.stage.modules.conditioned_network,
                    &normalized,
                    &recurrent,
                    final_batch,
                )?
            } else {
                // The SV1 network streams without a condition tensor.
                self.runtime.execute(
                    self.stage.modules.conditioned_network,
                    &normalized,
                    final_batch,
                )?
            }
        };
        self.input_frames = input_frames;
        let spectra = self
            .heads
            .execute(&mut self.runtime, &features, final_batch)?;
        for (queue, spectrum) in self.spectra.iter_mut().zip(spectra) {
            queue.push(spectrum)?;
        }
        let harmonic = {
            #[cfg(feature = "synth-profile")]
            let _profile = crate::synthesis::profiling::span("vocoder.gain_network");
            self.runtime
                .execute(self.stage.modules.gain_network, &features, final_batch)?
        };
        self.harmonic.push(harmonic)?;
        let logits = {
            #[cfg(feature = "synth-profile")]
            let _profile = crate::synthesis::profiling::span("vocoder.input_projection");
            self.runtime.execute(
                self.stage
                    .modules
                    .input_projection
                    .expect("prepared shape source"),
                &normalized,
                final_batch,
            )?
        };
        self.logits.push(logits)?;
        let source_frames = self.physical.frames().min(self.logits.frames());
        let physical = self.physical.take(source_frames)?;
        let logits = self.logits.take(source_frames)?;
        self.excitation.extend(source::excitation_frames(
            &physical,
            &logits,
            &vec![0.0; source_frames],
        )?);
        let output = self.take_ready(final_batch)?;
        self.finished = final_batch;
        Ok(output)
    }

    fn take_ready(&mut self, final_batch: bool) -> Result<VocoderParameters> {
        let frames = self
            .spectra
            .iter()
            .map(FrameQueue::frames)
            .chain([
                self.normalized.frames(),
                self.harmonic.frames(),
                self.excitation.len(),
                self.metadata.len(),
                self.voice_controls.len(),
            ])
            .min()
            .expect("vocoder has output branches");
        let output_frames = self
            .output_frames
            .checked_add(frames)
            .ok_or_else(|| VoiceError::new("Vocoder output frame count overflows"))?;
        if output_frames > self.input_frames {
            return Err(VoiceError::new(
                "Vocoder parameter branches produced excess frames",
            ));
        }
        if final_batch
            && (output_frames != self.input_frames
                || self.physical.frames() != 0
                || self.logits.frames() != 0
                || self.spectra.iter().any(|queue| queue.frames() != frames)
                || self.normalized.frames() != frames
                || self.harmonic.frames() != frames
                || self.excitation.len() != frames
                || self.metadata.len() != frames
                || self.voice_controls.len() != frames)
        {
            return Err(VoiceError::new(
                "Vocoder parameter branches ended with unaligned frame counts",
            ));
        }
        let normalized = self.normalized.take(frames)?;
        let spectra = [
            self.spectra[0].take(frames)?,
            self.spectra[1].take(frames)?,
            self.spectra[2].take(frames)?,
        ];
        let harmonic_parameters = self.harmonic.take(frames)?;
        let excitation: Vec<_> = self.excitation.drain(..frames).collect();
        let metadata = self.metadata.drain(..frames).collect();
        let mut voice_controls: Vec<SpectralControl> = self.voice_controls.drain(..frames).collect();
        // 张力谱修正的基准形状用「真正驱动 LF 脉冲的那个形状」，也就是与激励同源的
        // 逻辑斯蒂形状；不能再读物理特征的第 3 通道：在本移植的 72 通道布局里它
        // 不保证落在 LF 形状的 0.1..3.0 区间，被 adjusted_shape 的端点一夹，
        // 修正量就恒为 0（调张力听不出变化）。
        for (control, frame) in voice_controls.iter_mut().zip(&excitation) {
            control.shape = frame.shape;
        }
        self.output_frames = output_frames;
        Ok(VocoderParameters {
            normalized,
            spectra,
            harmonic_parameters,
            excitation,
            metadata,
            voice_controls,
        })
    }
}

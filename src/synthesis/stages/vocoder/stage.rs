//! Voice-specific vocoder programs over shared prepared model weights.

use crate::synthesis::{
    inference::Sequence,
    voice::{PreparedModule, PreparedTree, Result, VoiceError},
};

use super::{
    condition::VocoderCondition,
    configuration::{Configuration, Modules},
    excitation::ExcitationFrame,
    output::FrameMetadata,
    sampling::PositionalGru,
    stream_parameters::ParameterStream,
    voice_control::{SpectralControl, VoiceControl},
};

#[derive(Clone)]
pub struct VocoderStage<'a> {
    pub(crate) tree: &'a PreparedTree,
    pub(crate) config: Configuration,
    pub(crate) modules: Modules,
    pub(crate) condition: VocoderCondition,
    pub(crate) positional: Option<PositionalGru>,
    /// SV2（AI 2）程序：谐波幅度限幅 + 逐帧种子噪声。
    sv2_program: bool,
    /// 逐帧噪声种子（每个声学帧一个），只在 SV2 程序里有值。
    editor_seed_source: Option<std::sync::Arc<[u64]>>,
}

/// Independently materialized neural outputs used by the signal processors.
/// These are not PCM and do not bypass the learned frequency responses.
pub struct VocoderParameters {
    pub normalized: Sequence,
    pub spectra: [Sequence; 3],
    pub harmonic_parameters: Sequence,
    pub excitation: Vec<ExcitationFrame>,
    pub metadata: Vec<FrameMetadata>,
    pub(crate) voice_controls: Vec<SpectralControl>,
}

impl<'a> VocoderStage<'a> {
    pub fn prepare(tree: &'a PreparedTree) -> Result<Self> {
        #[cfg(feature = "synth-profile")]
        let _profile = crate::synthesis::profiling::span("vocoder.prepare");
        let root = tree.root_index();
        let config = Configuration::parse(&tree.payload(root)?)?;
        let modules = Modules::prepare(tree, root, config)?;
        let condition = VocoderCondition::prepare(tree, modules.conditions)?;
        if config.bands != 8 || modules.input_projection.is_none() {
            return Err(VoiceError::new("Unsupported vocoder source variant"));
        }
        let main = match &tree.node(modules.conditioned_network)?.module {
            PreparedModule::Conditional(config) => *config,
            _ => {
                return Err(VoiceError::new(
                    "Vocoder main network must be a prepared conditional stack",
                ));
            }
        };
        let positional = modules
            .recurrent_sampler
            .map(|sampler| PositionalGru::prepare(tree, sampler))
            .transpose()?;
        // SV1 executes its [72, 256, 0] main network
        // directly. SV2's additional positional child supplies the real 192
        // condition channels. A missing child must never become zero padding.
        let condition_channels = match &positional {
            None => 0,
            Some(positional) if positional.output_channels() == 192 => 192,
            Some(_) => {
                return Err(VoiceError::new(
                    "Unsupported vocoder positional condition width",
                ));
            }
        };
        if main.input_channels != 72
            || main.output_channels != 256
            || main.condition_channels != condition_channels
            || condition.frame_samples != 240
        {
            return Err(VoiceError::new("Unexpected vocoder condition dimensions"));
        }
        Ok(Self {
            tree,
            config,
            modules,
            condition,
            positional,
            sv2_program: false,
            editor_seed_source: None,
        })
    }

    pub(crate) fn sv2_program(&self) -> bool {
        self.sv2_program
    }

    pub(crate) fn editor_seed_source(&self) -> Option<&[u64]> {
        self.editor_seed_source.as_deref()
    }

    /// 按原版 AI 2 的声码器程序配置：谐波幅度封顶，噪声按帧重新起算。
    pub fn set_sv2_program(&mut self, seeds: std::sync::Arc<[u64]>) {
        self.sv2_program = true;
        self.editor_seed_source = Some(seeds);
    }

    pub fn parameters(
        &self,
        physical: &Sequence,
        controls: Option<&Sequence>,
        voice_controls: Option<&[VoiceControl]>,
    ) -> Result<VocoderParameters> {
        ParameterStream::new(self.clone())?.process(physical, controls, voice_controls, true)
    }
}

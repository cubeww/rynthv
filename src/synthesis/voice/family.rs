use serde::Serialize;

/// Container generation and its matching native stage adapters are distinct.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum VoiceFamily {
    /// R1 标准版（Synthesizer V R1 的单元合成声库，master.s5l / master.s5d）。
    R1Std,
    /// R2 标准版（Synthesizer V Studio 的单元合成声库，NOFS 里的 LCOD72 单元源）。
    R2Std,
    Sv1,
    Sv2Compatible,
    Sv2,
}

impl VoiceFamily {
    pub fn model_version(self) -> u8 {
        match self {
            Self::R1Std | Self::Sv1 | Self::Sv2Compatible => 1,
            Self::R2Std | Self::Sv2 => 2,
        }
    }

    pub fn requires_identity(self) -> bool {
        matches!(self, Self::Sv2Compatible | Self::Sv2)
    }

    /// 单元合成（Standard）声库：需要对原版引擎或原版资源包，安卓端只能识别不能合成。
    pub fn is_standard(self) -> bool {
        matches!(self, Self::R1Std | Self::R2Std)
    }
}

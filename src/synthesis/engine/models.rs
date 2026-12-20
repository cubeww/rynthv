//! Model-family contracts shared by full rendering and progressive preparation.
use crate::synthesis::{
    rendered::PitchTrack,
    score::PreparedPhrase,
    stages::{f0::PitchResult, sv1_f0::Sv1F0Stage, sv1_timbre::Sv1TimbreNetwork},
    voice::{PreparedVoice, Result, VoiceError, VoiceFamily},
};

pub(super) fn required_identity(identity: Option<u64>) -> Result<u64> {
    match identity {
        Some(value) => Ok(value),
        None => {
            // 安卓上读不到原版 Windows 的会话身份，也没有可导入的上下文文件。
            // 这里退回全零条件继续合成：时长与音色会和原版有差别，但声库至少能用。
            #[cfg(target_os = "android")]
            crate::android_entry::log(
                "缺模型上下文：改用全零 identity 条件继续合成（可在「导入模型上下文」里补）".to_owned(),
            );
            Ok(0)
        }
    }
}

pub(super) fn dds_pitch(voice: &PreparedVoice) -> Result<Sv1F0Stage<'_>> {
    let tree = voice.model("f0")?;
    match voice.family {
        // `.contract compatible` 只改采样控制值，安卓上拿不到 duration identity，
        // 走兼容输入契约会与原生时长时钟对不齐（Invalid native DDS F0 phone timing），
        // 因此 SV1 一律走原生契约。
        VoiceFamily::Sv1 => Sv1F0Stage::prepare_native(
            tree,
            voice.f0_enhancement.ok_or_else(|| {
                VoiceError::new("SV1 voice lacks its native F0 enhancement configuration")
            })?,
        ),
        VoiceFamily::Sv2Compatible => Sv1F0Stage::prepare(tree),
        VoiceFamily::Sv2 => Err(VoiceError::new(
            "SV2 voice does not use the DDS pitch program",
        )),
        VoiceFamily::R1Std | VoiceFamily::R2Std => Err(VoiceError::new(
            "标准版(STD)声库使用单元合成引擎，本机未包含该引擎",
        )),
    }
}

pub(super) fn dds_timbre(voice: &PreparedVoice) -> Result<Sv1TimbreNetwork<'_>> {
    let tree = voice.model("timbre")?;
    match voice.family {
        VoiceFamily::Sv1 => Sv1TimbreNetwork::prepare_native(tree),
        VoiceFamily::Sv2Compatible => Sv1TimbreNetwork::prepare(tree),
        VoiceFamily::Sv2 => Err(VoiceError::new(
            "SV2 voice does not use the DDS acoustic program",
        )),
        VoiceFamily::R1Std | VoiceFamily::R2Std => Err(VoiceError::new(
            "标准版(STD)声库使用单元合成引擎，本机未包含该引擎",
        )),
    }
}

pub(super) fn pitch_track(
    voice: &PreparedVoice,
    phrase: &PreparedPhrase,
    prediction: PitchResult,
) -> Result<PitchTrack> {
    match voice.family {
        VoiceFamily::Sv1 | VoiceFamily::Sv2Compatible => {
            let frames = dds_pitch(voice)?.note_frames(&phrase.notes)?;
            PitchTrack::from_phrase_with_frames(phrase, prediction, &frames)
        }
        VoiceFamily::Sv2 => PitchTrack::from_phrase(phrase, prediction),
        VoiceFamily::R1Std | VoiceFamily::R2Std => Err(VoiceError::new(
            "标准版(STD)声库使用单元合成引擎，本机未包含该引擎",
        )),
    }
}

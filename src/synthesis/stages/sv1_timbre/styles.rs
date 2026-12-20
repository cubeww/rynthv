use crate::synthesis::{
    inference::Sequence,
    stages::timbre::{TimbreRequest, TimbreStyles},
    voice::{Result, VoiceError},
};

/// 让唱法权重的列数对上模型的唱法向量数。
///
/// 有些声库（例如 Hatsune Miku AI 2）的 F0 唱法名表里多出一条中性唱法
/// （`(base)` 这类），它只占名字位置、不参与音色混合，权重恒为 0；把整列
/// 权重原样喂给音色模型会因列数多一列被拒。这里把多出来的列丢掉、少的补零。
fn align(weights: &Sequence, target: usize) -> Option<Sequence> {
    if weights.channels == target {
        return Some(weights.clone());
    }
    let frames = weights.frames;
    let source = weights.channels;
    let mut values = vec![0.0f32; frames.checked_mul(target)?];
    for frame in 0..frames {
        let row = &weights.values[frame * source..(frame + 1) * source];
        let out = &mut values[frame * target..(frame + 1) * target];
        if source > target {
            let skip = source - target;
            out.copy_from_slice(&row[skip..]);
        } else {
            let pad = target - source;
            out[pad..].copy_from_slice(row);
        }
    }
    Sequence::new(frames, target, values).ok()
}

fn log(message: String) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message);
    #[cfg(not(target_os = "android"))]
    let _ = message;
}

pub(super) fn prepare(
    styles: &TimbreStyles,
    request: &TimbreRequest<'_>,
    frames: usize,
) -> Result<Option<Sequence>> {
    let target = styles.variants.len();
    let mut aligned: [Option<Sequence>; 2] = [None, None];
    for (slot, weights) in [
        request.primary_style_weights,
        request.secondary_style_weights,
    ]
    .into_iter()
    .enumerate()
    {
        let Some(weights) = weights else {
            continue;
        };
        weights.validate()?;
        if weights.values.iter().any(|value| !value.is_finite()) {
            return Err(VoiceError::new("唱法权重里出现了无效数值"));
        }
        if weights.frames != frames {
            return Err(VoiceError::new(format!(
                "唱法权重的帧数（{}）与声学时间线（{}）不一致，这个声库暂时无法合成",
                weights.frames, frames
            )));
        }
        if weights.channels != target {
            log(format!(
                "唱法权重列数与模型不符：模型 {target} 列，权重 {} 列，已按中性唱法列对齐",
                weights.channels
            ));
        }
        aligned[slot] = Some(align(weights, target).ok_or_else(|| {
            VoiceError::new("唱法权重无法对齐到模型的唱法向量，这个声库暂时无法合成")
        })?);
    }
    let [primary, secondary] = aligned;
    if primary
        .as_ref()
        .is_some_and(|weights| weights.values.iter().any(|&weight| weight != 0.0))
    {
        return Err(VoiceError::new(
            "DDS voices do not support pronunciation style weights",
        ));
    }
    let Some(weights) = secondary.as_ref() else {
        return Ok(None);
    };
    if weights.values.iter().all(|&weight| weight == 0.0) {
        return Ok(None);
    }
    let mut output = Sequence::zeros(frames, styles.neutral.len())?;
    for (row, weights) in output
        .values
        .chunks_exact_mut(styles.neutral.len())
        .zip(weights.values.chunks_exact(weights.channels))
    {
        row.copy_from_slice(&styles.blend(weights)?);
    }
    Ok(Some(output))
}
use super::{PreparedVoiceControls, control_buffer, validate_clock};
use crate::{
    model::VocalModeComponent,
    synthesis::{
        inference::Sequence,
        voice::{Result, VoiceError, VoiceFamily},
    },
};

fn log(message: &str) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message.to_owned());
    #[cfg(not(target_os = "android"))]
    eprintln!("{message}");
}

impl PreparedVoiceControls {
    pub fn sample_styles(
        &self,
        names: &[String],
        component: VocalModeComponent,
        start_seconds: f64,
        frame_seconds: f64,
        frames: usize,
    ) -> Result<Option<Sequence>> {
        validate_clock(start_seconds, frame_seconds, frames)?;
        if self.family != VoiceFamily::Sv2 && component != VocalModeComponent::Timbre {
            return Ok(None);
        }
        let fixed = self
            .styles
            .iter()
            .filter_map(|(name, values)| (values.component(component) != 0.0).then_some(name));
        let curves = self
            .automations
            .iter()
            .flat_map(|curves| curves.vocal_mode_names_for(component));
        // 换声库时工程里常留着上一个声库的唱法名（Teto 的 Joyful、GUMI 的 Soft…）。
        // 以前这里直接报错让整首歌合成不出来，现在只忽略这个声库没有的唱法并记一行
        // 日志，其余唱法照常生效。
        let mut configured = false;
        for name in fixed.chain(curves) {
            if !names.contains(name) {
                log(&format!(
                    "唱法：当前声库没有「{name}」的{}参数，已忽略（声库唱法：{}）",
                    component.label(),
                    names.join(" · ")
                ));
                continue;
            }
            configured = true;
        }
        if !configured {
            return Ok(None);
        }
        let count = frames
            .checked_mul(names.len())
            .ok_or_else(|| VoiceError::new("Voice style frame count overflows"))?;
        let mut values = control_buffer(count)?;
        values.resize(count, 0.0);
        let mut active = false;
        for (column, name) in names.iter().enumerate() {
            let baseline = self
                .styles
                .get(name)
                .map_or(0.0, |value| value.component(component));
            let sampled = self
                .automations
                .as_ref()
                .filter(|curves| curves.has_vocal_mode_for(name, component))
                .map(|curves| {
                    if component == VocalModeComponent::Pitch {
                        curves.sample_pitch_vocal_mode(name, start_seconds, frame_seconds, frames)
                    } else {
                        curves.sample_vocal_mode(name, start_seconds, frame_seconds, frames)
                    }
                })
                .transpose()?;
            if sampled
                .as_ref()
                .is_some_and(|sampled| sampled.len() != frames)
            {
                return Err(VoiceError::new("唱法曲线的帧数与音频时间线不一致。"));
            }
            for row in 0..frames {
                let offset = sampled
                    .as_ref()
                    .map_or(0.0, |values| f64::from(values[row]));
                let value = (baseline + offset) / 100.0;
                let value = if component == VocalModeComponent::Pitch {
                    value as f32
                } else {
                    value.clamp(0.0, 1.5) as f32
                };
                if !value.is_finite() {
                    return Err(VoiceError::new("唱法曲线产生了无效数值。"));
                }
                values[row * names.len() + column] = value;
                active |= value != 0.0;
            }
        }
        if !active {
            log(&format!(
                "唱法采样：{} 组 全部为 0，本次按中性唱法合成（声库提供 {} 个唱法）",
                component.label(),
                names.len()
            ));
            return Ok(None);
        }
        let peak = values.iter().cloned().fold(0.0f32, f32::max);
        log(&format!(
            "唱法采样：{} 组 · 声库 {} 个唱法 · 最大权重 {:.2}",
            component.label(),
            names.len(),
            peak
        ));
        Ok(Some(Sequence::new(frames, names.len(), values)?))
    }
}

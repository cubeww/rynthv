//! Voice settings and parameter curves sampled on the receiving model's frame clock.

mod scalars;
mod styles;

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{
    model::{Parameter, VocalModeValues, VoiceParameter, VoiceSettings},
    synthesis::{
        plan::OwnerInput,
        voice::{Result, VoiceError, VoiceFamily},
    },
};

use super::PreparedAutomations;

#[derive(Clone, Debug)]
pub struct PreparedVoiceControls {
    scalars: [f64; 5],
    tuning_semitones: f64,
    styles: BTreeMap<String, VocalModeValues>,
    automations: Option<Arc<PreparedAutomations>>,
    family: VoiceFamily,
}

fn note(message: &str) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message.to_owned());
    #[cfg(not(target_os = "android"))]
    eprintln!("{message}");
}

impl PreparedVoiceControls {
    pub fn new(
        input: &OwnerInput,
        family: VoiceFamily,
        automations: Option<Arc<PreparedAutomations>>,
    ) -> Result<Option<Self>> {
        let settings =
            VoiceSettings::resolve(&input.voice.instance_options).map_err(VoiceError::new)?;
        // 一代和一代兼容歌声只有「音色」这一维唱法：残留的音高/发音分量直接
        // 归零，别让它们把整首合成卡死（切歌声时界面也会清一次）。
        let mut settings = settings;
        if family != VoiceFamily::Sv2
            && settings
                .vocal_modes
                .values()
                .any(|style| style.pitch != 0.0 || style.pronunciation != 0.0)
        {
            for style in settings.vocal_modes.values_mut() {
                style.pitch = 0.0;
                style.pronunciation = 0.0;
            }
            note("合成：当前歌声只支持「音色」唱法，已忽略残留的音高/发音唱法分量");
        }
        let scalars = VoiceParameter::BASIC.map(|parameter| {
            settings
                .scalar(parameter)
                .unwrap_or_else(|| parameter.default_value())
        });
        let tuning_semitones = settings.tuning_semitones();
        let styles: BTreeMap<_, _> = settings
            .vocal_modes
            .into_iter()
            .filter(|(_, value)| *value != VocalModeValues::DEFAULT)
            .collect();
        let has_curves = automations.as_ref().is_some_and(|curves| {
            [
                Parameter::Loudness,
                Parameter::Tension,
                Parameter::Breathiness,
                Parameter::Voicing,
                Parameter::Gender,
                Parameter::ToneShift,
                Parameter::Mouth,
            ]
            .into_iter()
            .any(|parameter| curves.has_parameter(parameter))
                || curves.vocal_mode_names().next().is_some()
        });
        if scalars.iter().all(|value| *value == 0.0)
            && tuning_semitones == 0.0
            && styles.is_empty()
            && !has_curves
        {
            return Ok(None);
        }
        note(&format!(
            "合成：歌声参数 响度 {:+.2} · 张力 {:+.2} · 气声 {:+.2} · 性别 {:+.2} · 声区 {:+.1} · 张力曲线 {}",
            scalars[0],
            scalars[1],
            scalars[2],
            scalars[3],
            scalars[4],
            if automations
                .as_ref()
                .is_some_and(|curves| curves.has_parameter(Parameter::Tension))
            {
                "有"
            } else {
                "无"
            }
        ));
        Ok(Some(Self {
            scalars,
            tuning_semitones,
            styles,
            automations,
            family,
        }))
    }

    pub fn tuning_semitones(&self) -> f64 {
        self.tuning_semitones
    }

    pub fn memory_bytes(&self) -> usize {
        self.styles
            .keys()
            .map(|name| {
                std::mem::size_of::<(String, VocalModeValues)>()
                    + name.capacity()
                    + 3 * std::mem::size_of::<usize>()
            })
            .sum()
    }

    fn scalar(&self, parameter: VoiceParameter) -> f64 {
        let index = VoiceParameter::BASIC
            .iter()
            .position(|key| *key == parameter)
            .unwrap();
        self.scalars[index]
    }
}

fn validate_clock(start: f64, period: f64, count: usize) -> Result<()> {
    if !start.is_finite()
        || !period.is_finite()
        || period <= 0.0
        || (count > 0 && !(start + (count - 1) as f64 * period).is_finite())
    {
        return Err(VoiceError::new("Invalid voice control frame clock"));
    }
    Ok(())
}

fn control_buffer<T>(count: usize) -> Result<Vec<T>> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| VoiceError::new("Voice control frame count is too large"))?;
    Ok(values)
}

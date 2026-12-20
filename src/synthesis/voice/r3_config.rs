use super::{Result, VoiceError};
use serde::Serialize;
use std::collections::BTreeMap;

// SV2 Studio 2.3.1, ff660, ffb90, 100560, 100aa0 and 1013a0.
// An absent override leaves the model/session default intact.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Settings {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub modes: BTreeMap<String, Mode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_control_input_weight: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_diffusion_temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_guidance: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_ornamentation_guidance: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_pitch_max: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_pitch_min: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_rap_temperature_multiplier: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_style_guidance: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_vibrato_guidance_multiplier: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_vibrato_modulation_offset: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub f0_enable_spread_seed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timbre_diffusion_temperature_ppg: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timbre_diffusion_temperature_tim: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timbre_guidance_ppg: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timbre_guidance_tim: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timbre_pitch_max: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timbre_pitch_min: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timbre_source_temperature_ppg: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timbre_source_temperature_tim: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timbre_enable_spread_seed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vocoder_eq_harmonic: Option<Vec<f32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vocoder_eq_residual_voiced: Option<Vec<f32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vocoder_formant_scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset_predictor_duration_temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset_predictor_pitch_temperature: Option<f32>,
}
// Published R3 banks use the field IDs paired with the readable option
// names in the SV2 2.3.1 descriptors at 11f3838 through 11f3ca0.
fn field_id(key: &str) -> &str {
    match key {
        "duration_temperature" => "05ab11cf0277c5ad1f749e211cc8ca5b3",
        "f0_control_input_weight" => "1dcad393ba50bab5b36208b6e1d71b095",
        "f0_diffusion_temperature" => "1948ec3470084220fcdfb2edd5689e27a",
        "f0_guidance" => "1e6c6ea1981a0e22d2f9c0e8190bb7235",
        "f0_ornamentation_guidance" => "1cf9fbd3166281e462158216b6ce949d2",
        "f0_pitch_max" => "1fc524584b4ec74406ae783f0540639ea",
        "f0_pitch_min" => "18a1b630d3e8ea500c7a07ecbf9b6469f",
        "f0_rap_temperature_multiplier" => "1816377ee14def76a905764710644b09f",
        "f0_style_guidance" => "154ff87d38b12c2fd5d3c807cd0fb7c30",
        "f0_temperature" => "14574a466aa32b392571bb33d877f891d",
        "f0_vibrato_guidance_multiplier" => "1e308bb514a452036a8ca5d12c306011d",
        "f0_vibrato_modulation_offset" => "17a100069e86b61f94c0e8d02a8e3dc2f",
        "f0_enable_spread_seed" => "14d8cb6b55965a72866f2f0ed73fb654f",
        "timbre_diffusion_temperature_ppg" => "28cd0c004628699bffe6fac4bf2d6d889",
        "timbre_diffusion_temperature_tim" => "2e5550f1eda3c31c4be892c6d10722b6b",
        "timbre_guidance_ppg" => "2ac4a7ae25770b98f528f746fc51a4230",
        "timbre_guidance_tim" => "26e9701b4bf91cfdde35201df7709bcf9",
        "timbre_pitch_max" => "29674f3b3f566bab1b7f5256d4b192136",
        "timbre_pitch_min" => "24ec84ca48fc94efa89114e09b2d30b0e",
        "timbre_source_temperature_ppg" => "2e921898fb6bf34894341c49e9ddb316d",
        "timbre_source_temperature_tim" => "28d5535aefcb33a4fc49fe864f8b23032",
        "timbre_enable_spread_seed" => "29ddad4598affd23ecee21c28e4a3425c",
        "vocoder_eq_harmonic" => "38f1bc18195766833479e8fbc9bf0d6e0",
        "vocoder_eq_residual_voiced" => "3aecf803c2e42a5a00148b91199754fc3",
        "vocoder_formant_scale" => "398961fb3272ed003baf183a1749da75b",
        "offset_predictor_duration_temperature" => "4c94c55d92462bbd775a3c0c2a7d2b15a",
        "offset_predictor_pitch_temperature" => "4b331f9ea32c91278e83ad29b5ae0ad9f",
        _ => key,
    }
}

impl Settings {
    pub(super) fn parse(fields: &BTreeMap<String, String>) -> Result<Self> {
        let lookup = |key: &str| fields.get(field_id(key)).or_else(|| fields.get(key));
        let invalid = |key: &str| VoiceError::new(format!("Invalid R3 setting {key}"));
        let integer = |key: &str, max: i32| {
            lookup(key)
                .map(|v| {
                    v.trim()
                        .parse::<i32>()
                        .ok()
                        .filter(|n| (0..=max).contains(n))
                        .ok_or_else(|| invalid(key))
                })
                .transpose()
        };
        let number = |key: &str, min: f32, max: f32| {
            lookup(key)
                .map(|v| {
                    v.trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|n| (min..=max).contains(n))
                        .ok_or_else(|| invalid(key))
                })
                .transpose()
        };
        let equalizer = |key: &str| {
            lookup(key)
                .map(|v| {
                    let values = v
                        .split(',')
                        .map(|item| {
                            item.trim()
                                .parse::<f32>()
                                .ok()
                                .filter(|n| n.is_finite())
                                .ok_or_else(|| invalid(key))
                        })
                        .collect::<Result<Vec<_>>>()?;
                    // Native EQ validator 264460 requires ascending Hz and bounded dB.
                    let (points, tail) = values.as_chunks::<2>();
                    if !tail.is_empty()
                        || points.iter().any(|p| !(-200.0..=60.0).contains(&p[1]))
                        || points.windows(2).any(|pair| pair[1][0] <= pair[0][0])
                    {
                        return Err(invalid(key));
                    }
                    Ok(values)
                })
                .transpose()
        };
        Ok(Self {
            modes: BTreeMap::new(),
            duration_temperature: number("duration_temperature", 0., 10.)?,
            f0_control_input_weight: number("f0_control_input_weight", 0., 10.)?,
            f0_diffusion_temperature: number("f0_diffusion_temperature", 0., 10.)?,
            f0_guidance: number("f0_guidance", 0., 10.)?,
            f0_ornamentation_guidance: number("f0_ornamentation_guidance", 0., 10.)?,
            f0_pitch_max: integer("f0_pitch_max", 100)?,
            f0_pitch_min: integer("f0_pitch_min", 100)?,
            f0_rap_temperature_multiplier: number("f0_rap_temperature_multiplier", 0., 10.)?,
            f0_style_guidance: number("f0_style_guidance", 0., 10.)?,
            f0_temperature: number("f0_temperature", 0., 10.)?,
            f0_vibrato_guidance_multiplier: number("f0_vibrato_guidance_multiplier", 0., 10.)?,
            f0_vibrato_modulation_offset: number("f0_vibrato_modulation_offset", -10., 10.)?,
            f0_enable_spread_seed: integer("f0_enable_spread_seed", 1)?.map(|n| n != 0),
            timbre_diffusion_temperature_ppg: number("timbre_diffusion_temperature_ppg", 0., 10.)?,
            timbre_diffusion_temperature_tim: number("timbre_diffusion_temperature_tim", 0., 10.)?,
            timbre_guidance_ppg: number("timbre_guidance_ppg", 0., 10.)?,
            timbre_guidance_tim: number("timbre_guidance_tim", 0., 10.)?,
            timbre_pitch_max: integer("timbre_pitch_max", 100)?,
            timbre_pitch_min: integer("timbre_pitch_min", 100)?,
            timbre_source_temperature_ppg: number("timbre_source_temperature_ppg", 0., 10.)?,
            timbre_source_temperature_tim: number("timbre_source_temperature_tim", 0., 10.)?,
            timbre_enable_spread_seed: integer("timbre_enable_spread_seed", 1)?.map(|n| n != 0),
            vocoder_eq_harmonic: equalizer("vocoder_eq_harmonic")?,
            vocoder_eq_residual_voiced: equalizer("vocoder_eq_residual_voiced")?,
            vocoder_formant_scale: number("vocoder_formant_scale", 0.01, 100.)?,
            offset_predictor_duration_temperature: number(
                "offset_predictor_duration_temperature",
                0.,
                10.,
            )?,
            offset_predictor_pitch_temperature: number(
                "offset_predictor_pitch_temperature",
                0.,
                10.,
            )?,
        })
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct Mode {
    pub name: String,
    pub scale_f0: f32,
    pub scale_ppg: f32,
    pub scale_tim: f32,
    pub gain: f32,
}

impl Settings {
    pub fn parse_modes(&mut self, styles: &mut [String]) -> Result<()> {
        let mut originals = std::collections::BTreeSet::new();
        for style in styles {
            let mut parts = style.split(':').map(str::trim);
            let original = parts.next().unwrap_or_default().to_owned();
            if original.is_empty() || original.contains('=') || !originals.insert(original.clone())
            {
                return Err(VoiceError::new(
                    "Invalid or duplicate original vocal-mode name",
                ));
            }
            let mut mode = Mode {
                name: original.clone(),
                scale_f0: 1.,
                scale_ppg: 1.,
                scale_tim: 1.,
                gain: 0.,
            };
            let mut seen = std::collections::BTreeSet::new();
            for part in parts {
                let (key, value) = part
                    .split_once('=')
                    .ok_or_else(|| VoiceError::new("Expected vocal-mode key=value"))?;
                let (key, value) = (key.trim(), value.trim());
                if !seen.insert(key) || value.is_empty() || value.contains('=') {
                    return Err(VoiceError::new("Invalid or duplicate vocal-mode override"));
                }
                let number = || {
                    value
                        .parse::<f32>()
                        .ok()
                        .filter(|n| n.is_finite())
                        .ok_or_else(|| VoiceError::new(format!("Invalid vocal-mode {key}")))
                };
                let scale = || {
                    number().and_then(|v| {
                        if (0.0..5.0).contains(&v) {
                            Ok(v)
                        } else {
                            Err(VoiceError::new("Invalid vocal-mode scale"))
                        }
                    })
                };
                match key {
                    "name" => mode.name = value.to_owned(),
                    "scale_f0" => mode.scale_f0 = scale()?,
                    "scale_ppg" => mode.scale_ppg = scale()?,
                    "scale_tim" => mode.scale_tim = scale()?,
                    "gain" => {
                        mode.gain = number()?;
                        if mode.gain.abs() > 60. {
                            return Err(VoiceError::new("Invalid vocal-mode gain"));
                        }
                    }
                    _ => return Err(VoiceError::new("Unknown vocal-mode override")),
                }
            }
            if !seen.is_empty() {
                self.modes.insert(original, mode.clone());
            }
            *style = mode.name;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_fields_resolve_before_readable_names() {
        let fields = BTreeMap::from([
            (
                "38f1bc18195766833479e8fbc9bf0d6e0".into(),
                "0,0,9000,0,12000,-2,15000,0".into(),
            ),
            (
                "3aecf803c2e42a5a00148b91199754fc3".into(),
                "0,0,11000,-3".into(),
            ),
            ("14574a466aa32b392571bb33d877f891d".into(), "0.4".into()),
            ("f0_temperature".into(), "1.0".into()),
        ]);
        let settings = Settings::parse(&fields).unwrap();
        assert_eq!(settings.f0_temperature, Some(0.4));
        assert_eq!(settings.vocoder_eq_harmonic.unwrap()[5], -2.0);
        assert_eq!(settings.vocoder_eq_residual_voiced.unwrap()[3], -3.0);
        assert_eq!(settings.timbre_guidance_tim, None);
    }

    #[test]
    fn invalid_overrides_do_not_enter_rendering() {
        for (key, value) in [
            ("f0_pitch_max", "101"),
            ("timbre_enable_spread_seed", "2"),
            ("duration_temperature", "NaN"),
            ("vocoder_eq_harmonic", "0,0,1"),
            ("vocoder_eq_harmonic", "100,0,100,1"),
            ("vocoder_eq_residual_voiced", "0,-201"),
        ] {
            assert!(Settings::parse(&BTreeMap::from([(key.into(), value.into())])).is_err());
        }
    }
}

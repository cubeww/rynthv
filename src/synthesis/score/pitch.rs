//! Pitch controls on a prepared owner's model clock. Curves reserve
//! their frames before anchors; an anchor fills only an unspecified frame.

use crate::{
    model::pitch::PitchControl,
    synthesis::{
        plan::{GlobalBlick, OwnerInput, TempoMapping},
        voice::{Result, VoiceError},
    },
};

#[derive(Clone, Debug)]
pub struct PreparedPitchControls {
    controls: Vec<PitchControl>,
    /// 音符在本 owner 时间轴上的区间。音高线只在这段里生效：
    /// 落在音符之外（两段分开的音符中间的空档）的曲线不参与合成，
    /// 否则空档会被当成有声帧提前唱出来。
    spans: Vec<(i64, i64)>,
    tempo: TempoMapping,
    content_offset: GlobalBlick,
    pitch_offset: i32,
    tuning_semitones: f64,
}

impl PreparedPitchControls {
    pub(super) fn new(input: &OwnerInput, tuning_semitones: f64) -> Option<Self> {
        (!input.pitch_controls.is_empty()).then(|| Self {
            controls: input.pitch_controls.clone(),
            spans: {
                let mut spans: Vec<(i64, i64)> = input
                    .notes
                    .iter()
                    .filter(|note| note.duration > 0)
                    .map(|note| (note.onset.0, note.onset.0.saturating_add(note.duration)))
                    .collect();
                spans.sort_unstable();
                spans
            },
            tempo: input.tempo.clone(),
            content_offset: input.content_offset,
            pitch_offset: input.pitch_offset,
            tuning_semitones,
        })
    }

    /// 这个时间点上有没有音符（音高线只在音符身上起作用）。
    fn inside_note(&self, local: f64) -> bool {
        let local = local as i64;
        self.spans
            .iter()
            .any(|(start, end)| local >= *start && local < *end)
    }

    pub fn sample(&self, origin: f64, step: f64, count: usize) -> Result<Vec<f32>> {
        if !origin.is_finite() || !step.is_finite() || step <= 0.0 {
            return Err(VoiceError::new("Invalid pitch control frame clock"));
        }
        let mut result = vec![f32::NAN; count];
        // Apply curves first; later overlapping curves win. Points may
        // never overwrite a curve or a prior point.
        for control in &self.controls {
            let PitchControl::Curve(curve) = control else {
                continue;
            };
            let (begin, end) = curve
                .range()
                .ok_or_else(|| VoiceError::new("Invalid hand-drawn pitch range"))?;
            let first = ((self.seconds_at(begin)? - origin) / step)
                .floor()
                .clamp(0.0, count as f64) as usize;
            let stop = (((self.seconds_at(end)? - origin) / step).ceil() + 1.0)
                .clamp(0.0, count as f64) as usize;
            for (frame, value) in result.iter_mut().enumerate().take(stop).skip(first) {
                let global = self.tempo.position_at(origin + frame as f64 * step).0;
                let local = (i128::from(global) - i128::from(self.content_offset.0)) as f64;
                // Curve coverage is half-open. An anchor exactly at
                // its end remains eligible to condition that model frame.
                if local < begin as f64 || local >= end as f64 {
                    continue;
                }
                if !self.inside_note(local) {
                    continue;
                }
                if let Some(pitch) = curve.sample(local) {
                    *value = self.absolute_pitch(pitch)?;
                }
            }
        }
        for control in &self.controls {
            match control {
                PitchControl::Point(point) => {
                    let frame = ((self.seconds_at(point.pos)? - origin) / step).round();
                    if frame >= 0.0 && frame < count as f64 {
                        let value = &mut result[frame as usize];
                        if value.is_nan() {
                            *value = self.absolute_pitch(point.pitch)?;
                        }
                    }
                }
                PitchControl::Curve(_) => {}
                PitchControl::Unsupported(_) => {
                    return Err(VoiceError::new(
                        "Unsupported pitch control reached synthesis",
                    ));
                }
            }
        }
        Ok(result)
    }

    fn seconds_at(&self, local: i64) -> Result<f64> {
        local
            .checked_add(self.content_offset.0)
            .map(|position| self.tempo.seconds_at(GlobalBlick(position)))
            .filter(|seconds| seconds.is_finite())
            .ok_or_else(|| VoiceError::new("Pitch control position overflows"))
    }

    fn absolute_pitch(&self, local: f64) -> Result<f32> {
        let pitch = local + f64::from(self.pitch_offset);
        if !pitch.is_finite() || !(0.0..=127.0).contains(&pitch) {
            return Err(VoiceError::new("Pitch control is outside MIDI range"));
        }
        let tuned = pitch + self.tuning_semitones;
        if !tuned.is_finite() {
            return Err(VoiceError::new("Pitch control tuning is not finite"));
        }
        Ok(tuned as f32)
    }
}

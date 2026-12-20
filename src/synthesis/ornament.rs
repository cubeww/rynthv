use super::{
    inference::{ModelRuntime, Sequence},
    voice::{PreparedTree, Result, VoiceError},
};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Deserialize)]
pub struct Input {
    pub duration: f32,
    pub pitch: i32,
    pub kind: u8,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Prediction {
    pub front_pitch: i32,
    pub back_pitch: i32,
    pub front_time: f32,
    pub back_time: f32,
}

pub fn predict(path: &Path, notes: &[Input], front: f64, back: f64) -> Result<Vec<Prediction>> {
    if notes.is_empty() {
        return Ok(Vec::new());
    }
    if notes.len() > 16384
        || notes.iter().any(|n| {
            !n.duration.is_finite()
                || n.duration <= 0.
                || !(0..=127).contains(&n.pitch)
                || n.kind > 2
        })
        || [front, back]
            .iter()
            .any(|v| !v.is_finite() || !(0.5..=1.5).contains(v))
    {
        return Err(VoiceError::new("Invalid ornamentation input"));
    }
    let tree = PreparedTree::load_inline_model(path)?;
    let children = &tree.node(tree.root_index())?.children;
    if children.len() != 6 {
        return Err(VoiceError::new("Invalid ornamentation model programme"));
    }
    let frontend = &tree.node(children[0])?.children;
    let heads = &tree.node(children[4])?.children;
    if frontend.len() != 1 || heads.len() != 1 {
        return Err(VoiceError::new("Invalid ornamentation model frontend"));
    }
    let heads = &tree.node(heads[0])?.children;
    if heads.len() != 2 {
        return Err(VoiceError::new("Invalid ornamentation model heads"));
    }
    let context = Input {
        duration: 0.5,
        pitch: 60,
        kind: 0,
    };
    let notes = std::iter::once(context)
        .chain(notes.iter().copied())
        .chain(std::iter::once(context))
        .collect::<Vec<_>>();
    let mut features = Vec::with_capacity(notes.len() * 4);
    let mut previous = notes[0].pitch;
    for note in &notes {
        features.extend([
            (note.pitch - previous) as f32,
            (note.duration + 0.001f32).ln(),
            if note.kind == 0 { 1. } else { 0. },
            if note.kind == 1 { 1. } else { 0. },
        ]);
        previous = note.pitch;
    }
    let mut runtime = ModelRuntime::new(&tree);
    let normalizer = tree.standard_normalizer(frontend[0])?;
    if normalizer.channels() != 4 {
        return Err(VoiceError::new("Invalid ornamentation feature width"));
    }
    let mut values = Sequence::zeros(notes.len(), 4)?;
    normalizer
        .normalize(&features, &mut values.values)
        .map_err(|e| VoiceError::new(e.to_string()))?;
    for &stage in &children[1..4] {
        values = runtime.execute(stage, &values, true)?;
    }
    if values.frames != notes.len() || values.channels != 256 {
        return Err(VoiceError::new("Invalid ornamentation model output"));
    }
    let times = runtime.execute(children[5], &values, true)?;
    if times.frames != notes.len() || times.channels != 2 {
        return Err(VoiceError::new("Invalid ornamentation timing output"));
    }
    let weights = [(front * front) as f32, (back * back) as f32];
    let mut output = Vec::with_capacity(notes.len() - 2);
    for (i, note) in notes.iter().enumerate().take(notes.len() - 1).skip(1) {
        let row = values.frame(i)?;
        let mut pitches = [0; 2];
        for head in 0..2 {
            let input = Sequence::from_values(128, row[head * 128..head * 128 + 128].to_vec())?;
            let mut logits = runtime.execute(heads[head], &input, true)?;
            if logits.frames != 1
                || logits.channels != 25
                || logits.values.iter().any(|v| !v.is_finite())
            {
                return Err(VoiceError::new("Invalid ornamentation pitch output"));
            }
            let maximum = logits
                .values
                .iter()
                .copied()
                .fold(f32::NEG_INFINITY, f32::max);
            let mut sum = 0f32;
            for value in &mut logits.values {
                *value = (*value - maximum).exp();
                sum += *value;
            }
            for value in &mut logits.values {
                *value /= sum;
            }
            logits.values[12] /= weights[head];
            let mut best = 0;
            for j in 1..25 {
                if logits.values[j] > logits.values[best] {
                    best = j;
                }
            }
            let shift = best as i32 - 12;
            pitches[head] = if note.duration > 2. {
                ((2 * shift) as f32 / note.duration) as i32
            } else {
                shift
            };
        }
        let time = times.frame(i)?;
        let prediction = Prediction {
            front_pitch: pitches[0],
            back_pitch: pitches[1],
            front_time: time[0].exp(),
            back_time: time[1].exp(),
        };
        if !prediction.front_time.is_finite() || !prediction.back_time.is_finite() {
            return Err(VoiceError::new("Nonfinite ornamentation timing"));
        }
        output.push(prediction);
    }
    Ok(output)
}

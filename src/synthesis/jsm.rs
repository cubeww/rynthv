type VocalModeComponentGroups = Vec<(String, Vec<(String, f32)>)>;

use crate::synthesis::voice::{Result, VoiceError};
use std::{collections::HashMap, fs, path::Path};

const BOUNDARY_MARKER: &str = "#";
const START_END_ID: u32 = 0;
const KEY_DELIMITER: char = ',';
const UNSEEN_BIGRAM_LOG_PROB: f64 = -27.631021115928547; // (1e-12_f64).ln()
const UNKNOWN_CHAR_LOG_PROB: f64 = -11.512925464970229; // (1e-5_f64).ln()
const BEAM_RATIO_LOG_THRESHOLD: f64 = -34.538776394910684; // (1e-15_f64).ln()
const BEAM_WIDTH: usize = 64;
const MIN_PROB: f64 = 1.0e-30;
const MAX_JSM_FILE_BYTES: usize = 32 * 1024 * 1024;
const EXTENDED_HEADER_MAGIC: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

/// Emission entry stored for a source token span in [`JsmModel`].
#[derive(Clone)]
pub(crate) struct JsmEmission {
    /// Raw target string (e.g. kana reading or delimiter-separated phoneme sequence).
    pub(crate) raw_target: Box<str>,
    /// Pre-normalized target string without separator underscores (used by kanji conversion).
    pub(crate) compact_target: Box<str>,
    /// Transition table row ID for `"<source>,<raw_target>"`, if seen during training.
    pub(crate) token_id: Option<u32>,
    /// Natural log of unigram emission probability, used for unseen-bigram backoff tie-breaking.
    pub(crate) log_prob: f64,
}

/// Shared binary joint-sequence model supporting both v1 (comma-delimited) and
/// v2 (`0xffffffff` + explicit delimiter byte) tables.
pub(crate) struct JsmModel {
    pub(crate) delimiter: char,
    pub(crate) allow_unknown: bool,
    pub(crate) max_token_chars: usize,
    pub(crate) emissions: HashMap<Box<str>, Box<[JsmEmission]>>,
    pub(crate) transitions: Vec<Box<[(u32, f64)]>>,
    pub(crate) fallback_ids: HashMap<Box<str>, u32>,
}

struct BeamState {
    token_id: Option<u32>,
    log_prob: f64,
    prev_layer: usize,
    prev_idx: usize,
    emission: String,
}

impl JsmModel {
    /// Loads and parses a binary joint-sequence model from `path`.
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).map_err(|error| {
            VoiceError::new(format!("Cannot read pronunciation model {}: {error}", path.display()))
        })?;
        Self::parse(&bytes)
    }

    /// Parses an uncompressed binary joint-sequence table into emission and bigram tables.
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.is_empty() || bytes.len() > MAX_JSM_FILE_BYTES {
            return Err(VoiceError::new("Invalid pronunciation model file size"));
        }
        let mut cursor = 0usize;
        let delimiter = if bytes.get(..4) == Some(&EXTENDED_HEADER_MAGIC) {
            cursor = 4;
            let byte = read_u8(bytes, &mut cursor)?;
            if byte == 0 || !byte.is_ascii() {
                return Err(VoiceError::new("Invalid pronunciation model separator"));
            }
            char::from(byte)
        } else {
            KEY_DELIMITER
        };
        let allow_unknown = read_u8(bytes, &mut cursor)? != 0;
        let _reverse = read_u8(bytes, &mut cursor)? != 0;
        let max_token_chars = (read_u32(bytes, &mut cursor)? as usize).max(1);
        let _max_target_parts = read_u32(bytes, &mut cursor)?;
        let emission_items = u64::from(read_u32(bytes, &mut cursor)?);
        let transition_items = u64::from(read_u32(bytes, &mut cursor)?);

        let raw_emissions = read_table(bytes, &mut cursor, emission_items)?;
        let raw_transitions = read_table(bytes, &mut cursor, transition_items)?;
        if cursor != bytes.len() {
            return Err(VoiceError::new("Pronunciation model contains unparsed trailing data"));
        }

        let mut token_ids = HashMap::with_capacity(raw_transitions.len() * 2 + 1);
        token_ids.insert(BOUNDARY_MARKER.to_owned(), START_END_ID);
        let mut temp_rows: Vec<Vec<(u32, f64)>> = vec![Vec::new()];

        for (prev_key, targets) in raw_transitions {
            let prev_id = intern_token(&mut token_ids, &mut temp_rows, prev_key);
            let mut row = Vec::with_capacity(targets.len());
            for (next_key, prob) in targets {
                let next_id = intern_token(&mut token_ids, &mut temp_rows, next_key);
                row.push((next_id, prob_to_log(prob)));
            }
            row.sort_unstable_by_key(|&(id, _)| id);
            temp_rows[prev_id as usize] = row;
        }

        let transitions = temp_rows.into_iter().map(Vec::into_boxed_slice).collect();
        let fallback_ids = token_ids
            .iter()
            .filter_map(|(key, &id)| {
                key.strip_suffix(",#")
                    .map(|prefix| (prefix.to_owned().into_boxed_str(), id))
            })
            .collect();

        let mut emissions = HashMap::with_capacity(raw_emissions.len());
        for (source, candidates) in raw_emissions {
            let mut mapped = Vec::with_capacity(candidates.len());
            for (raw_target, emit_prob) in candidates {
                let pair_key = format!("{source}{KEY_DELIMITER}{raw_target}");
                let token_id = token_ids.get(&pair_key).copied();
                let compact_target = raw_target.replace('_', "").into_boxed_str();
                mapped.push(JsmEmission {
                    raw_target: raw_target.into_boxed_str(),
                    compact_target,
                    token_id,
                    log_prob: prob_to_log(emit_prob),
                });
            }
            emissions.insert(source.into_boxed_str(), mapped.into_boxed_slice());
        }

        Ok(Self {
            delimiter,
            allow_unknown,
            max_token_chars,
            emissions,
            transitions,
            fallback_ids,
        })
    }

    /// Decodes a delimiter-joined target sequence (e.g. English ARPAbet phones) for `word`
    /// using beam-pruned Viterbi search over character spans and emission-backed bigram scores.
    pub(crate) fn predict_sequence(&self, word: &str) -> Option<Vec<String>> {
        let chars: Vec<char> = word.chars().collect();
        let len = chars.len();
        if len == 0 {
            return None;
        }
        let mut layers: Vec<Vec<BeamState>> = Vec::with_capacity(len + 1);
        layers.resize_with(len + 1, Vec::new);
        layers[0].push(BeamState {
            token_id: Some(START_END_ID),
            log_prob: 0.0,
            prev_layer: 0,
            prev_idx: 0,
            emission: String::new(),
        });
        let mut state_slots: Vec<HashMap<Option<u32>, usize>> = vec![HashMap::new(); len + 1];

        for i in 0..len {
            if layers[i].is_empty() {
                continue;
            }
            let beam_order = pruned_beam_indices(&layers[i]);
            let max_span = self.max_token_chars.min(len - i);
            let mut any_match = false;
            for span in 1..=max_span {
                let source = join_chars(&chars[i..i + span], self.delimiter);
                let Some(candidates) = self.emissions.get(source.as_str()) else {
                    continue;
                };
                any_match = true;
                for item in candidates {
                    let emitted = if item.raw_target.as_ref() == BOUNDARY_MARKER {
                        ""
                    } else {
                        item.raw_target.as_ref()
                    };
                    for &prev_idx in &beam_order {
                        let (prev_token_id, prev_log_prob) = {
                            let prev = &layers[i][prev_idx];
                            (prev.token_id, prev.log_prob)
                        };
                        let step_lp = self.transition_or_backoff_log_prob(
                            prev_token_id,
                            item.token_id,
                            item.log_prob,
                        );
                        relax_beam(
                            &mut layers,
                            &mut state_slots,
                            i,
                            i + span,
                            prev_idx,
                            prev_log_prob + step_lp,
                            item.token_id,
                            emitted,
                        );
                    }
                }
            }
            if !any_match && self.allow_unknown {
                let mut buf = [0u8; 4];
                let ch_slice = chars[i].encode_utf8(&mut buf);
                let next_id = self.fallback_ids.get(ch_slice as &str).copied();
                for &prev_idx in &beam_order {
                    let prev_log_prob = layers[i][prev_idx].log_prob;
                    relax_beam(
                        &mut layers,
                        &mut state_slots,
                        i,
                        i + 1,
                        prev_idx,
                        prev_log_prob + UNKNOWN_CHAR_LOG_PROB,
                        next_id,
                        "",
                    );
                }
            }
        }

        let (mut layer, mut idx) = (len, self.best_final_index(&layers[len])?);
        let mut segments = Vec::new();
        while layer > 0 {
            let state = &layers[layer][idx];
            if !state.emission.is_empty() {
                segments.push(state.emission.clone());
            }
            layer = state.prev_layer;
            idx = state.prev_idx;
        }
        segments.reverse();
        let phones: Vec<String> = segments
            .into_iter()
            .flat_map(|seg| {
                seg.split(self.delimiter)
                    .filter(|p| !p.is_empty() && *p != BOUNDARY_MARKER)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        (!phones.is_empty()).then_some(phones)
    }

    pub(crate) fn transition_log_prob(&self, prev_id: Option<u32>, next_id: Option<u32>) -> f64 {
        self.lookup_transition(prev_id, next_id)
            .unwrap_or(UNSEEN_BIGRAM_LOG_PROB)
    }

    fn transition_or_backoff_log_prob(
        &self,
        prev_id: Option<u32>,
        next_id: Option<u32>,
        emit_log_prob: f64,
    ) -> f64 {
        self.lookup_transition(prev_id, next_id)
            .unwrap_or(UNSEEN_BIGRAM_LOG_PROB + emit_log_prob)
    }

    fn lookup_transition(&self, prev_id: Option<u32>, next_id: Option<u32>) -> Option<f64> {
        let (prev, next) = (prev_id?, next_id?);
        let row = &self.transitions[prev as usize];
        row.binary_search_by_key(&next, |&(target, _)| target)
            .ok()
            .map(|pos| row[pos].1)
    }

    fn best_final_index(&self, final_layer: &[BeamState]) -> Option<usize> {
        let mut best: Option<(usize, f64)> = None;
        for (idx, state) in final_layer.iter().enumerate() {
            let total =
                state.log_prob + self.transition_log_prob(state.token_id, Some(START_END_ID));
            if best.is_none_or(|(_, best_score)| total > best_score) {
                best = Some((idx, total));
            }
        }
        best.map(|(idx, _)| idx)
    }
}

fn join_chars(chars: &[char], delimiter: char) -> String {
    let mut out = String::with_capacity(chars.len() * 2);
    for (idx, &ch) in chars.iter().enumerate() {
        if idx > 0 {
            out.push(delimiter);
        }
        out.push(ch);
    }
    out
}

fn pruned_beam_indices(layer: &[BeamState]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..layer.len()).collect();
    order.sort_unstable_by(|&a, &b| {
        layer[b]
            .log_prob
            .partial_cmp(&layer[a].log_prob)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let cutoff = layer[order[0]].log_prob + BEAM_RATIO_LOG_THRESHOLD;
    order.truncate(BEAM_WIDTH);
    order.retain(|&idx| layer[idx].log_prob >= cutoff);
    order
}

#[allow(clippy::too_many_arguments)]
fn relax_beam(
    layers: &mut [Vec<BeamState>],
    state_slots: &mut [HashMap<Option<u32>, usize>],
    from_layer: usize,
    to_layer: usize,
    prev_idx: usize,
    score: f64,
    next_id: Option<u32>,
    emission: &str,
) {
    if !score.is_finite() {
        return;
    }
    if let Some(&slot) = state_slots[to_layer].get(&next_id) {
        if score > layers[to_layer][slot].log_prob {
            layers[to_layer][slot] = BeamState {
                token_id: next_id,
                log_prob: score,
                prev_layer: from_layer,
                prev_idx,
                emission: emission.to_owned(),
            };
        }
    } else {
        let slot = layers[to_layer].len();
        layers[to_layer].push(BeamState {
            token_id: next_id,
            log_prob: score,
            prev_layer: from_layer,
            prev_idx,
            emission: emission.to_owned(),
        });
        state_slots[to_layer].insert(next_id, slot);
    }
}

fn prob_to_log(prob: f32) -> f64 {
    f64::from(prob).max(MIN_PROB).ln()
}

fn intern_token(
    token_ids: &mut HashMap<String, u32>,
    rows: &mut Vec<Vec<(u32, f64)>>,
    key: String,
) -> u32 {
    if let Some(&id) = token_ids.get(&key) {
        return id;
    }
    let id = rows.len() as u32;
    rows.push(Vec::new());
    token_ids.insert(key, id);
    id
}

fn read_table(
    bytes: &[u8],
    cursor: &mut usize,
    total_items: u64,
) -> Result<VocalModeComponentGroups> {
    let mut entries = Vec::new();
    let mut seen = 0u64;
    while seen < total_items {
        let key = read_cstr(bytes, cursor)?;
        let count = usize::from(read_u16(bytes, cursor)?);
        let mut values = Vec::with_capacity(count);
        for _ in 0..count {
            let target = read_cstr(bytes, cursor)?;
            let prob = read_f32(bytes, cursor)?;
            values.push((target, prob));
        }
        seen = seen.saturating_add(1 + count as u64);
        entries.push((key, values));
    }
    if seen != total_items {
        return Err(VoiceError::new("Pronunciation model entry count does not match"));
    }
    Ok(entries)
}

fn read_u8(bytes: &[u8], cursor: &mut usize) -> Result<u8> {
    let value = *bytes
        .get(*cursor)
        .ok_or_else(|| VoiceError::new("Pronunciation model file ended unexpectedly"))?;
    *cursor += 1;
    Ok(value)
}

fn read_u16(bytes: &[u8], cursor: &mut usize) -> Result<u16> {
    let slice = bytes
        .get(*cursor..*cursor + 2)
        .ok_or_else(|| VoiceError::new("Pronunciation model file ended unexpectedly"))?;
    *cursor += 2;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32> {
    let slice = bytes
        .get(*cursor..*cursor + 4)
        .ok_or_else(|| VoiceError::new("Pronunciation model file ended unexpectedly"))?;
    *cursor += 4;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_f32(bytes: &[u8], cursor: &mut usize) -> Result<f32> {
    let slice = bytes
        .get(*cursor..*cursor + 4)
        .ok_or_else(|| VoiceError::new("Pronunciation model file ended unexpectedly"))?;
    *cursor += 4;
    let value = f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]);
    if !value.is_finite() {
        return Err(VoiceError::new("Pronunciation model contains an invalid probability"));
    }
    Ok(value)
}

fn read_cstr(bytes: &[u8], cursor: &mut usize) -> Result<String> {
    let rel_end = bytes[*cursor..]
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| VoiceError::new("Pronunciation model string is missing its terminator"))?;
    let text = std::str::from_utf8(&bytes[*cursor..*cursor + rel_end])
        .map_err(|_| VoiceError::new("Pronunciation model contains a non-UTF-8 string"))?;
    *cursor += rel_end + 1;
    Ok(text.to_owned())
}

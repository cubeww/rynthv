use super::jsm::JsmModel;
use crate::synthesis::voice::Result;
use std::{collections::HashMap, path::Path};

const START_END_ID: u32 = 0;

/// Joint-sequence model wrapper for Japanese kanji-to-kana conversion (`japanese-kanji-jsm.data`).
pub(crate) struct KanjiJsm(JsmModel);

struct DpState<'a> {
    token_id: Option<u32>,
    log_prob: f64,
    prev_layer: usize,
    prev_idx: usize,
    reading: &'a str,
}

impl KanjiJsm {
    /// Loads and parses a binary kanji JSM file from `path`.
    pub(crate) fn load(path: &Path) -> Result<Self> {
        JsmModel::load(path).map(Self)
    }

    /// Parses an uncompressed binary kanji JSM buffer.
    #[cfg(test)]
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        JsmModel::parse(bytes).map(Self)
    }

    /// Converts a token containing Japanese kanji (and optional inline kana) into kana via Viterbi decoding.
    pub(crate) fn transliterate(&self, text: &str) -> Option<String> {
        let mut char_bounds: Vec<usize> = text.char_indices().map(|(idx, _)| idx).collect();
        let len = char_bounds.len();
        if len == 0 {
            return None;
        }
        char_bounds.push(text.len());

        let mut layers: Vec<Vec<DpState<'_>>> = Vec::with_capacity(len + 1);
        layers.resize_with(len + 1, Vec::new);
        layers[0].push(DpState {
            token_id: Some(START_END_ID),
            log_prob: 0.0,
            prev_layer: 0,
            prev_idx: 0,
            reading: "",
        });
        let mut state_slots: Vec<HashMap<Option<u32>, usize>> = vec![HashMap::new(); len + 1];

        for i in 0..len {
            if layers[i].is_empty() {
                continue;
            }
            let max_span = self.0.max_token_chars.min(len - i);
            let mut matched = false;
            for span in 1..=max_span {
                let sub = &text[char_bounds[i]..char_bounds[i + span]];
                let Some(candidates) = self.0.emissions.get(sub) else {
                    continue;
                };
                matched = true;
                for item in candidates {
                    self.relax_transition(
                        &mut layers,
                        &mut state_slots,
                        i,
                        i + span,
                        item.token_id,
                        item.compact_target.as_ref(),
                    );
                }
            }
            if !matched {
                let ch_slice = &text[char_bounds[i]..char_bounds[i + 1]];
                let next_id = self.0.fallback_ids.get(ch_slice).copied();
                self.relax_transition(&mut layers, &mut state_slots, i, i + 1, next_id, ch_slice);
            }
        }

        let (mut layer, mut idx) = (len, self.best_final_index(&layers[len])?);
        let mut pieces: Vec<&str> = Vec::with_capacity(len);
        while layer > 0 {
            let state = &layers[layer][idx];
            if !state.reading.is_empty() {
                pieces.push(state.reading);
            }
            layer = state.prev_layer;
            idx = state.prev_idx;
        }
        pieces.reverse();
        Some(pieces.concat())
    }

    fn relax_transition<'a>(
        &self,
        layers: &mut [Vec<DpState<'a>>],
        state_slots: &mut [HashMap<Option<u32>, usize>],
        from_layer: usize,
        to_layer: usize,
        next_id: Option<u32>,
        reading: &'a str,
    ) {
        let mut best = (f64::NEG_INFINITY, 0usize);
        for (prev_idx, prev_state) in layers[from_layer].iter().enumerate() {
            let score =
                prev_state.log_prob + self.0.transition_log_prob(prev_state.token_id, next_id);
            if score > best.0 {
                best = (score, prev_idx);
            }
        }
        if !best.0.is_finite() {
            return;
        }
        if let Some(&slot) = state_slots[to_layer].get(&next_id) {
            if best.0 > layers[to_layer][slot].log_prob {
                layers[to_layer][slot] = DpState {
                    token_id: next_id,
                    log_prob: best.0,
                    prev_layer: from_layer,
                    prev_idx: best.1,
                    reading,
                };
            }
        } else {
            let slot = layers[to_layer].len();
            layers[to_layer].push(DpState {
                token_id: next_id,
                log_prob: best.0,
                prev_layer: from_layer,
                prev_idx: best.1,
                reading,
            });
            state_slots[to_layer].insert(next_id, slot);
        }
    }

    fn best_final_index(&self, final_layer: &[DpState<'_>]) -> Option<usize> {
        let mut best: Option<(usize, f64)> = None;
        for (idx, state) in final_layer.iter().enumerate() {
            let total =
                state.log_prob + self.0.transition_log_prob(state.token_id, Some(START_END_ID));
            if best.is_none_or(|(_, best_score)| total > best_score) {
                best = Some((idx, total));
            }
        }
        best.map(|(idx, _)| idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_jsm(
        max_token_chars: u32,
        emissions: &[(&str, &[(&str, f32)])],
        transitions: &[(&str, &[(&str, f32)])],
    ) -> Vec<u8> {
        let mut buf = vec![0u8, 0u8];
        buf.extend_from_slice(&max_token_chars.to_le_bytes());
        buf.extend_from_slice(&3u32.to_le_bytes());
        let n1: u32 = emissions.iter().map(|(_, v)| 1 + v.len() as u32).sum();
        let n2: u32 = transitions.iter().map(|(_, v)| 1 + v.len() as u32).sum();
        buf.extend_from_slice(&n1.to_le_bytes());
        buf.extend_from_slice(&n2.to_le_bytes());
        for &(key, vals) in emissions.iter().chain(transitions.iter()) {
            buf.extend_from_slice(key.as_bytes());
            buf.push(0);
            buf.extend_from_slice(&(vals.len() as u16).to_le_bytes());
            for &(target, prob) in vals {
                buf.extend_from_slice(target.as_bytes());
                buf.push(0);
                buf.extend_from_slice(&prob.to_le_bytes());
            }
        }
        buf
    }

    #[test]
    fn viterbi_prefers_high_prob_path_over_unseen_bigram_default() {
        let data = encode_jsm(
            1,
            &[
                ("今", &[("い_ま", 0.5), ("き_ょ_う", 0.4)]),
                ("日", &[("ひ", 0.5), ("", 0.5), ("に_ち", 0.5)]),
            ],
            &[
                ("#", &[("今,き_ょ_う", 0.2), ("今,い_ま", 0.9)]),
                ("今,き_ょ_う", &[("日,", 0.8)]),
                ("日,", &[("#", 0.9)]),
            ],
        );
        let model = KanjiJsm::parse(&data).unwrap();
        assert_eq!(model.transliterate("今日").as_deref(), Some("きょう"));
    }

    #[test]
    fn viterbi_handles_unknown_passthrough_and_multi_char_tokens() {
        let data = encode_jsm(
            2,
            &[
                ("大", &[("お_お", 0.5)]),
                ("人", &[("ひ_と", 0.5)]),
                ("大人", &[("お_と_な", 0.9)]),
                ("で", &[("で", 0.9)]),
            ],
            &[
                ("#", &[("大人,お_と_な", 0.6), ("大,お_お", 0.4)]),
                ("大人,お_と_な", &[("で,で", 0.7)]),
                ("で,で", &[("#", 0.8)]),
            ],
        );
        let model = KanjiJsm::parse(&data).unwrap();
        assert_eq!(model.transliterate("大人で").as_deref(), Some("おとなで"));
        assert_eq!(model.transliterate("大彁で").as_deref(), Some("おお彁で"));
    }

    #[test]
    fn v2_jsm_predicts_english_arpabet_sequence() {
        let mut buf = vec![0xff, 0xff, 0xff, 0xff, b'$', 1, 1];
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&3u32.to_le_bytes());
        let emis: &[(&str, &[(&str, f32)])] = &[
            ("m", &[("m", 0.8)]),
            ("a$r", &[("aa$r", 0.9)]),
            ("k", &[("k", 0.9)]),
            ("o$v", &[("aa$v", 0.7), ("ah$v", 0.3)]),
        ];
        let trans: &[(&str, &[(&str, f32)])] = &[
            ("#", &[("m,m", 0.9)]),
            ("m,m", &[("a$r,aa$r", 0.8)]),
            ("a$r,aa$r", &[("k,k", 0.9)]),
            ("k,k", &[("o$v,aa$v", 0.8)]),
            ("o$v,aa$v", &[("#", 0.9)]),
        ];
        let n1: u32 = emis.iter().map(|(_, v)| 1 + v.len() as u32).sum();
        let n2: u32 = trans.iter().map(|(_, v)| 1 + v.len() as u32).sum();
        buf.extend_from_slice(&n1.to_le_bytes());
        buf.extend_from_slice(&n2.to_le_bytes());
        for &(key, vals) in emis.iter().chain(trans.iter()) {
            buf.extend_from_slice(key.as_bytes());
            buf.push(0);
            buf.extend_from_slice(&(vals.len() as u16).to_le_bytes());
            for &(target, prob) in vals {
                buf.extend_from_slice(target.as_bytes());
                buf.push(0);
                buf.extend_from_slice(&prob.to_le_bytes());
            }
        }
        let model = JsmModel::parse(&buf).unwrap();
        assert_eq!(
            model.predict_sequence("markov").as_deref(),
            Some(["m", "aa", "r", "k", "aa", "v"].map(String::from).as_slice())
        );
    }

    #[test]
    fn optional_fixture_parses_and_converts_common_kanji() {
        let Some(dir) = std::env::var_os("RYNTHV_CLF_DATA2").map(std::path::PathBuf::from) else {
            return;
        };
        let path = dir.join("japanese-kanji-jsm.data");
        if !path.is_file() {
            return;
        }
        let model = KanjiJsm::load(&path).unwrap();
        assert_eq!(model.transliterate("未来").as_deref(), Some("みらい"));
        assert_eq!(model.transliterate("紫陽花").as_deref(), Some("あじさい"));
        assert_eq!(model.transliterate("捨てて").as_deref(), Some("すてて"));
        assert_eq!(model.transliterate("恋をして").as_deref(), Some("こいをして"));
    }
}

use super::{
    ExplicitScore, FRAME_SECONDS, LyricFrontend, PreparedPhrase, ScoreNote, ScorePhone, options,
};
use crate::{
    model::QUARTER,
    synthesis::{
        plan::{GlobalBlick, OwnerInput, TempoMapping},
        voice::{PreparedTree, Result, VoiceError, VoiceFamily},
    },
};

pub fn prepare_owner(
    input: &OwnerInput,
    lexicon: &LyricFrontend,
    duration_tree: &PreparedTree,
    family: VoiceFamily,
) -> Result<PreparedPhrase> {
    let mut phrase = ExplicitScore::from_owner(input, lexicon, duration_tree, family)?
        .prepare(duration_tree, family)?;
    phrase.automations = super::PreparedAutomations::new(input)?.map(std::sync::Arc::new);
    phrase.voice_controls =
        super::PreparedVoiceControls::new(input, family, phrase.automations.clone())?;
    let tuning = phrase
        .voice_controls
        .as_ref()
        .map_or(0.0, super::PreparedVoiceControls::tuning_semitones);
    if tuning != 0.0 {
        // Apply tuning to model conditions after validating the score's MIDI
        // pitches. Rest and boundary records share the same group tuning.
        for (record, note) in phrase.records.iter_mut().zip(&mut phrase.notes) {
            record.pitch_offset += tuning as f32;
            note.pitch_offset += tuning as f32;
        }
    }
    phrase.pitch_controls = super::PreparedPitchControls::new(input, tuning);
    phrase.performance_controls = super::PreparedPerformanceControls::new(input)?;
    Ok(phrase)
}

/// 记一笔「自动截断重叠音符」，手机上能在 startup.log 里看到。
fn log_trim(trimmed: usize, dropped: usize) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!(
        "合成：自动处理重叠音符（截断 {trimmed} 个，丢弃 {dropped} 个）"
    ));
    #[cfg(not(target_os = "android"))]
    let _ = (trimmed, dropped);
}

/// 词典未收录歌词的音符：占满自己时长的静音记录。
fn silence(
    duration_seconds: f64,
    pitch: f32,
    family: VoiceFamily,
    language: &str,
) -> ScoreNote {
    ScoreNote {
        source_note_id: None,
        retake_seeds: Default::default(),
        performance: Default::default(),
        duration_seconds,
        pitch,
        phones: vec![ScorePhone {
            language: language.to_owned(),
            token: "sil".to_owned(),
            source: None,
            attributes: Default::default(),
            source_note_onset_seconds: None,
        }],
        kind: u32::from(family == VoiceFamily::Sv1),
        flag: family == VoiceFamily::Sv1,
        tag: None,
        parts: 1,
        part_index: 0,
    }
}

/// 最近一次合成里因为「读不出读音」被跳过的歌词（按歌词聚合、按出现顺序），
/// 界面上直接列出来，用户不用去翻日志就知道哪几个字唱不出来。
static SKIPPED_LYRICS: std::sync::Mutex<Vec<(String, usize)>> = std::sync::Mutex::new(Vec::new());

/// 读不出发音而被跳过的歌词与对应音符数。
pub fn skipped_lyrics() -> Vec<(String, usize)> {
    SKIPPED_LYRICS
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default()
}

fn reset_skipped_lyrics() {
    if let Ok(mut list) = SKIPPED_LYRICS.lock() {
        list.clear();
    }
}

fn record_skipped_lyric(lyrics: &str) {
    let Ok(mut list) = SKIPPED_LYRICS.lock() else {
        return;
    };
    if let Some(entry) = list.iter_mut().find(|(text, _)| text == lyrics) {
        entry.1 += 1;
    } else if list.len() < 300 {
        list.push((lyrics.to_owned(), 1));
    }
}

/// 前几条跳过在日志里点名，方便用户知道是哪几个音符没出声。
fn log_skip(count: usize, id: u64, lyrics: &str) {
    if count > 8 {
        return;
    }
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!("合成：跳过音符 {id}（词典没有「{lyrics}」）"));
    #[cfg(not(target_os = "android"))]
    let _ = (id, lyrics);
}

/// 画不出来的音符（音高越界、语言读不出、词典没读音、音素无效…）只跳过它自己。
fn log_unrenderable(count: usize, id: u64, lyrics: &str, reason: &str) {
    if count > 8 {
        return;
    }
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!(
        "合成：跳过音符 {id}（歌词「{lyrics}」无法渲染：{reason}）"
    ));
    #[cfg(not(target_os = "android"))]
    let _ = (id, lyrics, reason);
}

fn log_skipped_total(skipped: usize) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!("合成：共跳过 {skipped} 个词典未覆盖歌词的音符"));
    #[cfg(not(target_os = "android"))]
    let _ = skipped;
}

impl ExplicitScore {
    pub fn from_owner(
        input: &OwnerInput,
        lexicon: &LyricFrontend,
        duration_tree: &PreparedTree,
        family: VoiceFamily,
    ) -> Result<Self> {
        options::validate_owner(input, family)?;
        reset_skipped_lyrics();
        validate_tempo(&input.tempo)?;
        let language = lexicon.language(input)?;
        let mut sources = Vec::new();
        let mut unrenderable = 0usize;
        for note in &input.notes {
            if options::muted(&note.attributes)? {
                continue;
            }
            // 单个音符数据不完整时跳过它，别让整首歌合成失败。
            let checked = options::validate_note(note, family).and_then(|()| {
                if note.duration <= 0 {
                    return Err(VoiceError::new("时值为 0".to_owned()));
                }
                let begin = note
                    .onset
                    .0
                    .checked_add(input.content_offset.0)
                    .ok_or_else(|| VoiceError::new("音符起点溢出".to_owned()))?;
                let end = begin
                    .checked_add(note.duration)
                    .ok_or_else(|| VoiceError::new("音符终点溢出".to_owned()))?;
                Ok((begin, end))
            });
            match checked {
                Ok((begin, end)) => sources.push((begin, end, note)),
                Err(error) => {
                    unrenderable += 1;
                    log_unrenderable(unrenderable, note.id, &note.lyrics, &error.to_string());
                }
            }
        }
        sources.sort_by_key(|(begin, _, note)| (*begin, note.id));
        // 同一个音符组里出现重叠是导入 MIDI/UST/SVP 时的常态（不同轨合并、量化误差、
        // 连音写得比较长都会这样）。以前这里直接报错让整首歌合成不出来，现在按
        // OpenUtau 的做法把前一个音符截到后一个开始处，完全被盖住的音符丢掉。
        let mut trimmed = 0usize;
        let mut dropped = 0usize;
        if sources.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            let mut kept: Vec<(i64, i64, &_ )> = Vec::with_capacity(sources.len());
            for (begin, end, note) in sources {
                if let Some(last) = kept.last_mut()
                    && last.1 > begin
                {
                    last.1 = begin;
                    trimmed += 1;
                }
                if end > begin {
                    kept.push((begin, end, note));
                } else {
                    dropped += 1;
                }
            }
            kept.retain(|(begin, end, _)| end > begin);
            if trimmed + dropped > 0 {
                log_trim(trimmed, dropped);
            }
            sources = kept;
        }
        let visible_begin_seconds = seconds_at(&input.tempo, input.visible_begin)?;
        let visible_end_seconds = input
            .visible_end
            .map(|end| seconds_at(&input.tempo, end))
            .transpose()?;
        let start_seconds = sources
            .first()
            .map(|(begin, _, _)| seconds_at(&input.tempo, GlobalBlick(*begin)))
            .transpose()?
            .unwrap_or(visible_begin_seconds);
        let mut score = Self {
            start_seconds,
            visible_begin_seconds,
            visible_end_seconds,
            notes: Vec::new(),
        };
        let mut previous_time = 0.0;
        let mut previous_end_seconds = start_seconds;
        let mut previous_pitch = 60.0;
        let mut skipped = 0usize;
        for (begin, end, note) in sources {
            let begin_seconds = seconds_at(&input.tempo, GlobalBlick(begin))?;
            let end_seconds = seconds_at(&input.tempo, GlobalBlick(end))?;
            let begin_time = relative_time(begin_seconds - start_seconds, family)?;
            let end_time = relative_time(end_seconds - start_seconds, family)?;
            let (duration_seconds, gap_seconds) = if family == VoiceFamily::Sv1 {
                (
                    end_seconds - begin_seconds,
                    begin_seconds - previous_end_seconds,
                )
            } else {
                (
                    (end_time - begin_time) * FRAME_SECONDS,
                    (begin_time - previous_time) * FRAME_SECONDS,
                )
            };
            if end_time <= begin_time {
                return Err(VoiceError::new(format!(
                    "Note {} is shorter than one model frame",
                    note.id
                )));
            }
            // 短休止（<200ms）先留着：如果这个音符能正常发声，SV2 会把这段空隙并进
            // 前一个音符的时长里（不产生独立的 sil 记录），否则模型在短休止两侧会很
            // 容易把 k/d/t 这类阻塞辅音分到 1 帧或 0 帧，听感就是「吞辅音」。
            let mut pending_gap = gap_seconds;
            let push_gap = |score: &mut ExplicitScore, gap_seconds: f64, previous_pitch: f32| {
                // SV1 gaps are flagged rest records (kind 1); SV2 gaps
                // use the default kind and an unset flag.
                score.notes.push(ScoreNote {
                    source_note_id: None,
                    retake_seeds: Default::default(),
                    performance: Default::default(),
                    duration_seconds: gap_seconds,
                    pitch: previous_pitch,
                    phones: vec![ScorePhone {
                        language: language.id().to_owned(),
                        token: "sil".to_owned(),
                        source: None,
                        attributes: Default::default(),
                        source_note_onset_seconds: None,
                    }],
                    kind: u32::from(family == VoiceFamily::Sv1),
                    flag: family == VoiceFamily::Sv1,
                    tag: None,
                    parts: 1,
                    part_index: 0,
                });
            };
            // 音高越界、语言读不出、词典里没有读音、音素表对不上……都只让这个
            // 音符静音占位，时间轴照常往后走，不再让整首歌失败。
            let resolved = (|| -> Result<(f32, Vec<crate::model::Language>, Vec<Vec<String>>)> {
                let pitch = note
                    .pitch
                    .checked_add(input.pitch_offset)
                    .filter(|pitch| (0..=127).contains(pitch))
                    .ok_or_else(|| {
                        VoiceError::new(format!("音高 {} 超出 MIDI 范围", note.pitch))
                    })? as f32;
                let note_language = lexicon.note_language(note, language)?;
                let (note_languages, syllables) = super::pronunciation::resolve_note(
                    note,
                    note_language,
                    lexicon,
                    input.voice.dictionary.as_ref(),
                    duration_tree,
                )?
                .ok_or_else(|| VoiceError::new("词典里没有这条歌词的读音".to_owned()))?;
                Ok((pitch, note_languages, syllables))
            })();
            let (pitch, note_languages, syllables) = match resolved {
                Ok((pitch, note_languages, syllables))
                    if !syllables.is_empty()
                        && note_languages.len() == syllables.len()
                        && syllables.iter().all(|part| !part.is_empty()) =>
                {
                    (pitch, note_languages, syllables)
                }
                other => {
                    let reason = match other {
                        Ok(_) => "歌词没有解析出音素".to_owned(),
                        Err(error) => error.to_string(),
                    };
                    // 只有「读不出读音」这类跳过才登记；被静音、音高越界等不算。
                    record_skipped_lyric(&note.lyrics);
                    if pending_gap > 0.0 {
                        push_gap(&mut score, pending_gap, previous_pitch);
                        pending_gap = 0.0;
                    }
                    score.notes.push(silence(
                        duration_seconds,
                        previous_pitch,
                        family,
                        language.id(),
                    ));
                    previous_time = end_time;
                    previous_end_seconds = end_seconds;
                    skipped += 1;
                    log_unrenderable(skipped, note.id, &note.lyrics, &reason);
                    continue;
                }
            };
            if pending_gap > 0.0 {
                // SV2：<200ms 的短休止并入前一个音符的时长（与 SV2P 2.3.1 一致），
                // 让辅音在连续的气息里有足够帧数；其余情况保持独立休止记录。
                let gap_frames = (pending_gap / FRAME_SECONDS).round();
                let short_rest = family == VoiceFamily::Sv2
                    && !matches!(note.lyrics.trim(), "-" | "+" | "ー")
                    && gap_frames > 0.0
                    && gap_frames < 0.2 / FRAME_SECONDS;
                let previous_source = score.notes.last().and_then(|n| n.source_note_id);
                if short_rest && previous_source.is_some() {
                    let source = previous_source;
                    for record in score.notes.iter_mut().rev() {
                        if record.source_note_id != source {
                            break;
                        }
                        record.duration_seconds += pending_gap;
                    }
                } else {
                    push_gap(&mut score, pending_gap, previous_pitch);
                }
                pending_gap = 0.0;
            }
            let parts = u32::try_from(syllables.len())
                .map_err(|_| VoiceError::new("Too many syllables in one note"))?;
            if parts == 0 {
                return Err(VoiceError::new("Too many syllables in one note"));
            }
            let phoneme_attributes =
                crate::model::PhonemeAttributes::read(&note.attributes).map_err(VoiceError::new)?;
            let mut phone_index = 0;
            for (part_index, (tokens, part_language)) in
                syllables.into_iter().zip(note_languages).enumerate()
            {
                score.notes.push(ScoreNote {
                    source_note_id: Some(note.id),
                    retake_seeds: Some(super::retakes::note_seeds(note, family)?),
                    performance: crate::model::NotePerformance::from_parts(
                        &note.musical_type,
                        &note.attributes,
                    )
                    .map_err(VoiceError::new)?,
                    duration_seconds,
                    pitch,
                    phones: tokens
                        .into_iter()
                        .map(|token| {
                            let index = phone_index;
                            phone_index += 1;
                            ScorePhone {
                                language: part_language.id().to_owned(),
                                token,
                                source: Some(crate::model::SourcePhone {
                                    note_id: note.id,
                                    phone_index: index,
                                }),
                                attributes: phoneme_attributes
                                    .get(index)
                                    .copied()
                                    .unwrap_or_default(),
                                source_note_onset_seconds: Some(begin_seconds),
                            }
                        })
                        .collect(),
                    kind: 0,
                    // SV1 uses the note flag for even syllable splitting,
                    // which is enabled unless the note explicitly disables it.
                    flag: family == VoiceFamily::Sv1
                        && note
                            .attributes
                            .get("evenSyllableDuration")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(true),
                    tag: note
                        .extensions
                        .get("accent")
                        .and_then(serde_json::Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned),
                    parts,
                    part_index: part_index as u32,
                });
            }
            previous_time = end_time;
            previous_end_seconds = end_seconds;
            previous_pitch = pitch;
        }
        if skipped > 0 {
            log_skipped_total(skipped);
        }
        // ExplicitScore::prepare materializes the boundary context
        // and moves leading consonants into the preceding temporal record.
        Ok(score)
    }
}

/// Native SV1 retains seconds; SV2 uses integer frame positions. The latter
/// remain exact f64 integers so subtraction happens before scaling to seconds.
fn relative_time(seconds: f64, family: VoiceFamily) -> Result<f64> {
    let frames = seconds / FRAME_SECONDS;
    if !frames.is_finite() || frames < 0.0 || frames >= u32::MAX as f64 {
        return Err(VoiceError::new(
            "Score time exceeds the supported model frame range",
        ));
    }
    match family {
        // SV1 retains the mapped note duration in seconds. Both
        // syllable partitioning and phone timing corrections precede its
        // acoustic consumer's cumulative frame quantization.
        VoiceFamily::Sv1 | VoiceFamily::R1Std | VoiceFamily::R2Std => Ok(seconds),
        // Quantize SV2 absolute boundaries relative to the phrase origin,
        // rather than each duration independently, to avoid accumulated drift.
        VoiceFamily::Sv2Compatible | VoiceFamily::Sv2 => {
            Ok((frames + f64::from_bits(0x3fdf_ffff_ffff_ffff)).trunc())
        }
    }
}

fn validate_tempo(mapping: &TempoMapping) -> Result<()> {
    if !mapping.origin_seconds.is_finite()
        || mapping
            .points
            .first()
            .is_none_or(|point| point.position.0 != 0)
        || mapping
            .points
            .iter()
            .any(|point| !point.bpm.is_finite() || point.bpm <= 0.0)
        || mapping
            .points
            .windows(2)
            .any(|pair| pair[0].position.0 >= pair[1].position.0)
    {
        return Err(VoiceError::new("Invalid project tempo mapping"));
    }
    Ok(())
}

fn seconds_at(mapping: &TempoMapping, position: GlobalBlick) -> Result<f64> {
    let mut seconds = mapping.origin_seconds;
    if position.0 < 0 {
        seconds += position.0 as f64 / QUARTER as f64 * 60.0 / mapping.points[0].bpm;
    } else {
        for (index, point) in mapping.points.iter().enumerate() {
            if position.0 <= point.position.0 {
                break;
            }
            let end = mapping
                .points
                .get(index + 1)
                .map_or(position.0, |next| next.position.0.min(position.0));
            let distance = i128::from(end) - i128::from(point.position.0);
            seconds += distance as f64 / QUARTER as f64 * 60.0 / point.bpm;
        }
    }
    if !seconds.is_finite() {
        return Err(VoiceError::new("Project time mapping is non-finite"));
    }
    Ok(seconds)
}

//! 外部歌词格式的读写：UST / USTX / VSQX / MIDI。
//!
//! 解析侧逐条对照 OpenUtau（含 OpenUtau Mobile 分支）的实现移植：
//! `OpenUtau.Core/Classic/Ust.cs`、`UstNote.cs`、`OpenUtau.Core/Format/USTx.cs`、
//! `VSQx.cs`、`MidiWriter.cs`。移植的只是"读文件"这一层业务逻辑，
//! 界面、控件、主题全部还是 RynthV 自己的，没有引入任何 OpenUtau UI 代码。
//!
//! 内部一律用 blick（1 拍 = 705_600_000）计时，外部格式基本是
//! resolution tick = 1 拍（VOCALOID / UTAU 都是 480），所以进出都要换算。
//! 导入侧统一产出 `crate::midi::MidiFile`，直接复用 `Editor::from_midi`。

use crate::{
    midi::{MidiFile, MidiNote, MidiTrack},
    model::{Meter, Note, Project, QUARTER, Tempo, TimeAxis, Track},
};
use std::{collections::BTreeMap, fs, path::Path};

/// UST / VOCALOID 的每拍 tick 数。
pub const TICKS_PER_QUARTER: i64 = 480;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Svp,
    Ust,
    Ustx,
    Vsqx,
    Midi,
}

impl Kind {
    pub fn of(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "svp" => Self::Svp,
            "ust" => Self::Ust,
            "ustx" => Self::Ustx,
            "vsqx" => Self::Vsqx,
            "mid" | "midi" => Self::Midi,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Svp => "Synthesizer V 工程",
            Self::Ust => "UTAU 工程（UST）",
            Self::Ustx => "OpenUtau 工程（USTX）",
            Self::Vsqx => "VOCALOID 工程（VSQX）",
            Self::Midi => "MIDI",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Svp => "svp",
            Self::Ust => "ust",
            Self::Ustx => "ustx",
            Self::Vsqx => "vsqx",
            Self::Midi => "mid",
        }
    }

    /// 打开/导入对话框接受的扩展名。
    pub fn all_extensions() -> &'static [&'static str] {
        &["svp", "ust", "ustx", "vsqx", "mid", "midi"]
    }
}

pub fn blick_to_tick(blick: i64) -> i64 {
    (blick as f64 / QUARTER as f64 * TICKS_PER_QUARTER as f64).round() as i64
}

pub fn tick_to_blick(tick: i64) -> i64 {
    tick_to_blick_at(tick, TICKS_PER_QUARTER)
}

/// 按文件的 resolution 把 tick 换成 blick。
fn tick_to_blick_at(tick: i64, resolution: i64) -> i64 {
    (tick as f64 / resolution.max(1) as f64 * QUARTER as f64).round() as i64
}

/// 一条声部：名字 + 绝对起点（blick）的扁平音符。
struct Layer {
    name: String,
    notes: Vec<FlatNote>,
}

struct FlatNote {
    start: i64,
    duration: i64,
    pitch: i32,
    lyric: String,
    /// 音高线：(相对音符起点的 blick, 绝对 MIDI 音高)。
    pitch_curve: Option<Vec<(i64, f64)>>,
}

fn layers(project: &Project) -> Vec<Layer> {
    let mut result = Vec::new();
    for track in &project.tracks {
        let Some(layer) = layer_of(project, track) else {
            continue;
        };
        if !layer.notes.is_empty() {
            result.push(layer);
        }
    }
    result
}

fn layer_of(project: &Project, track: &Track) -> Option<Layer> {
    let mut notes = Vec::new();
    for reference in &track.groups {
        let Some(group) = project.group(&reference.group_id) else {
            continue;
        };
        for note in &group.notes {
            notes.push(flat(note, reference.blick_offset, reference.pitch_offset));
        }
    }
    for note in &track.main_group.notes {
        notes.push(flat(note, 0, track.main_ref.pitch_offset));
    }
    notes.sort_by_key(|note| note.start);
    Some(Layer {
        name: track.name.clone(),
        notes,
    })
}

fn flat(note: &Note, offset: i64, transpose: i32) -> FlatNote {
    FlatNote {
        start: note.onset + offset,
        duration: note.duration,
        pitch: note.pitch + transpose,
        lyric: if note.lyrics.trim().is_empty() {
            "a".into()
        } else {
            note.lyrics.clone()
        },
        pitch_curve: None,
    }
}

fn empty_file(time: TimeAxis, layers: Vec<Layer>) -> MidiFile {
    let tracks = layers
        .into_iter()
        .enumerate()
        .map(|(index, layer)| MidiTrack {
            name: layer.name,
            source_index: index,
            channel: Some(0),
            instrument: "Voice".into(),
            notes: layer
                .notes
                .into_iter()
                .map(|note| MidiNote {
                    onset: note.start,
                    duration: note.duration.max(1),
                    pitch: note.pitch,
                    lyrics: Some(note.lyric),
                    pitch_curve: note.pitch_curve,
                })
                .collect(),
        })
        .collect();
    MidiFile {
        tracks,
        time,
        warnings: Vec::new(),
    }
}

/// 把一条声部里的负起点整体右移，保证工程从 0 开始。
fn normalize(layers: &mut [Layer]) {
    for layer in layers.iter_mut() {
        let Some(min) = layer.notes.iter().map(|note| note.start).min() else {
            continue;
        };
        if min < 0 {
            for note in layer.notes.iter_mut() {
                note.start -= min;
            }
        }
    }
}

fn time_axis(tempos: Vec<Tempo>, meters: Vec<Meter>) -> TimeAxis {
    let mut tempo = tempos;
    tempo.retain(|item| item.bpm.is_finite() && item.bpm > 0.0);
    tempo.sort_by_key(|item| item.position);
    if tempo.is_empty() || tempo[0].position != 0 {
        tempo.insert(
            0,
            Tempo {
                position: 0,
                bpm: tempo.first().map_or(120.0, |t| t.bpm),
                extra: Default::default(),
            },
        );
    }
    let mut meter = meters;
    meter.sort_by_key(|item| item.index);
    if meter.is_empty() || meter[0].index != 0 {
        meter.insert(
            0,
            Meter {
                index: 0,
                numerator: 4,
                denominator: 4,
                extra: Default::default(),
            },
        );
    }
    TimeAxis {
        meter,
        tempo,
        start_time_seconds: 0.0,
        extra: Default::default(),
    }
}

// ───────────────────────────── 导入 ─────────────────────────────

/// 读取 UST / USTX / VSQX / MIDI 并转成统一的 MIDI 中间结构。
pub fn load_notes(path: &Path) -> Result<MidiFile, String> {
    let kind = Kind::of(path).ok_or_else(|| {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("该文件");
        format!("{name}：不支持的文件类型（支持 svp / ust / ustx / vsqx / mid）")
    })?;
    if kind == Kind::Svp {
        return Err("svp 请走工程打开流程".into());
    }
    if kind == Kind::Midi {
        return crate::midi::load(path);
    }
    let bytes = fs::read(path).map_err(|error| format!("无法读取文件：{error}"))?;
    if bytes.len() > 64 * 1024 * 1024 {
        return Err("文件不能超过 64 MiB".into());
    }
    match kind {
        Kind::Ust => ust::parse(&bytes),
        Kind::Ustx => ustx::parse(&decode_xml(&bytes)),
        Kind::Vsqx => vsqx::parse(&decode_xml(&bytes)),
        _ => unreachable!(),
    }
}

/// 文本类格式按 XML 声明或默认 UTF-8 解码。
fn decode_xml(bytes: &[u8]) -> String {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(256)]).to_ascii_lowercase();
    let encoding = if head.contains("encoding=\"utf-16\"") || head.contains("encoding='utf-16'") {
        encoding_rs::UTF_16LE
    } else if head.contains("shift_jis") || head.contains("shift-jis") {
        encoding_rs::SHIFT_JIS
    } else if head.contains("gbk") || head.contains("gb2312") || head.contains("gb18030") {
        encoding_rs::GBK
    } else {
        encoding_rs::UTF_8
    };
    let (text, _, _) = encoding.decode(bytes);
    text.into_owned()
}

fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// 把工程导出成指定格式。SVP 由 storage 负责，这里只处理外部格式。
pub fn export(project: &Project, path: &Path) -> Result<(), String> {
    let kind = Kind::of(path).ok_or("不支持的文件扩展名")?;
    let layers = layers(project);
    if layers.is_empty() {
        return Err("工程里还没有音符，无法导出".into());
    }
    let bpm = project.time.tempo.first().map_or(120.0, |t| t.bpm);
    let meter = project.time.meter.first().cloned().unwrap_or(Meter {
        index: 0,
        numerator: 4,
        denominator: 4,
        extra: Default::default(),
    });
    let bytes = match kind {
        // UST 是 UTAU 的文本格式，日文歌词按 Shift-JIS 写，中文等写不进
        // Shift-JIS 时退回 UTF-8 并在 [#SETTING] 里声明 Charset。
        Kind::Ust => ust::encode(&ust::write(&layers, bpm, &meter)),
        Kind::Ustx => ustx::write(&layers, &project.time).into_bytes(),
        Kind::Vsqx => vsqx::write(&layers, &project.time).into_bytes(),
        Kind::Midi => return midi_out::write(&layers, &project.time, path),
        Kind::Svp => return Err("svp 请走工程保存流程".into()),
    };
    fs::write(path, bytes).map_err(|error| format!("无法写入文件：{error}"))
}

/// UST/USTX 里一个歌词块归一后的三种命运。
enum UstLyric {
    /// 休止符（`R`），不进工程。
    Rest,
    /// 延音（连音线）：接在上一个音符尾巴上。
    Tie,
    /// 真正要唱的音节。
    Sing(String),
}

/// UTAU / OpenUtau 的歌词写法归一：
/// * `R` / `r` 是休止符；
/// * `-` `+` `+~` `+*` `-~` `-*` 是延音（连音线），要把上一个音符拉长；
/// * `a か`、`- か`、`n か` 是 VCV 連続音的别名，真正发音的是空格后那一段；
/// * `か-`、`- か-` 是 CVVC 的母音終端别名，取前半段；
/// * `!xxx` 是音素提示，原样变成 `[xxx]`。
fn classify_lyric(raw: &str) -> UstLyric {
    let raw = raw.trim().trim_start_matches('?').trim();
    if raw.is_empty() {
        return UstLyric::Sing("a".to_string());
    }
    if raw.eq_ignore_ascii_case("r") {
        return UstLyric::Rest;
    }
    if matches!(raw, "-" | "+" | "+~" | "+*" | "-~" | "-*" | "~" | "*") {
        return UstLyric::Tie;
    }
    if let Some(hint) = raw.strip_prefix('!') {
        return UstLyric::Sing(format!("[{hint}]"));
    }
    let tokens: Vec<&str> = raw
        .split(|character: char| character.is_whitespace() || character == '・')
        .filter(|token| !token.is_empty())
        .collect();
    let last = tokens.last().copied().unwrap_or(raw);
    let trimmed = last.trim_matches('-');
    let text = if trimmed.is_empty() { last } else { trimmed };
    if matches!(text, "-" | "+" | "+~" | "+*") {
        return UstLyric::Tie;
    }
    UstLyric::Sing(text.to_string())
}

// ───────────────────────────── UST ─────────────────────────────
//
// 对齐 OpenUtau `Ust.cs` / `UstNote.cs`：
// * 编码：先按 Shift-JIS 读头 10 行找 `Charset=`，找不到默认 Shift-JIS；
// * 定位：`Delta + Duration + Length` 三者齐全时按 UST 2.0 的增量模型算位置，
//   否则 `Length` 从上一个音符结尾接上；
// * 歌词：去掉前导 `?`，`!xxx` 变成 `[xxx]`，`R` 是休止符不进工程；
// * Tempo：首个合法速度写进工程头，之后的速度变成变速点；
// * 头部速度异常（<=0 或 >1000）时用第一个音符的 Tempo 修掉。

mod ust {
    use super::*;
    use encoding_rs::{BIG5, EUC_KR, Encoding, GBK, SHIFT_JIS, UTF_16LE, UTF_8};

    /// UST 里 `Charset=` 的取值，对齐 OpenUtau 的 Encoding.GetEncoding 别名。
    fn encoding_of(label: &str) -> Option<&'static Encoding> {
        let key: String = label
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|character| !matches!(character, ' ' | '-' | '_'))
            .collect();
        Some(match key.as_str() {
            "utf8" | "65001" => UTF_8,
            "shiftjis" | "sjis" | "932" | "windows31j" | "cp932" | "mskanji" => SHIFT_JIS,
            "gbk" | "936" | "gb2312" | "gb18030" | "54936" => GBK,
            "big5" | "950" => BIG5,
            "euckr" | "949" | "51949" => EUC_KR,
            "utf16" | "utf16le" | "unicode" | "1200" => UTF_16LE,
            _ => return None,
        })
    }

    /// 先按 Shift-JIS 探测 `Charset=`，与 OpenUtau 的 DetectEncoding 一致。
    pub fn decode(bytes: &[u8]) -> String {
        let probe = SHIFT_JIS.decode(bytes).0;
        let mut encoding = SHIFT_JIS;
        for line in probe.lines().take(10) {
            let line = line.trim().trim_start_matches('\u{feff}');
            if let Some(value) = line.strip_prefix("Charset=")
                && let Some(found) = encoding_of(value)
            {
                encoding = found;
                break;
            }
        }
        let (text, _, _) = encoding.decode(bytes);
        text.into_owned()
    }

    struct Block {
        header: String,
        lines: Vec<(String, String)>,
    }

    fn blocks(text: &str) -> Vec<Block> {
        let mut result: Vec<Block> = Vec::new();
        for line in text.lines() {
            let line = line.trim().trim_start_matches('\u{feff}');
            if line.is_empty() {
                continue;
            }
            if line.starts_with("[#") && line.ends_with(']') {
                result.push(Block {
                    header: line.to_string(),
                    lines: Vec::new(),
                });
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            if let Some(block) = result.last_mut() {
                block.lines.push((key.trim().to_string(), value.trim().to_string()));
            }
        }
        result
    }

    fn number(value: &str) -> Option<f64> {
        let value = value.trim();
        if value.is_empty() {
            return Some(0.0);
        }
        value.parse::<f64>().ok()
    }

    pub fn parse(bytes: &[u8]) -> Result<MidiFile, String> {
        let text = decode(bytes);
        let blocks = blocks(&text);
        let mut bpm = 120.0_f64;
        let mut name = String::new();
        if let Some(setting) = blocks
            .iter()
            .find(|block| block.header.eq_ignore_ascii_case("[#SETTING]"))
        {
            for (key, value) in &setting.lines {
                match key.as_str() {
                    "Tempo" => {
                        if let Some(found) = number(value)
                            && found > 0.0
                        {
                            bpm = found;
                        }
                    }
                    "ProjectName" => name = value.trim().to_string(),
                    _ => {}
                }
            }
        }
        // UTAU 里 Tempo 偶尔写成 500000 这种微秒值，按 OpenUtau 的做法用音符速度修掉。
        let mut fix_head_tempo = bpm <= 0.0 || bpm > 1000.0;
        let mut tempos: Vec<Tempo> = Vec::new();
        let mut notes: Vec<FlatNote> = Vec::new();
        let (mut last_pos, mut last_end) = (0_i64, 0_i64);
        for block in &blocks {
            let header = block
                .header
                .trim_start_matches("[#")
                .trim_end_matches(']')
                .trim();
            if header.eq_ignore_ascii_case("SETTING")
                || header.eq_ignore_ascii_case("VERSION")
                || header.eq_ignore_ascii_case("TRACKEND")
            {
                continue;
            }
            // [#PREV]、[#xxxx] 这类非音符块直接跳过，不打断整份导入。
            if header.parse::<u32>().is_err() {
                continue;
            }
            let mut length = None;
            let mut duration = None;
            let mut delta = None;
            let mut lyric: Option<String> = None;
            let mut pitch = 60;
            let mut note_tempo = None;
            for (key, value) in &block.lines {
                match key.as_str() {
                    "Length" => length = number(value).map(|value| value as i64),
                    "Duration" => duration = number(value).map(|value| value as i64),
                    "Delta" => delta = number(value).map(|value| value as i64),
                    "Lyric" => lyric = Some(value.trim().to_string()),
                    "NoteNum" => pitch = number(value).map_or(60, |value| value.round() as i32),
                    "Tempo" => note_tempo = number(value),
                    _ => {}
                }
            }
            let (position, length) =
                if let (Some(delta), Some(duration), Some(_)) = (delta, duration, length) {
                    (last_pos + delta, duration)
                } else if let Some(length) = length {
                    (last_end, length)
                } else {
                    continue;
                };
            last_pos = position;
            last_end = position + length;
            if let Some(found) = note_tempo
                && found.is_finite()
                && found > 0.0
            {
                if fix_head_tempo {
                    bpm = found;
                    fix_head_tempo = false;
                } else {
                    tempos.push(Tempo {
                        position: tick_to_blick(position),
                        bpm: found.clamp(1.0, 1000.0),
                        extra: Default::default(),
                    });
                }
            }
            let lyric = classify_lyric(&lyric.unwrap_or_default());
            if matches!(lyric, UstLyric::Rest) {
                continue;
            }
            // 连音线：接在上一个音符后面，位置对得上才接，否则当孤立音符丢掉。
            if matches!(lyric, UstLyric::Tie) {
                if let Some(last) = notes.last_mut()
                    && position <= last.start + last.duration + 1
                {
                    last.duration = (position + length).max(last.start + last.duration) - last.start;
                }
                continue;
            }
            if length <= 0 || !(0..=127).contains(&pitch) {
                continue;
            }
            notes.push(FlatNote {
                start: tick_to_blick(position),
                duration: tick_to_blick(length).max(1),
                pitch,
                lyric: match lyric {
                    UstLyric::Sing(text) => text,
                    _ => "a".to_string(),
                },
                pitch_curve: None,
            });
        }
        if notes.is_empty() {
            return Err("UST 里没有找到音符（可能全部是休止符）".into());
        }
        let name = if name.is_empty() {
            "UST".to_string()
        } else {
            name
        };
        let mut layers = vec![Layer { name, notes }];
        normalize(&mut layers);
        let mut all = vec![Tempo {
            position: 0,
            bpm: bpm.clamp(1.0, 1000.0),
            extra: Default::default(),
        }];
        all.extend(tempos);
        Ok(empty_file(time_axis(all, Vec::new()), layers))
    }

    pub fn write(layers: &[Layer], bpm: f64, meter: &Meter) -> String {
        let mut out = String::new();
        out.push_str("[#VERSION]\nUST Version1.2\n[#SETTING]\n");
        out.push_str(&format!("Tempo={bpm:.2}\n"));
        out.push_str("Tracks=1\nProjectName=RynthV\n");
        out.push_str(&format!(
            "TimeSign={}/{}\n",
            meter.numerator, meter.denominator
        ));
        out.push_str("Mode2=True\n");
        // UST 是单轨格式，多轨时用第一个有声部的轨。
        let Some(layer) = layers.first() else {
            return out;
        };
        let mut cursor = 0_i64;
        for (index, note) in layer.notes.iter().enumerate() {
            let start = blick_to_tick(note.start);
            let length = blick_to_tick(note.duration).max(1);
            // UST 的空隙用休止符（Lyric=R）表示。
            if start > cursor {
                out.push_str(&format!(
                    "[#{:04}]\nLength={}\nLyric=R\nNoteNum=60\n",
                    index * 10,
                    start - cursor
                ));
            }
            cursor = (start + length).max(cursor);
            out.push_str(&format!(
                "[#{:04}]\nLength={length}\nLyric={}\nNoteNum={}\nPreUtterance=\n",
                index * 10 + 1,
                if note.lyric.trim().is_empty() {
                    "a"
                } else {
                    note.lyric.trim()
                },
                note.pitch
            ));
        }
        out.push_str("[#TRACKEND]\n");
        out
    }

    /// 能整份写进 Shift-JIS 就写 Shift-JIS（UTAU 原生编码），否则写 UTF-8。
    /// 两种都带上 `Charset=`，回读时按声明挑编码。
    pub fn encode(text: &str) -> Vec<u8> {
        let body: String = text.replacen(
            "[#SETTING]\n",
            "[#SETTING]\nCharset=Shift_JIS\n",
            1,
        );
        let (bytes, _, had_errors) = SHIFT_JIS.encode(&body);
        if !had_errors {
            return bytes.into_owned();
        }
        text.replacen("[#SETTING]\n", "[#SETTING]\nCharset=UTF-8\n", 1)
            .into_bytes()
    }
}

// ───────────────────────────── USTX ─────────────────────────────
//
// USTX 是 OpenUtau 的工程格式，内容是 YAML（不是 JSON）。
// 键名按 OpenUtau 的 UnderscoredNamingConvention 使用 snake_case，
// 这里同时兼容早期驼峰写法。音符位置是相对 part 起点的 tick。

mod ustx {
    use super::*;
    use yaml_rust2::{Yaml, YamlLoader};

    fn number(node: &Yaml) -> Option<f64> {
        match node {
            Yaml::Integer(value) => Some(*value as f64),
            Yaml::Real(value) => value.trim().parse().ok(),
            Yaml::String(value) => value.trim().parse().ok(),
            Yaml::Boolean(value) => Some(if *value { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    fn text(node: &Yaml) -> Option<String> {
        match node {
            Yaml::String(value) => Some(value.clone()),
            Yaml::Integer(value) => Some(value.to_string()),
            Yaml::Real(value) => Some(value.clone()),
            _ => None,
        }
    }

    fn get<'a>(node: &'a Yaml, keys: &[&str]) -> Option<&'a Yaml> {
        let hash = node.as_hash()?;
        keys.iter()
            .filter_map(|key| hash.get(&Yaml::String((*key).to_string())))
            .find(|value| !value.is_badvalue())
    }

    fn seq<'a>(node: &'a Yaml, keys: &[&str]) -> &'a [Yaml] {
        get(node, keys)
            .and_then(|value| value.as_vec())
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn string(node: &Yaml, keys: &[&str]) -> Option<String> {
        get(node, keys)
            .and_then(text)
            .map(|text| text.trim().to_string())
    }

    fn int(node: &Yaml, keys: &[&str], fallback: i64) -> i64 {
        get(node, keys)
            .and_then(number)
            .map_or(fallback, |value| value.round() as i64)
    }

    /// 读一条 USTX 音高线：`pitch.data[].x` 是相对音符起点的毫秒，
    /// `y` 是相对音高的十分之一半音（OpenUtau 的 PitchPoint）。
    /// 返回 (相对音符起点的 blick, 绝对 MIDI 音高)。
    fn pitch_line(
        note: &Yaml,
        start: i64,
        tone: i32,
        bpm_at: &dyn Fn(i64) -> f64,
    ) -> Option<Vec<(i64, f64)>> {
        let node = get(note, &["pitch", "Pitch"])?;
        let data = node
            .as_vec()
            .or_else(|| get(node, &["data", "Data"]).and_then(Yaml::as_vec))?;
        let bpm = bpm_at(start);
        let mut points: Vec<(i64, f64)> = Vec::new();
        for item in data {
            let (Some(x), Some(y)) = (
                get(item, &["x", "X"]).and_then(number),
                get(item, &["y", "Y"]).and_then(number),
            ) else {
                continue;
            };
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            let offset = (x / 60_000.0 * bpm * QUARTER as f64).round() as i64;
            let pitch = (tone as f64 + y / 10.0).clamp(0.0, 127.0);
            points.push((offset, pitch));
        }
        points.sort_by_key(|(blick, _)| *blick);
        points.dedup_by_key(|(blick, _)| *blick);
        (points.len() >= 2).then_some(points)
    }

    pub fn parse(text: &str) -> Result<MidiFile, String> {
        let documents =
            YamlLoader::load_from_str(text).map_err(|error| format!("USTX 解析失败：{error}"))?;
        let root = documents.first().ok_or("USTX 文件是空的")?;
        if !root.is_hash() {
            return Err("USTX 解析失败：根节点不是映射".into());
        }
        // OpenUtau 的 resolution 固定 480，但老文件可能显式写别的值。
        let resolution = int(root, &["resolution"], TICKS_PER_QUARTER).max(1);
        let scale = |tick: i64| tick_to_blick_at(tick, resolution);

        let mut tempos = Vec::new();
        for item in seq(root, &["tempos", "Tempos"]) {
            let position = int(item, &["position", "Position"], 0).max(0);
            let bpm = get(item, &["bpm", "Bpm"])
                .and_then(number)
                .unwrap_or(120.0);
            if bpm.is_finite() && bpm > 0.0 {
                tempos.push(Tempo {
                    position: scale(position),
                    bpm: bpm.clamp(1.0, 1000.0),
                    extra: Default::default(),
                });
            }
        }
        if tempos.is_empty() {
            // 老工程（ustx < 0.6）把速度和拍号写在顶层。
            let bpm = get(root, &["bpm"]).and_then(number).unwrap_or(120.0);
            tempos.push(Tempo {
                position: 0,
                bpm: bpm.clamp(1.0, 1000.0),
                extra: Default::default(),
            });
        }

        // 音高线的 x 是毫秒，得按当时曲速换成 blick。
        let mut tempo_order: Vec<(i64, f64)> = tempos
            .iter()
            .map(|tempo| (tempo.position, tempo.bpm))
            .collect();
        tempo_order.sort_by_key(|(position, _)| *position);
        let bpm_at = move |blick: i64| -> f64 {
            tempo_order
                .iter()
                .take_while(|(position, _)| *position <= blick)
                .last()
                .map_or(120.0, |(_, bpm)| *bpm)
        };

        let mut meters = Vec::new();
        for item in seq(root, &["time_signatures", "timeSignatures"]) {
            let numerator = int(item, &["beat_per_bar", "beatPerBar"], 4).clamp(1, 64) as u32;
            let denominator = int(item, &["beat_unit", "beatUnit"], 4).clamp(1, 64) as u32;
            let bar = int(item, &["bar_position", "barPosition"], 0).max(0) as i32;
            meters.push(Meter {
                index: bar,
                numerator,
                denominator,
                extra: Default::default(),
            });
        }
        if meters.is_empty() {
            let numerator = int(root, &["beat_per_bar", "beatPerBar"], 4).clamp(1, 64) as u32;
            let denominator = int(root, &["beat_unit", "beatUnit"], 4).clamp(1, 64) as u32;
            meters.push(Meter {
                index: 0,
                numerator,
                denominator,
                extra: Default::default(),
            });
        }

        // 轨道名：track_name > name > singer。
        let track_names: Vec<String> = seq(root, &["tracks", "Tracks"])
            .iter()
            .enumerate()
            .map(|(index, track)| {
                string(track, &["track_name", "trackName", "name", "singer"])
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| format!("轨道 {}", index + 1))
            })
            .collect();

        // 声部：优先 voice_parts，兼容把音符直接写在 parts 里的老文件。
        let parts = if seq(root, &["voice_parts", "voiceParts"]).is_empty() {
            seq(root, &["parts", "Parts"])
        } else {
            seq(root, &["voice_parts", "voiceParts"])
        };

        let mut grouped: BTreeMap<usize, Vec<FlatNote>> = BTreeMap::new();
        for part in parts {
            let track_no = int(part, &["track_no", "trackNo"], 0).max(0) as usize;
            let offset = scale(int(part, &["position", "Position"], 0));
            let notes = grouped.entry(track_no).or_default();
            for item in seq(part, &["notes", "Notes"]) {
                let start = offset + scale(int(item, &["position", "Position"], 0));
                let duration = scale(int(item, &["duration", "Duration"], 0));
                let pitch = int(item, &["tone", "Tone"], 60);
                let lyric = classify_lyric(
                    &string(item, &["lyric", "Lyric"]).unwrap_or_else(|| "a".into()),
                );
                match lyric {
                    UstLyric::Rest => continue,
                    // `-` / `+~` 这些延音写法接在上一个音符尾巴上。
                    UstLyric::Tie => {
                        if let Some(last) = notes.last_mut()
                            && last.start + last.duration <= start + 1
                        {
                            last.duration = (start + duration).max(last.start + last.duration)
                                - last.start;
                        }
                        continue;
                    }
                    UstLyric::Sing(text) => {
                        if duration <= 0 || !(0..=127).contains(&pitch) {
                            continue;
                        }
                        let pitch_curve = pitch_line(item, start, pitch as i32, &bpm_at);
                        notes.push(FlatNote {
                            start,
                            duration,
                            pitch: pitch as i32,
                            lyric: text,
                            pitch_curve,
                        });
                    }
                }
            }
        }

        let mut layers = Vec::new();
        for (track_no, notes) in grouped {
            if notes.is_empty() {
                continue;
            }
            let name = track_names
                .get(track_no)
                .cloned()
                .unwrap_or_else(|| format!("轨道 {}", track_no + 1));
            layers.push(Layer { name, notes });
        }
        if layers.is_empty() {
            return Err("USTX 里没有找到音符".into());
        }
        normalize(&mut layers);
        Ok(empty_file(time_axis(tempos, meters), layers))
    }

    /// 写出 OpenUtau 能直接打开的 USTX：YAML + snake_case 键名。
    pub fn write(layers: &[Layer], time: &TimeAxis) -> String {
        let bpm = time.tempo.first().map_or(120.0, |tempo| tempo.bpm);
        let meter = time.meter.first();
        let numerator = meter.map_or(4, |meter| meter.numerator);
        let denominator = meter.map_or(4, |meter| meter.denominator);
        let mut out = String::new();
        out.push_str("name: RynthV\ncomment: ''\noutput_dir: Vocal\ncache_dir: UCache\n");
        out.push_str("ustx_version: 0.10\n");
        out.push_str(&format!(
            "bpm: {bpm:.6}\nbeat_per_bar: {numerator}\nbeat_unit: {denominator}\n"
        ));
        out.push_str("expressions: {}\nexp_selectors:\n");
        for selector in [
            "dyn", "pitd", "clr", "eng", "vel", "vol", "atk", "dec", "gen", "bre",
        ] {
            out.push_str(&format!("- {selector}\n"));
        }
        out.push_str("exp_primary: 0\nexp_secondary: 1\nkey: 0\n");

        out.push_str("time_signatures:\n");
        let mut bar = 0_i64;
        for (index, item) in time.meter.iter().enumerate() {
            out.push_str(&format!(
                "- bar_position: {bar}\n  beat_per_bar: {}\n  beat_unit: {}\n",
                item.numerator, item.denominator
            ));
            if let Some(next) = time.meter.get(index + 1) {
                bar += (next.index - item.index) as i64 * item.numerator as i64 * 4
                    / item.denominator.max(1) as i64;
            }
        }
        out.push_str("tempos:\n");
        for tempo in &time.tempo {
            out.push_str(&format!(
                "- position: {}\n  bpm: {:.6}\n",
                blick_to_tick(tempo.position).max(0),
                tempo.bpm
            ));
        }

        out.push_str("tracks:\n");
        for (index, layer) in layers.iter().enumerate() {
            out.push_str("- singer: ''\n  phonemizer: OpenUtau.Core.DefaultPhonemizer\n");
            out.push_str(&format!("  track_name: {}\n", yaml_scalar(&layer.name)));
            out.push_str(&format!(
                "  track_color: Blue\n  mute: false\n  solo: false\n  volume: 0\n  pan: 0\n  track_no: {index}\n"
            ));
            out.push_str("  renderer_settings: {}\n  track_expressions: []\n  voice_color_names:\n  - ''\n");
        }

        out.push_str("voice_parts:\n");
        for (index, layer) in layers.iter().enumerate() {
            let end = layer
                .notes
                .iter()
                .map(|note| blick_to_tick(note.start + note.duration))
                .max()
                .unwrap_or(0);
            out.push_str(&format!(
                "- name: {}\n  comment: ''\n  track_no: {index}\n  position: 0\n  duration: {end}\n  notes:\n",
                yaml_scalar(&layer.name)
            ));
            for note in &layer.notes {
                out.push_str(&format!(
                    "  - position: {}\n    duration: {}\n    tone: {}\n    lyric: {}\n",
                    blick_to_tick(note.start).max(0),
                    blick_to_tick(note.duration).max(1),
                    note.pitch,
                    yaml_scalar(&note.lyric)
                ));
                out.push_str(
                    "    pitch:\n      data:\n      - x: 0\n        y: 0\n        shape: io\n      snap_first: true\n",
                );
                out.push_str(
                    "    vibrato:\n      length: 0\n      period: 175\n      depth: 25\n      in: 10\n      out: 10\n      shift: 0\n      drift: 0\n      vol_link: 0\n",
                );
                out.push_str(
                    "    tuning: 0\n    phoneme_expressions: []\n    phoneme_overrides: []\n",
                );
            }
        }
        out
    }

    /// YAML 标量：能裸写就裸写，含特殊字符或看起来像数字就加单引号。
    fn yaml_scalar(text: &str) -> String {
        let risky = text.is_empty()
            || text.chars().any(|character| {
                matches!(
                    character,
                    ':' | '#'
                        | '\''
                        | '"'
                        | '\n'
                        | '\r'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | ','
                        | '&'
                        | '*'
                        | '!'
                        | '|'
                        | '>'
                        | '%'
                        | '@'
                        | '`'
                )
            })
            || text.starts_with(['-', '?', ' '])
            || text.ends_with(' ')
            || text.parse::<f64>().is_ok()
            || matches!(
                text.to_ascii_lowercase().as_str(),
                "true" | "false" | "null" | "yes" | "no" | "~"
            );
        if risky {
            format!("'{}'", text.replace('\'', "''"))
        } else {
            text.to_string()
        }
    }
}

// ───────────────────────────── VSQX ─────────────────────────────
//
// 对齐 OpenUtau `VSQx.cs`：v3（vsq3 命名空间）与 v4（vsq4）的标签名不同，
// 速度统一是 bpm*100，part 位置要减掉 preMeasure 的前置小节。

mod vsqx {
    use super::*;

    /// 极简 XML 扫描：把 `<prefix:block>` 到 `</prefix:block>` 之间的直接子元素
    /// 抽成 局部名 → 文本 的映射。VSQX 结构很浅，够用且不引入 XML 依赖。
    fn blocks(xml: &str, block: &str) -> Vec<BTreeMap<String, String>> {
        let mut result = Vec::new();
        let mut rest = xml;
        while let Some(open) = find_open(rest, block) {
            let after = &rest[open..];
            let Some(close) = find_close(after, block) else {
                break;
            };
            let inner = &after[open_of(after)..close];
            let mut pairs = BTreeMap::new();
            let mut cursor = 0;
            while let Some(start) = inner[cursor..].find('<') {
                let start = cursor + start;
                let Some(end) = inner[start..].find('>') else {
                    break;
                };
                let end = start + end;
                let tag = &inner[start + 1..end];
                if tag.starts_with('/') || tag.ends_with('/') || tag.starts_with('?') {
                    cursor = end + 1;
                    continue;
                }
                let name = local(tag);
                let closing = format!("</{tag}>");
                let Some(stop) = inner[end..].find(&closing) else {
                    cursor = end + 1;
                    continue;
                };
                let value = &inner[end + 1..end + stop];
                if !value.contains('<') {
                    pairs.insert(name.to_string(), value.trim().to_string());
                }
                cursor = end + stop + closing.len();
            }
            result.push(pairs);
            rest = &after[close + 1..];
        }
        result
    }

    fn local(tag: &str) -> &str {
        let name = tag.split([' ', '/']).next().unwrap_or(tag);
        name.rsplit(':').next().unwrap_or(name)
    }

    fn open_of(xml: &str) -> usize {
        xml.find('>').map_or(0, |index| index + 1)
    }

    fn find_open(xml: &str, block: &str) -> Option<usize> {
        let mut cursor = 0;
        while let Some(index) = xml[cursor..].find('<') {
            let start = cursor + index;
            let end = start + xml[start..].find('>')?;
            let tag = &xml[start + 1..end];
            if !tag.starts_with('/') && local(tag).eq_ignore_ascii_case(block) {
                return Some(start);
            }
            cursor = end + 1;
        }
        None
    }

    fn find_close(xml: &str, block: &str) -> Option<usize> {
        let mut cursor = 0;
        while let Some(index) = xml[cursor..].find("</") {
            let start = cursor + index;
            let end = start + xml[start..].find('>')?;
            let tag = &xml[start + 2..end];
            if local(tag).eq_ignore_ascii_case(block) {
                return Some(start);
            }
            cursor = end + 1;
        }
        None
    }

    /// 返回 block 的原始 XML 片段（含开始标签），用于二次扫描。
    fn raw_blocks(xml: &str, block: &str) -> Vec<String> {
        let mut result = Vec::new();
        let mut rest = xml.to_string();
        while let Some(open) = find_open(&rest, block) {
            let after = &rest[open..];
            let Some(close) = find_close(after, block) else {
                break;
            };
            result.push(after[..close].to_string());
            rest = after[close + 1..].to_string();
        }
        result
    }

    fn first_pairs(xml: &str) -> BTreeMap<String, String> {
        let mut pairs = BTreeMap::new();
        // 跳过容器自身的开始标签，从内容里开始扫。
        let mut cursor = xml.find('>').map_or(0, |index| index + 1);
        while let Some(start) = xml[cursor..].find('<') {
            let start = cursor + start;
            let Some(end) = xml[start..].find('>') else {
                break;
            };
            let end = start + end;
            let tag = &xml[start + 1..end];
            if tag.starts_with('/') || tag.starts_with('?') {
                cursor = end + 1;
                continue;
            }
            let name = local(tag);
            // 遇到第一个音符/控制器块就停，后面交给 blocks()。
            if name.starts_with("note") || name.starts_with("cc") || name.starts_with("mCtrl") {
                break;
            }
            let closing = format!("</{tag}>");
            let Some(stop) = xml[end..].find(&closing) else {
                cursor = end + 1;
                continue;
            };
            let value = &xml[end + 1..end + stop];
            if !value.contains('<') {
                pairs.insert(name.to_string(), value.trim().to_string());
            }
            cursor = end + stop + closing.len();
        }
        pairs
    }

    fn pick(pairs: &BTreeMap<String, String>, keys: &[&str]) -> Option<f64> {
        keys.iter()
            .find_map(|key| pairs.get(*key))
            .and_then(|value| value.trim().parse::<f64>().ok())
    }

    fn pick_text(pairs: &BTreeMap<String, String>, keys: &[&str]) -> Option<String> {
        keys.iter()
            .find_map(|key| pairs.get(*key))
            .map(|value| value.trim().to_string())
    }

    /// 在原始 XML 片段里按局部名找标签，返回 (属性 id, 文本)。
    fn tagged(block: &str, names: &[&str]) -> Option<(Option<String>, String)> {
        let mut cursor = 0;
        while let Some(start) = block[cursor..].find('<') {
            let start = cursor + start;
            let end = start + block[start..].find('>')?;
            let tag = &block[start + 1..end];
            if tag.starts_with('/') || tag.starts_with('?') {
                cursor = end + 1;
                continue;
            }
            if !names.iter().any(|name| local(tag).eq_ignore_ascii_case(name)) {
                cursor = end + 1;
                continue;
            }
            // 结束标签不带属性，`<v id="P">` 对应 `</v>`。
            let closing = format!("</{}>", tag.split([' ', '/']).next().unwrap_or(tag));
            let stop = block[end..].find(&closing)?;
            let value = block[end + 1..end + stop].trim().to_string();
            return Some((attribute(tag, "id"), value));
        }
        None
    }

    fn attribute(tag: &str, name: &str) -> Option<String> {
        let key = format!("{name}=");
        let at = tag.find(&key)? + key.len();
        let rest = tag[at..].trim_start();
        let quote = rest.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let rest = &rest[1..];
        let end = rest.find(quote)?;
        Some(rest[..end].to_string())
    }

    /// VSQX 的 PIT（±8192）与 PBS（半音）控制器，按 part 内的 tick 排好。
    fn pitch_controls(part: &str, tag: &str) -> (Vec<(f64, f64)>, Vec<(f64, f64)>) {
        let mut pit = Vec::new();
        let mut pbs = Vec::new();
        for block in raw_blocks(part, tag) {
            let Some((Some(id), value)) = tagged(&block, &["attr", "v"]) else {
                continue;
            };
            let (Ok(value), Some((_, position))) = (
                value.parse::<f64>(),
                tagged(&block, &["posTick", "t"]),
            ) else {
                continue;
            };
            let Ok(position) = position.parse::<f64>() else {
                continue;
            };
            match id.as_str() {
                "P" | "PIT" => pit.push((position, value)),
                "S" | "PBS" => pbs.push((position, value)),
                _ => {}
            }
        }
        pit.sort_by(|a, b| a.0.total_cmp(&b.0));
        pbs.sort_by(|a, b| a.0.total_cmp(&b.0));
        (pit, pbs)
    }

    /// 把 part 级音高按音符裁成 (相对音符起点的 blick, 绝对音高)。
    fn note_pitch_curve(
        pit: &[(f64, f64)],
        pbs: &[(f64, f64)],
        position: f64,
        duration: f64,
        tone: i32,
        scale: &dyn Fn(f64) -> i64,
    ) -> Option<Vec<(i64, f64)>> {
        let last = pit.last()?;
        let end = position + duration;
        // PIT 是 ±8192 的归一值，乘 PBS 得到半音。
        let semitones = |at: f64, value: f64| -> f64 {
            let range = pbs
                .iter()
                .take_while(|(tick, _)| *tick <= at)
                .last()
                .map_or(2.0, |(_, semitones)| *semitones);
            let ratio = if value < 0.0 {
                value / 8192.0
            } else {
                value / 8191.0
            };
            ratio * range
        };
        let sample = |at: f64| -> f64 {
            if at <= pit[0].0 {
                return pit[0].1;
            }
            if at >= last.0 {
                return last.1;
            }
            for pair in pit.windows(2) {
                let (t1, v1) = pair[0];
                let (t2, v2) = pair[1];
                if at >= t1 && at <= t2 {
                    if t2 <= t1 {
                        return v1;
                    }
                    return v1 + (v2 - v1) * (at - t1) / (t2 - t1);
                }
            }
            last.1
        };
        let mut points = vec![
            (
                0,
                (tone as f64 + semitones(position, sample(position))).clamp(0.0, 127.0),
            ),
            (
                scale(duration),
                (tone as f64 + semitones(end, sample(end))).clamp(0.0, 127.0),
            ),
        ];
        for (tick, value) in pit {
            if *tick > position && *tick < end {
                points.push((
                    scale(tick - position),
                    (tone as f64 + semitones(*tick, *value)).clamp(0.0, 127.0),
                ));
            }
        }
        points.sort_by_key(|(offset, _)| *offset);
        points.dedup_by_key(|(offset, _)| *offset);
        (points.len() >= 2).then_some(points)
    }

    pub fn parse(text: &str) -> Result<MidiFile, String> {
        let v4 = text.contains("vsq4:vsq4") || text.contains("<vsq4");
        let master = blocks(text, "masterTrack")
            .into_iter()
            .next()
            .ok_or("VSQX 解析失败：缺少 masterTrack")?;
        let resolution = pick(&master, &["resolution"])
            .unwrap_or(TICKS_PER_QUARTER as f64)
            .max(1.0) as i64;
        let scale = |tick: f64| tick_to_blick_at(tick.round() as i64, resolution);
        let pre_measure = pick(&master, &["preMeasure"]).unwrap_or(0.0) as i64;

        // 速度：v3 用 <bpm>，v4 用 <v>，两者都是 bpm*100。
        let mut tempos = Vec::new();
        for tempo in blocks(text, "tempo") {
            let position = pick(&tempo, &["posTick", "t"]).unwrap_or(0.0);
            let bpm = pick(&tempo, &["bpm", "v"]).unwrap_or(12000.0) / 100.0;
            if bpm.is_finite() && bpm > 0.0 {
                tempos.push(Tempo {
                    position: scale(position).max(0),
                    bpm: bpm.clamp(1.0, 1000.0),
                    extra: Default::default(),
                });
            }
        }

        let mut meters = Vec::new();
        for sig in blocks(text, "timeSig") {
            let bar = pick(&sig, &["posMes", "m"]).unwrap_or(0.0) as i32;
            let numerator = pick(&sig, &["nume", "nu"]).unwrap_or(4.0).clamp(1.0, 64.0) as u32;
            let denominator = pick(&sig, &["denomi", "de"]).unwrap_or(4.0).clamp(1.0, 64.0) as u32;
            meters.push(Meter {
                index: bar.max(0),
                numerator,
                denominator,
                extra: Default::default(),
            });
        }
        let (first_beats, first_unit) = meters.first().map_or((4_i64, 4_i64), |meter| {
            (meter.numerator as i64, meter.denominator as i64)
        });

        // OpenUtau：partPosTickShift = -preMeasure * resolution * beatPerBar * 4 / beatUnit
        let shift = if pre_measure > 0 {
            -(pre_measure * resolution * first_beats * 4 / first_unit.max(1))
        } else {
            0
        };

        let part_tag = if v4 { "vsPart" } else { "musicalPart" };
        let mut layers = Vec::new();
        for (index, track) in raw_blocks(text, "vsTrack").iter().enumerate() {
            let head = first_pairs(track);
            let name = pick_text(&head, &["vsTrackName", "trackName", "name"])
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| format!("VSQX 轨道 {}", index + 1));
            let mut notes = Vec::new();
            for part in raw_blocks(track, part_tag) {
                let part_head = first_pairs(&part);
                let part_position = pick(&part_head, &["posTick", "t"]).unwrap_or(0.0) + shift as f64;
                let (pit, pbs) = pitch_controls(&part, if v4 { "cc" } else { "mCtrl" });
                for note in blocks(&part, "note") {
                    let position = pick(&note, &["posTick", "t"]).unwrap_or(0.0);
                    let duration = pick(&note, &["durTick", "dur"]).unwrap_or(0.0);
                    let pitch = pick(&note, &["noteNum", "n"]).unwrap_or(60.0);
                    let lyric = pick_text(&note, &["lyric", "y"]).unwrap_or_else(|| "a".into());
                    if duration <= 0.0 || !(0.0..=127.0).contains(&pitch) {
                        continue;
                    }
                    notes.push(FlatNote {
                        start: scale(part_position + position),
                        duration: scale(duration).max(1),
                        pitch: pitch.round() as i32,
                        lyric: if lyric.is_empty() { "a".into() } else { lyric },
                        pitch_curve: note_pitch_curve(
                            &pit,
                            &pbs,
                            position,
                            duration,
                            pitch.round() as i32,
                            &scale,
                        ),
                    });
                }
            }
            notes.sort_by_key(|note| note.start);
            if !notes.is_empty() {
                layers.push(Layer { name, notes });
            }
        }
        if layers.is_empty() {
            return Err("VSQX 里没有找到音符（可能是 VOCALOID6 的 vsqx 变体）".into());
        }
        normalize(&mut layers);
        Ok(empty_file(time_axis(tempos, meters), layers))
    }

    pub fn write(layers: &[Layer], time: &TimeAxis) -> String {
        let mut out = String::new();
        out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        out.push_str("<vsq4:vsq4 xmlns:vsq4=\"http://www.yamaha.co.jp/vocaloid/schema/vsq4/\" version=\"4.0.0.3\">\n");
        out.push_str("  <vsq4:masterTrack>\n    <vsq4:seqName>RynthV</vsq4:seqName>\n");
        out.push_str("    <vsq4:comment></vsq4:comment>\n");
        out.push_str(&format!(
            "    <vsq4:resolution>{TICKS_PER_QUARTER}</vsq4:resolution>\n"
        ));
        out.push_str("    <vsq4:preMeasure>0</vsq4:preMeasure>\n");
        // 拍号按小节位置排，m 是小节序号。
        let mut bar = 0_i64;
        for (index, meter) in time.meter.iter().enumerate() {
            out.push_str(&format!(
                "    <vsq4:timeSig><vsq4:m>{bar}</vsq4:m><vsq4:nu>{}</vsq4:nu><vsq4:de>{}</vsq4:de></vsq4:timeSig>\n",
                meter.numerator, meter.denominator
            ));
            if let Some(next) = time.meter.get(index + 1) {
                bar += (next.index - meter.index) as i64 * meter.numerator as i64 * 4
                    / meter.denominator.max(1) as i64;
            }
        }
        for tempo in &time.tempo {
            out.push_str(&format!(
                "    <vsq4:tempo><vsq4:t>{}</vsq4:t><vsq4:v>{}</vsq4:v></vsq4:tempo>\n",
                blick_to_tick(tempo.position).max(0),
                (tempo.bpm.clamp(1.0, 1000.0) * 100.0).round() as i64
            ));
        }
        out.push_str("  </vsq4:masterTrack>\n");
        for (index, layer) in layers.iter().enumerate() {
            out.push_str("  <vsq4:vsTrack>\n");
            out.push_str(&format!(
                "    <vsq4:tNo>{index}</vsq4:tNo>\n    <vsq4:name>{}</vsq4:name>\n    <vsq4:comment></vsq4:comment>\n",
                escape_xml(&layer.name)
            ));
            let end = layer
                .notes
                .iter()
                .map(|note| blick_to_tick(note.start + note.duration))
                .max()
                .unwrap_or(0);
            out.push_str("    <vsq4:vsPart>\n      <vsq4:t>0</vsq4:t>\n");
            out.push_str(&format!("      <vsq4:playTime>{end}</vsq4:playTime>\n"));
            out.push_str(&format!(
                "      <vsq4:name>{}</vsq4:name>\n      <vsq4:comment></vsq4:comment>\n",
                escape_xml(&layer.name)
            ));
            for note in &layer.notes {
                out.push_str(&format!(
                    "      <vsq4:note><vsq4:t>{}</vsq4:t><vsq4:dur>{}</vsq4:dur><vsq4:n>{}</vsq4:n><vsq4:v>64</vsq4:v><vsq4:y>{}</vsq4:y><vsq4:p></vsq4:p></vsq4:note>\n",
                    blick_to_tick(note.start).max(0),
                    blick_to_tick(note.duration).max(1),
                    note.pitch,
                    escape_xml(&note.lyric)
                ));
            }
            out.push_str("    </vsq4:vsPart>\n  </vsq4:vsTrack>\n");
        }
        out.push_str("</vsq4:vsq4>\n");
        out
    }
}

// ───────────────────────────── MIDI 导出 ─────────────────────────────

mod midi_out {
    use super::*;
    use midly::{
        Format, Header, MetaMessage, MidiMessage, Smf, Timing, TrackEvent, TrackEventKind,
        num::{u4, u7, u15, u28},
    };

    pub fn write(layers: &[Layer], time: &TimeAxis, path: &Path) -> Result<(), String> {
        let ppqn = u15::try_from(TICKS_PER_QUARTER as u16).ok_or("PPQN 无效")?;
        let mut tracks: Vec<Vec<TrackEvent>> = Vec::new();

        let mut conductor = vec![TrackEvent {
            delta: u28::from(0),
            kind: TrackEventKind::Meta(MetaMessage::TrackName(b"RynthV")),
        }];
        for tempo in &time.tempo {
            let micros = (60_000_000.0 / tempo.bpm.clamp(1.0, 1000.0)).round() as u32;
            conductor.push(TrackEvent {
                delta: u28::from(0),
                kind: TrackEventKind::Meta(MetaMessage::Tempo(micros.into())),
            });
        }
        for meter in &time.meter {
            conductor.push(TrackEvent {
                delta: u28::from(0),
                kind: TrackEventKind::Meta(MetaMessage::TimeSignature(
                    meter.numerator as u8,
                    meter.denominator.trailing_zeros() as u8,
                    24,
                    8,
                )),
            });
        }
        conductor.push(TrackEvent {
            delta: u28::from(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });
        tracks.push(conductor);

        // 轨名先收好，后面借用，避免每导一次泄漏一份字符串。
        let names: Vec<String> = layers.iter().map(|layer| layer.name.clone()).collect();
        for (index, layer) in layers.iter().enumerate() {
            let name = &names[index];
            // 歌词用 MIDI 的 Lyric 元事件写在音符同 tick 上，和 OpenUtau 的写法一致。
            enum Event<'a> {
                Lyric(&'a str),
                On(u8, u8),
                Off(u8),
            }
            let mut events: Vec<(u64, u8, Event)> = Vec::new();
            for note in &layer.notes {
                let start = blick_to_tick(note.start).max(0) as u64;
                let end = (start as i64 + blick_to_tick(note.duration).max(1)) as u64;
                let key = note.pitch.clamp(0, 127) as u8;
                events.push((start, 2, Event::On(key, 96)));
                events.push((end, 1, Event::Off(key)));
                if !note.lyric.trim().is_empty() {
                    events.push((start, 0, Event::Lyric(note.lyric.as_str())));
                }
            }
            events.sort_by_key(|event| (event.0, event.1));
            let mut track = vec![TrackEvent {
                delta: u28::from(0),
                kind: TrackEventKind::Meta(MetaMessage::TrackName(name.as_bytes())),
            }];
            let mut cursor = 0_u64;
            for (tick, _, event) in events {
                let delta = (tick.saturating_sub(cursor)) as u32;
                cursor = tick;
                let kind = match event {
                    Event::Lyric(lyric) => {
                        TrackEventKind::Meta(MetaMessage::Lyric(lyric.as_bytes()))
                    }
                    Event::On(key, velocity) => TrackEventKind::Midi {
                        channel: u4::from(0),
                        message: MidiMessage::NoteOn {
                            key: u7::from(key),
                            vel: u7::from(velocity),
                        },
                    },
                    Event::Off(key) => TrackEventKind::Midi {
                        channel: u4::from(0),
                        message: MidiMessage::NoteOn {
                            key: u7::from(key),
                            vel: u7::from(0),
                        },
                    },
                };
                track.push(TrackEvent {
                    delta: u28::from(delta),
                    kind,
                });
            }
            track.push(TrackEvent {
                delta: u28::from(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            });
            tracks.push(track);
        }

        let smf = Smf {
            header: Header::new(Format::Parallel, Timing::Metrical(ppqn)),
            tracks,
        };
        smf.save(path)
            .map_err(|error| format!("无法写入 MIDI：{error}"))
    }
}

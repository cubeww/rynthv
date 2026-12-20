//! 「自动处理 → 从音频提取音符」：运行 openvpi/GAME 的 ONNX 模型
//! （Generative Adaptive MIDI Extractor，v1.0.3，`GAME-1.0.x-{small,medium,large}-onnx.zip`）。
//!
//! 流程图（与上游 `inference/me_infer.py` / `ONNX.md` 一致）：
//! 1. 单声道重采样到模型采样率（配置里通常是 44100 Hz）；
//! 2. 按静音切片（`slicer2.py` 同一套 RMS 规则），过长的片段在低能量处再切开；
//! 3. `encoder.onnx`：波形 → `x_seg` / `x_est` / `maskT`；
//! 4. `segmenter.onnx` 做 D3PM 采样循环（`t = t0 + i·(1-t0)/steps`，每步把上一步的
//!    `boundaries` 回填给 `prev_boundaries`），得到音符边界 `boundaries`；
//! 5. `bd2dur.onnx`：边界 → 逐音符时值 `durations` 与 `maskN`；
//! 6. `estimator.onnx`：`x_est` + 边界 → 是否有声 `presence` 与音高（MIDI 半音，A4=69）；
//! 7. 按上游 `SaveCombinedFileCallback` 的规则拼出音符，按起点排序并把重叠音符
//!    的起点对齐到上一音符的终点。
//!
//! 模型文件不随安装包内置：把解压后的 `GAME-1.0.3-small-onnx` 文件夹放到手机上
//! （默认搜索 `Download` / `MySinger` / `RynthV` 等目录，也可在对话框里指定）。

pub mod ort;
mod slicer;

use ort::{InputTensor, Session, TensorData};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 单个片段的时长上限（秒）。GAME 的注意力随帧数平方增长，30 s 片段在桌面上
/// 也要 1.2 GB 内存，手机上限制在 20 s 左右；更长的片段在能量最低处切开。
pub const MAX_CHUNK_SECONDS: f64 = 20.0;

/// 提取出的一个音符：起止时间相对音频起点（秒），`pitch` 是 MIDI 音高（可带小数）。
#[derive(Clone, Debug, PartialEq)]
pub struct ExtractedNote {
    pub onset: f64,
    pub offset: f64,
    pub pitch: f32,
}

/// 从 `config.json` 读出的模型参数。
#[derive(Clone, Debug)]
pub struct ModelConfig {
    pub samplerate: u32,
    pub timestep: f64,
    /// 语言表，按编号排序（0 表示通用/未指定，不在此表里）。
    pub languages: Vec<(String, i64)>,
    pub loop_supported: bool,
    pub embedding_dim: usize,
}

/// 一套可用的 GAME ONNX 模型目录。
#[derive(Clone, Debug)]
pub struct GameModel {
    pub directory: PathBuf,
    pub config: ModelConfig,
    pub encoder: PathBuf,
    pub segmenter: PathBuf,
    pub estimator: PathBuf,
    pub bd2dur: PathBuf,
}

/// 一次提取的可调参数，默认值与上游 `infer.py extract` 相同。
#[derive(Clone, Debug)]
pub struct ExtractOptions {
    /// 语言编号（`config.json` 的 `languages`；0 = 通用）。
    pub language: i64,
    /// 边界解码阈值（上游 `--seg-threshold`，默认 0.2）。
    pub seg_threshold: f32,
    /// 边界解码半径（秒，上游 `--seg-radius`，默认 0.02）。
    pub seg_radius_seconds: f64,
    /// 音符发声判定阈值（上游 `--est-threshold`，默认 0.2）。
    pub est_threshold: f32,
    /// D3PM 起始 t（上游 `--t0`，默认 0.0）。
    pub t0: f32,
    /// D3PM 步数（上游 `--nsteps`，默认 8）。
    pub steps: usize,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            language: 0,
            seg_threshold: 0.2,
            seg_radius_seconds: 0.02,
            est_threshold: 0.2,
            t0: 0.0,
            steps: 8,
        }
    }
}

#[derive(Deserialize)]
struct RawConfig {
    samplerate: u32,
    timestep: f64,
    #[serde(default)]
    languages: BTreeMap<String, i64>,
    #[serde(default = "default_true", rename = "loop")]
    loop_supported: bool,
    #[serde(default)]
    embedding_dim: usize,
}

fn default_true() -> bool {
    true
}

const MODEL_FILES: [(&str, &str); 4] = [
    ("encoder", "encoder ONNX 模型"),
    ("segmenter", "segmenter ONNX 模型"),
    ("estimator", "estimator ONNX 模型"),
    ("bd2dur", "bd2dur ONNX 模型"),
];

/// 目录里是否有完整的 GAME 模型（`config.json` + 四个必需的 `.onnx`）。
pub fn is_model_directory(dir: &Path) -> bool {
    dir.join("config.json").is_file()
        && MODEL_FILES
            .iter()
            .all(|(name, _)| dir.join(format!("{name}.onnx")).is_file())
}

fn read_config(dir: &Path) -> Result<ModelConfig, String> {
    let path = dir.join("config.json");
    let bytes = std::fs::read(&path)
        .map_err(|error| format!("读不到模型配置 {}：{error}", path.display()))?;
    let raw: RawConfig = serde_json::from_slice(&bytes)
        .map_err(|error| format!("模型配置 {} 格式不对：{error}", path.display()))?;
    if raw.samplerate == 0 || !(raw.timestep.is_finite() && raw.timestep > 0.0) {
        return Err("模型配置里的采样率或时间步长无效".into());
    }
    let mut languages: Vec<(String, i64)> = raw.languages.into_iter().collect();
    languages.sort_by_key(|(_, id)| *id);
    Ok(ModelConfig {
        samplerate: raw.samplerate,
        timestep: raw.timestep,
        languages,
        loop_supported: raw.loop_supported,
        embedding_dim: raw.embedding_dim,
    })
}

/// 读取并校验一套模型目录。
pub fn load_model(dir: &Path) -> Result<GameModel, String> {
    for (name, label) in MODEL_FILES {
        let path = dir.join(format!("{name}.onnx"));
        if !path.is_file() {
            return Err(format!("模型目录缺少 {name}.onnx（{label}）：{}", dir.display()));
        }
    }
    let config = read_config(dir)?;
    Ok(GameModel {
        directory: dir.to_path_buf(),
        encoder: dir.join("encoder.onnx"),
        segmenter: dir.join("segmenter.onnx"),
        estimator: dir.join("estimator.onnx"),
        bd2dur: dir.join("bd2dur.onnx"),
        config,
    })
}

// ---------------------------------------------------------------- 设置与搜索

#[derive(Default, Serialize, Deserialize)]
struct GameSettings {
    #[serde(default)]
    model_dir: Option<PathBuf>,
}

fn settings_path() -> Option<PathBuf> {
    crate::platform::config_directory()
        .ok()
        .map(|dir| dir.join("game.json"))
}

fn read_settings() -> GameSettings {
    settings_path()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// 用户在对话框里指定过的模型目录（还没解析到具体模型子目录）。
pub fn stored_model_dir() -> Option<PathBuf> {
    read_settings().model_dir
}

/// 记住模型目录（写配置目录 `game.json`）。
pub fn store_model_dir(dir: &Path) -> Result<(), String> {
    let path = settings_path().ok_or("找不到配置目录")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建配置目录 {}：{error}", parent.display()))?;
    }
    let settings = GameSettings {
        model_dir: Some(crate::platform::absolute(dir)),
    };
    let bytes = serde_json::to_vec_pretty(&settings).map_err(|error| error.to_string())?;
    std::fs::write(&path, bytes).map_err(|error| format!("无法保存 {}：{error}", path.display()))
}

fn model_rank(path: &Path) -> u8 {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if name.contains("small") {
        0
    } else if name.contains("medium") {
        1
    } else if name.contains("large") {
        2
    } else {
        1
    }
}

/// 在 `dir` 本身或其子目录（最多两层）里找一套 GAME 模型；有多套时优先 small。
pub fn resolve_model_directory(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let mut found = Vec::new();
    if is_model_directory(dir) {
        found.push(dir.to_path_buf());
    } else {
        let mut level1 = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let child = entry.path();
                if child.is_dir() {
                    if is_model_directory(&child) {
                        found.push(child.clone());
                    } else {
                        level1.push(child);
                    }
                }
            }
        }
        if found.is_empty() {
            for child in level1 {
                if let Ok(entries) = std::fs::read_dir(&child) {
                    for entry in entries.flatten() {
                        let grandchild = entry.path();
                        if grandchild.is_dir() && is_model_directory(&grandchild) {
                            found.push(grandchild);
                        }
                    }
                }
            }
        }
    }
    found.sort_by(|left, right| {
        model_rank(left)
            .cmp(&model_rank(right))
            .then_with(|| left.cmp(right))
    });
    found.into_iter().next()
}

fn model_candidates() -> Vec<PathBuf> {
    let mut list: Vec<PathBuf> = Vec::new();
    if let Some(dir) = stored_model_dir() {
        list.push(dir);
    }
    if let Ok(config) = crate::platform::config_directory() {
        list.push(config.join("GAME"));
        list.push(config.join("models").join("game"));
        list.push(config.clone());
    }
    let shared = crate::platform::shared_storage_root();
    list.push(shared.join("RynthV").join("GAME"));
    list.push(shared.join("RynthV"));
    list.push(shared.join("Download").join("GAME"));
    list.push(shared.join("Download"));
    list.push(shared.join("MySinger"));
    for extra in ["/sdcard/Download", "/sdcard/MySinger"] {
        list.push(PathBuf::from(extra));
    }
    list.dedup();
    list
}

/// 按「设置过的目录 → RynthV/GAME → Download → MySinger」顺序找一套模型。
pub fn locate_model_directory() -> Option<PathBuf> {
    for candidate in model_candidates() {
        if let Some(found) = resolve_model_directory(&candidate) {
            return Some(found);
        }
    }
    None
}

// ---------------------------------------------------------------- 推理主流程

fn check_inputs(session: &Session, expected: &[&str]) -> Result<(), String> {
    for name in expected {
        if !session.inputs.iter().any(|have| have == name) {
            return Err(format!(
                "ONNX 模型缺少输入 {name}（现有输入：{}）",
                session.inputs.join("、")
            ));
        }
    }
    Ok(())
}

fn resample_mono(samples: &[f32], from: u32, to: u32) -> Result<Vec<f32>, String> {
    if from == to {
        return Ok(samples.to_vec());
    }
    use crate::synthesis::audio::{ChannelLayout, RenderedAudio, conversion};
    let cleaned: Vec<f32> = samples
        .iter()
        .map(|value| if value.is_finite() { *value } else { 0.0 })
        .collect();
    let source = RenderedAudio::new(from, 0.0, ChannelLayout::Mono, cleaned)
        .map_err(|error| format!("音频数据无效：{error}"))?;
    let converted = conversion::convert(&source, to, ChannelLayout::Mono)
        .map_err(|error| format!("重采样失败：{error}"))?;
    Ok(converted.samples().to_vec())
}

/// 从单声道音频提取音符。`progress` 会收到给人看的中文阶段描述。
pub fn extract_notes(
    samples: &[f32],
    sample_rate: u32,
    model: &GameModel,
    options: &ExtractOptions,
    progress: &mut dyn FnMut(&str),
) -> Result<Vec<ExtractedNote>, String> {
    if samples.is_empty() {
        return Err("音频为空".into());
    }
    let sr = model.config.samplerate;
    if sample_rate != sr {
        progress(&format!("正在把音频重采样到 {sr} Hz…"));
    }
    let audio = resample_mono(samples, sample_rate, sr)?;
    if audio.is_empty() {
        return Err("音频为空".into());
    }
    let slicer = slicer::Slicer::for_extract(sr as usize);
    let chunks = slicer.split_with_limit(&audio, MAX_CHUNK_SECONDS);
    if chunks.is_empty() {
        return Err("音频里没有可分析的片段".into());
    }
    progress(&format!("正在加载 GAME 模型（{})…", model.directory.display()));
    let runtime = ort::Ort::load()?;
    let threads = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(2)
        .clamp(1, 4) as i32;
    let encoder = runtime.create_session(&model.encoder, threads)?;
    check_inputs(&encoder, &["waveform", "duration"])?;
    let segmenter = runtime.create_session(&model.segmenter, threads)?;
    check_inputs(
        &segmenter,
        &[
            "x_seg",
            "language",
            "known_boundaries",
            "prev_boundaries",
            "t",
            "maskT",
            "threshold",
            "radius",
        ],
    )?;
    let estimator = runtime.create_session(&model.estimator, threads)?;
    check_inputs(
        &estimator,
        &["x_est", "boundaries", "maskT", "maskN", "threshold"],
    )?;
    let bd2dur = runtime.create_session(&model.bd2dur, threads)?;
    check_inputs(&bd2dur, &["boundaries", "maskT"])?;

    let timestep = model.config.timestep;
    let radius = (options.seg_radius_seconds / timestep).round().max(0.0) as i64;
    let steps = options.steps.max(1);
    let mut times: Vec<f32> = Vec::with_capacity(steps);
    for index in 0..steps {
        let t = f64::from(options.t0)
            + (1.0 - f64::from(options.t0)) * index as f64 / steps as f64;
        times.push(t as f32);
    }
    let language: [i64; 1] = [options.language];
    let threshold = [options.seg_threshold];
    let radius_scalar = [radius];
    let est_threshold = [options.est_threshold];

    let mut collected: Vec<ExtractedNote> = Vec::new();
    let total = chunks.len();
    for (index, chunk) in chunks.iter().enumerate() {
        progress(&format!(
            "正在分析第 {}/{} 段（{:.1}–{:.1} 秒）…",
            index + 1,
            total,
            chunk.offset,
            chunk.end as f64 / sr as f64
        ));
        let waveform = &audio[chunk.begin.min(audio.len())..chunk.end.min(audio.len())];
        if waveform.is_empty() {
            continue;
        }
        let length = waveform.len() as f64 / sr as f64;
        let duration = [length as f32];
        let encoder_outputs = encoder.run(
            &[
                InputTensor {
                    name: "waveform",
                    dims: &[1, waveform.len() as i64],
                    data: TensorData::F32(waveform),
                },
                InputTensor {
                    name: "duration",
                    dims: &[1],
                    data: TensorData::F32(&duration),
                },
            ],
            &["x_seg", "x_est", "maskT"],
        )?;
        if encoder_outputs.len() != 3 {
            return Err("encoder 输出数量不对".into());
        }
        let x_seg = &encoder_outputs[0];
        let x_est = &encoder_outputs[1];
        let mask_t = &encoder_outputs[2];
        if x_seg.dims.len() != 3 || x_seg.dims[0] != 1 {
            return Err(format!("encoder 输出 x_seg 形状异常：{:?}", x_seg.dims));
        }
        let frames = x_seg.dims[1] as usize;
        let features = x_seg.dims[2] as usize;
        let x_seg_values = x_seg.as_f32()?;
        let x_est_values = x_est.as_f32()?;
        let mask_values = mask_t.as_bool()?;
        if mask_values.len() != frames || x_est_values.len() != frames * features {
            return Err("encoder 输出尺寸不一致".into());
        }
        let mask_dims: [i64; 2] = [1, frames as i64];
        // 整段只有一个「已知区间」，format_boundaries 给出的边界全为 false
        // （末位哨兵 -1 不会命中任何帧）。
        let known = vec![0u8; frames];
        let mut boundaries = known.clone();
        let t_dims = [1i64];
        for &t in &times {
            let t_values = [t];
            let outputs = segmenter.run(
                &[
                    InputTensor {
                        name: "x_seg",
                        dims: &[1, frames as i64, features as i64],
                        data: TensorData::F32(x_seg_values),
                    },
                    InputTensor {
                        name: "language",
                        dims: &[1],
                        data: TensorData::I64(&language),
                    },
                    InputTensor {
                        name: "known_boundaries",
                        dims: &mask_dims,
                        data: TensorData::Bool(&known),
                    },
                    InputTensor {
                        name: "prev_boundaries",
                        dims: &mask_dims,
                        data: TensorData::Bool(&boundaries),
                    },
                    InputTensor {
                        name: "t",
                        dims: &t_dims,
                        data: TensorData::F32(&t_values),
                    },
                    InputTensor {
                        name: "maskT",
                        dims: &mask_dims,
                        data: TensorData::Bool(mask_values),
                    },
                    InputTensor {
                        name: "threshold",
                        dims: &[],
                        data: TensorData::F32(&threshold),
                    },
                    InputTensor {
                        name: "radius",
                        dims: &[],
                        data: TensorData::I64(&radius_scalar),
                    },
                ],
                &["boundaries"],
            )?;
            let next = outputs[0].as_bool()?;
            if next.len() != frames {
                return Err("segmenter 输出长度不对".into());
            }
            boundaries = next.to_vec();
        }
        let converted = bd2dur.run(
            &[
                InputTensor {
                    name: "boundaries",
                    dims: &mask_dims,
                    data: TensorData::Bool(&boundaries),
                },
                InputTensor {
                    name: "maskT",
                    dims: &mask_dims,
                    data: TensorData::Bool(mask_values),
                },
            ],
            &["durations", "maskN"],
        )?;
        if converted.len() != 2 {
            return Err("bd2dur 输出数量不对".into());
        }
        let durations = converted[0].as_f32()?;
        let mask_n = converted[1].as_bool()?;
        if durations.is_empty() || mask_n.len() != durations.len() {
            continue;
        }
        let estimate = estimator.run(
            &[
                InputTensor {
                    name: "x_est",
                    dims: &[1, frames as i64, features as i64],
                    data: TensorData::F32(x_est_values),
                },
                InputTensor {
                    name: "boundaries",
                    dims: &mask_dims,
                    data: TensorData::Bool(&boundaries),
                },
                InputTensor {
                    name: "maskT",
                    dims: &mask_dims,
                    data: TensorData::Bool(mask_values),
                },
                InputTensor {
                    name: "maskN",
                    dims: &[1, durations.len() as i64],
                    data: TensorData::Bool(mask_n),
                },
                InputTensor {
                    name: "threshold",
                    dims: &[],
                    data: TensorData::F32(&est_threshold),
                },
            ],
            &["presence", "scores"],
        )?;
        if estimate.len() != 2 {
            return Err("estimator 输出数量不对".into());
        }
        let presence = estimate[0].as_bool()?;
        let scores = estimate[1].as_f32()?;
        if presence.len() != durations.len() || scores.len() != durations.len() {
            return Err("estimator 输出长度不对".into());
        }
        let mut cumulative = 0.0f64;
        for slot in 0..durations.len() {
            let next = cumulative + f64::from(durations[slot]);
            let onset = cumulative.min(length) + chunk.offset;
            let offset = next.min(length) + chunk.offset;
            cumulative = next;
            if offset - onset <= 0.0 {
                continue;
            }
            if presence[slot] == 0 {
                continue;
            }
            if !scores[slot].is_finite() {
                continue;
            }
            collected.push(ExtractedNote {
                onset,
                offset,
                pitch: scores[slot],
            });
        }
        progress(&format!(
            "第 {}/{} 段完成，累计 {} 个音符",
            index + 1,
            total,
            collected.len()
        ));
    }

    // 与上游 SaveCombinedFileCallback 相同的收尾：按 (onset, offset, pitch)
    // 排序，重叠音符的起点推到上一音符终点，推没了就丢弃。
    collected.sort_by(|left, right| {
        left.onset
            .total_cmp(&right.onset)
            .then(left.offset.total_cmp(&right.offset))
            .then(left.pitch.total_cmp(&right.pitch))
    });
    let mut notes: Vec<ExtractedNote> = Vec::with_capacity(collected.len());
    let mut last = 0.0f64;
    for mut note in collected {
        note.onset = note.onset.max(last);
        note.offset = note.offset.max(note.onset);
        if note.offset <= note.onset {
            continue;
        }
        last = note.offset;
        notes.push(note);
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slicer_keeps_short_audio_whole() {
        let slicer = slicer::Slicer::for_extract(44_100);
        let audio = vec![0.25f32; 44_100 / 2];
        let chunks = slicer.split_with_limit(&audio, MAX_CHUNK_SECONDS);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].begin, 0);
        assert_eq!(chunks[0].end, audio.len());
    }

    #[test]
    fn slicer_splits_at_silence_and_caps_long_chunks() {
        let slicer = slicer::Slicer::for_extract(44_100);
        // 1.5 s 正弦 + 0.5 s 静音 + 1.5 s 正弦：中间静音应被切开。
        let mut audio = Vec::new();
        for _ in 0..2 {
            for i in 0..(44_100 * 3 / 2) {
                let t = i as f32 / 44_100.0;
                audio.push((std::f32::consts::TAU * 440.0 * t).sin() * 0.3);
            }
            if audio.len() < 44_100 * 4 {
                audio.extend(std::iter::repeat_n(0.0f32, 44_100 / 2));
            }
        }
        let chunks = slicer.split_with_limit(&audio, MAX_CHUNK_SECONDS);
        assert!(chunks.len() >= 2, "chunks: {}", chunks.len());
        // 30 s 连续信号按上限切开，每段不超过上限且不丢总长度。
        let long = vec![0.2f32; 44_100 * 30];
        let pieces = slicer.split_with_limit(&long, MAX_CHUNK_SECONDS);
        assert!(pieces.len() >= 2);
        let total: usize = pieces.iter().map(|c| c.end - c.begin).sum();
        assert_eq!(total, long.len());
        for piece in &pieces {
            let seconds = (piece.end - piece.begin) as f64 / 44_100.0;
            assert!(seconds <= MAX_CHUNK_SECONDS + 1e-6, "piece {seconds}s");
        }
    }

    /// 需要外部夹具（默认跳过）：设置 `GAME_TEST_FIXTURE_DIR=/tmp/gametest` 与
    /// `RYNTHV_ORT_LIB=<libonnxruntime.so>` 后运行
    /// `cargo test --offline --lib game::tests::extract_matches_reference -- --nocapture`。
    /// 夹具里的 `model_det` 是把 segmenter 里的 RandomUniformLike 换成常量 0.5 的
    /// 确定性模型，`det_expected.txt` 是 Python onnxruntime 在同一模型上的结果。
    #[test]
    fn extract_matches_reference_when_fixtures_present() {
        let Ok(fixture) = std::env::var("GAME_TEST_FIXTURE_DIR") else {
            return;
        };
        let fixture = PathBuf::from(fixture);
        let model_dir = fixture.join("model_det");
        let model = load_model(&model_dir).expect("加载确定性模型");
        let bytes = std::fs::read(fixture.join("melody.f32")).expect("读取 melody.f32");
        assert!(bytes.len() % 4 == 0);
        let samples: Vec<f32> = bytes
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect();
        let expected_text =
            std::fs::read_to_string(fixture.join("det_expected.txt")).expect("读取期望结果");
        let expected: Vec<ExtractedNote> = expected_text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let mut parts = line.split('\t');
                ExtractedNote {
                    onset: parts.next().unwrap().parse().unwrap(),
                    offset: parts.next().unwrap().parse().unwrap(),
                    pitch: parts.next().unwrap().parse().unwrap(),
                }
            })
            .collect();
        let mut messages = Vec::new();
        let notes = extract_notes(
            &samples,
            model.config.samplerate,
            &model,
            &ExtractOptions::default(),
            &mut |message| messages.push(message.to_owned()),
        )
        .expect("推理成功");
        for (index, (got, want)) in notes.iter().zip(&expected).enumerate() {
            assert!(
                (got.onset - want.onset).abs() < 0.011
                    && (got.offset - want.offset).abs() < 0.011
                    && (got.pitch - want.pitch).abs() < 0.05,
                "第 {index} 个音符不一致：rust={got:?} python={want:?}"
            );
        }
        assert_eq!(notes.len(), expected.len(), "音符数量不一致：{notes:?}");
        println!("Rust 提取 {} 个音符，与 Python 参考逐一致；日志：{messages:?}", notes.len());
    }

    /// 真实（未改）small 模型上的端到端冒烟：应能提取出旋律的主要音高。
    #[test]
    fn extract_real_model_smoke_when_fixtures_present() {
        let Ok(fixture) = std::env::var("GAME_TEST_FIXTURE_DIR") else {
            return;
        };
        let fixture = PathBuf::from(fixture);
        let model_dir = std::env::var("GAME_TEST_REAL_MODEL")
            .map(PathBuf::from)
            .unwrap_or_else(|_| fixture.join("model_real"));
        if !is_model_directory(&model_dir) {
            return;
        }
        let model = load_model(&model_dir).expect("加载真实模型");
        let bytes = std::fs::read(fixture.join("melody.f32")).expect("读取 melody.f32");
        let samples: Vec<f32> = bytes
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
            .collect();
        let notes = extract_notes(
            &samples,
            model.config.samplerate,
            &model,
            &ExtractOptions::default(),
            &mut |_| {},
        )
        .expect("推理成功");
        let melody = [60, 62, 64, 65, 67, 65, 64, 60, 57, 60];
        for pitch in melody {
            assert!(
                notes
                    .iter()
                    .any(|note| (note.pitch - pitch as f32).abs() < 0.4),
                "缺少音高 {pitch}：{notes:?}"
            );
        }
        println!("真实 small 模型提取 {} 个音符", notes.len());
    }
}

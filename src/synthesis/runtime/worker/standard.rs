//! 标准版（R2 单元拼接）声库的合成线程。
//!
//! 标准版没有神经网络节点：一个乐句由声库里的存储单元整句拼出来，
//! 所以这里不做渐进式推进，一次算完整句、一次性发布。
use super::{
    Command, Event,
    state::WorkState,
};
use crate::synthesis::{
    engine::standard_r2,
    execution,
    render_cache::Completion,
    runtime::{VoiceState, control::Control, events::Events},
    voice::VoiceInventory,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

pub(super) fn run(
    path: PathBuf,
    dictionaries: PathBuf,
    commands: Receiver<Command>,
    events: Events,
    alive: Arc<AtomicBool>,
    control: Arc<Control>,
) {
    if !alive.load(Ordering::Acquire) {
        return;
    }
    let started = Instant::now();
    // 标准版声库是单个 voice.nofs 容器，通用的 bundle 清单解析读不了它；
    // 这里按配置块直接补一份清单，界面才会显示「已加载」并发起渲染计划。
    let info = crate::synthesis::voice::standard::identify(&path);
    let inventory = match &info {
        Some(info) => VoiceInventory::standard(
            &info.path,
            &info.name,
            &info.version,
            &info.vendor,
            &info.language,
        ),
        None => {
            match VoiceInventory::load(&path) {
                Ok(inventory) => inventory,
                Err(error) => {
                    note(&format!("标准版声库清单读取失败：{error}"));
                    let _ = events.send(Event::Voice {
                        state: VoiceState::Failed(format!("标准版声库读取失败：{error}")),
                        elapsed: started.elapsed(),
                    });
                    return;
                }
            }
        }
    };
    if events
        .send(Event::Voice {
            state: VoiceState::Loaded(Box::new(inventory)),
            elapsed: started.elapsed(),
        })
        .is_err()
    {
        return;
    }
    if !alive.load(Ordering::Acquire) {
        return;
    }
    // 词典目录优先用标准版资源目录（存放 mandarin-* 词典与音素表的地方），
    // 用户配置的 clf-data 目录作为兜底。
    let language = info
        .as_ref()
        .map(|info| info.language.clone())
        .unwrap_or_default();
    let located = crate::synthesis::voice::standard::locate_resources(&language);
    let classifier = match (&located.directory, located.missing.is_empty()) {
        (Some(directory), true) => directory.clone(),
        _ => dictionaries.clone(),
    };
    note(&format!(
        "标准版引擎：整句单元拼接模式 · 语言 {language} · 词典 {}",
        classifier.display()
    ));
    let _ = events.send(Event::Ready);
    let mut renderer: Option<standard_r2::Renderer> = None;
    let mut state = WorkState::new();
    while alive.load(Ordering::Acquire) {
        state.drain(&commands);
        state.cache.reuse_queued();
        state.publish(&events);
        let Some((owner, _target)) = state.next_work() else {
            match commands.recv_timeout(Duration::from_millis(100)) {
                Ok(command) => state.apply(command),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            continue;
        };
        let Some(job) = state.cache.take_owner(owner) else {
            continue;
        };
        let _active = control.register(&job, state.reset_generation);
        note(&format!(
            "标准版开始合成：{} 个音符",
            job.request.input.notes.len()
        ));
        crate::diagnostics::note_memory("标准版合成前");
        let started = Instant::now();
        let cancel = job.cancel_flag();
        let result = execution::scope(job.cancellation(), || {
            let renderer = match renderer.as_mut() {
                Some(renderer) => renderer,
                None => {
                    let opened = standard_r2::open(
                        &path,
                        &classifier,
                        &classifier.join("f0.dnni"),
                    )?;
                    renderer.insert(opened)
                }
            };
            let rendered = standard_r2::render(renderer, &job.request.input, &cancel)?;
            if !rendered.failures.is_empty() {
                note(&format!(
                    "标准版：{} 个音符没有单元可用，已跳过",
                    rendered.failures.len()
                ));
            }
            standard_r2::to_clip(rendered)
        });
        crate::diagnostics::note_memory("标准版合成后");
        note(&format!(
            "标准版合成耗时 {:.2} 秒",
            started.elapsed().as_secs_f64()
        ));
        state.drain(&commands);
        if job.is_cancelled() {
            continue;
        }
        match result {
            Ok(clip) => {
                note_render(&clip.audio);
                if let Completion::Failed(error) = state.cache.finish(&job, Ok(Arc::new(clip))) {
                    let _ = events.send(Event::Error {
                        revision: Some(state.revision),
                        error: format!("音符组合成失败：{error}"),
                    });
                }
            }
            Err(error) => {
                let message = error.to_string();
                note(&format!("标准版合成失败：{message}"));
                if let Completion::Failed(error) = state.cache.finish(&job, Err(message)) {
                    let _ = events.send(Event::Error {
                        revision: Some(state.revision),
                        error: format!("音符组合成失败：{error}"),
                    });
                }
            }
        }
        state.publish(&events);
    }
}

fn note_render(audio: &crate::synthesis::audio::RenderedAudio) {
    let samples = audio.samples();
    if samples.is_empty() {
        note("标准版合成：空音频");
        return;
    }
    let mut peak = 0.0f32;
    for &sample in samples {
        peak = peak.max(sample.abs());
    }
    let count = samples.len() as f64;
    let rms = (samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / count).sqrt();
    note(&format!(
        "标准版合成：{:.3} 秒 · {} Hz · 峰值 {:.3} · 均方根 {:.4}",
        audio.duration_seconds(),
        audio.sample_rate(),
        peak,
        rms,
    ));
}

fn note(message: &str) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message.to_owned());
    #[cfg(not(target_os = "android"))]
    eprintln!("{message}");
}

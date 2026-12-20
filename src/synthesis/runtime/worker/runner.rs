use super::{
    Command, Event,
    state::{Session, WorkState},
};
use crate::synthesis::{
    engine::{self, RenderStage, progressive},
    execution,
    plan::OwnerId,
    render_cache::{Completion, RenderJob},
    rendered::RenderedClip,
    runtime::{VoiceState, control::Control, events::Events},
    score::{self, LyricFrontend},
    voice::{self, PreparedVoice, VoiceError, VoiceInventory},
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
    // 标准版（R2 单元拼接）声库没有神经网络节点，走整句拼接的独立路径。
    if crate::synthesis::r2_std::StdBank::open(&path).is_ok() {
        super::standard::run(path, dictionaries, commands, events, alive, control);
        return;
    }
    let loading_checkpoint = || {
        if alive.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(VoiceError::new("Voice loading cancelled"))
        }
    };
    let started = Instant::now();
    let loaded = VoiceInventory::load(&path).and_then(|inventory| {
        loading_checkpoint()?;
        let prepared = inventory.prepare()?;
        loading_checkpoint()?;
        let (name, version) = inventory
            .configuration
            .as_ref()
            .map(|config| (config.name.clone(), config.version.clone()))
            .ok_or_else(|| VoiceError::new("声库缺少合成配置。"))?;
        Ok((inventory, prepared, name, version))
    });
    if !alive.load(Ordering::Acquire) {
        return;
    }
    if loaded.is_ok() {
        crate::diagnostics::note_memory("声库加载完成");
    }
    let (inventory, voice, name, version) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            let _ = events.send(Event::Voice {
                state: VoiceState::Failed(error.to_string()),
                elapsed: started.elapsed(),
            });
            return;
        }
    };
    let database_id = inventory.database_id.clone();
    let frontend = inventory
        .configuration
        .as_ref()
        .ok_or_else(|| VoiceError::new("声库缺少语言配置"))
        .and_then(|config| {
            LyricFrontend::new(
                &dictionaries,
                &config.default_language,
                &config.supported_languages,
            )
        });
    if events
        .send(Event::Voice {
            state: VoiceState::Loaded(Box::new(inventory)),
            elapsed: started.elapsed(),
        })
        .is_err()
        || !alive.load(Ordering::Acquire)
    {
        return;
    }
    let mut context_required = false;
    let context = frontend.and_then(|lexicon| {
        loading_checkpoint()?;
        let identity = if voice.family.requires_identity() {
            match voice::session_identity::saved_identity(&name, voice.family.model_version()) {
                Ok(identity) => {
                    crate::android_entry::log(format!(
                        "声库 {name} 使用模型上下文 identity = {identity}"
                    ));
                    Some(identity)
                }
                #[cfg(target_os = "android")]
                Err(error) => {
                    // 安卓拿不到原版 Windows 的会话身份：先用全零条件把声库跑起来，
                    // 音色与原版会有差别，但至少能唱；上下文随时可以在卡片菜单里补。
                    let _ = &mut context_required;
                    crate::android_entry::log(format!(
                        "声库 {name} 暂无模型上下文（{error}），本次用全零条件合成"
                    ));
                    Some(0)
                }
                #[cfg(not(target_os = "android"))]
                Err(error) => {
                    context_required = true;
                    Err(error)?
                }
            }
        } else {
            None
        };
        loading_checkpoint()?;
        let network = progressive::Network::prepare(&voice)?;
        Ok((lexicon, identity, network))
    });
    if !alive.load(Ordering::Acquire) {
        return;
    }
    let (lexicon, identity, network) = match context {
        Ok(context) => context,
        Err(error) => {
            let error = format!("合成环境准备失败：{error}");
            let event = if context_required {
                Event::ContextRequired { error }
            } else {
                Event::Error {
                    revision: None,
                    error,
                }
            };
            let _ = events.send(event);
            return;
        }
    };
    let _ = events.send(Event::Ready);
    let mut state = WorkState::new();
    while alive.load(Ordering::Acquire) {
        state.drain(&commands);
        state.cache.reuse_queued();
        state.publish(&events);
        let Some((owner, target)) = state.next_work() else {
            match commands.recv_timeout(Duration::from_millis(100)) {
                Ok(command) => state.apply(command),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            continue;
        };
        if !state.sessions.contains_key(&owner) {
            if let Some(job) = state.cache.take_owner(owner) {
                let _active = control.register(&job, state.reset_generation);
                crate::diagnostics::note(&format!(
                    "开始准备乐句：{} 个音符",
                    job.request.input.notes.len()
                ));
                crate::diagnostics::note_memory("准备乐句前");
                let result = execution::scope(job.cancellation(), || {
                    execution::checkpoint()?;
                    score::validate_voice(&job.request.input, &name, &version, &database_id)?;
                    progressive::prepare(
                        &voice,
                        identity,
                        &job.request.input,
                        &lexicon,
                        job.base.as_deref(),
                        |stage| checkpoint(&mut state, &commands, &events, owner, stage),
                    )
                });
                state.drain(&commands);
                if !job.is_cancelled() {
                    match result {
                        Ok(prepared) => {
                            crate::diagnostics::note_memory("乐句准备完成");
                            match Session::new(job.clone(), prepared, state.seek_generation) {
                                Ok(session) => {
                                    state.sessions.insert(owner, session);
                                    if let Err(error) = state.publish_prepared(owner, &events) {
                                        state.sessions.remove(&owner);
                                        finish_error(&mut state, &events, &job, error);
                                    }
                                }
                                Err(error) => {
                                    finish_error(&mut state, &events, &job, error.to_string())
                                }
                            }
                        }
                        Err(error) => finish_error(&mut state, &events, &job, error.to_string()),
                    }
                }
            }
        } else {
            advance(
                &mut state, &network, &voice, &commands, &events, &control, owner, target,
            );
        }
        state.publish(&events);
    }
}

#[allow(clippy::too_many_arguments)]
fn advance<'network, 'tree>(
    state: &mut WorkState<'network, 'tree>,
    network: &'network progressive::Network<'tree>,
    voice: &'tree PreparedVoice,
    commands: &Receiver<Command>,
    events: &Events,
    control: &Control,
    owner: OwnerId,
    target: f64,
) {
    let Some(mut session) = state.sessions.remove(&owner) else {
        return;
    };
    let _active = control.register(&session.job, state.reset_generation);
    let started = std::time::Instant::now();
    let result = execution::scope(session.job.cancellation(), || {
        execution::checkpoint()?;
        if session.seek_generation != state.seek_generation {
            session.seek_generation = state.seek_generation;
            if session.prepared.needs_audio(target) {
                session.cursor = None;
            }
        }
        if session.prepared.needs_audio(target)
            && session
                .cursor
                .as_ref()
                .is_some_and(|cursor| !cursor.covers_demand(target))
        {
            // The playhead can reach another gap while a background cursor
            // is closing an earlier one. Retarget that gap without throwing
            // away acoustic preparation or already published PCM.
            session.cursor = None;
        }
        if session
            .cursor
            .as_ref()
            .is_some_and(|cursor| cursor.is_finished())
        {
            session.cursor = None;
        }
        if session.cursor.is_none() {
            session.cursor = session.prepared.start(network, voice, target)?;
        }
        match session.cursor.as_mut() {
            Some(cursor) => session.prepared.advance(cursor, 128, |stage| {
                checkpoint(state, commands, events, owner, stage)
            }),
            None if session.prepared.is_complete() => Ok(Vec::new()),
            None => Err(VoiceError::new("未完成的音符组没有可执行的音频区间")),
        }
    });
    // Numerical cancellation can race the last kernel. A superseding plan must
    // be consumed before a chunk reaches the source for this project revision.
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    if elapsed >= 400.0 {
        crate::diagnostics::note(&format!("渲染：本次推进耗时 {elapsed:.0} ms"));
    }
    state.drain(commands);
    if session.job.is_cancelled() {
        return;
    }
    match result {
        Ok(chunks) => {
            if let Err(error) = state.publish_chunks(&mut session, chunks, events) {
                finish_error(state, events, &session.job, error);
            } else if session.prepared.is_complete()
                && session
                    .cursor
                    .as_ref()
                    .is_none_or(|cursor| cursor.is_finished())
            {
                finish(state, events, &session.job, session.prepared.finish());
            } else {
                state.sessions.insert(owner, session);
            }
        }
        Err(error) => finish_error(state, events, &session.job, error.to_string()),
    }
}

fn checkpoint(
    state: &mut WorkState<'_, '_>,
    commands: &Receiver<Command>,
    events: &Events,
    owner: OwnerId,
    stage: RenderStage,
) -> voice::Result<()> {
    state.drain(commands);
    execution::checkpoint()?;
    let _ = events.send(Event::Progress {
        revision: state.revision,
        owner,
        stage: stage.label().into(),
    });
    Ok(())
}

fn finish(
    state: &mut WorkState<'_, '_>,
    events: &Events,
    job: &RenderJob,
    result: voice::Result<engine::RenderResult>,
) {
    let rendered = result
        .map(|result| {
            note_render(&result.audio);
            note_stages(&result.timings);
            Arc::new(RenderedClip {
                audio: Arc::new(result.audio),
                visuals: Arc::new(result.visuals),
                state: result.state.map(Arc::new),
            })
        })
        .map_err(|error| {
            note_failure(&error.to_string());
            error.to_string()
        });
    if let Completion::Failed(error) = state.cache.finish(job, rendered) {
        let _ = events.send(Event::Error {
            revision: Some(state.revision),
            error: format!("音符组合成失败：{error}"),
        });
    }
}

/// 渲染统计写日志：音量太小、削顶、直流偏高、采样率不对这类「声音不对」的
/// 问题只看日志就能分辨，不用每次都靠耳朵猜。
fn note_render(audio: &crate::synthesis::audio::RenderedAudio) {
    let samples = audio.samples();
    if samples.is_empty() {
        note(&format!("合成：0 帧（空音频），采样率 {} Hz", audio.sample_rate()));
        return;
    }
    let mut peak = 0.0f32;
    let mut sum = 0.0f64;
    let mut clipped = 0usize;
    let mut silent = 0usize;
    for &sample in samples {
        peak = peak.max(sample.abs());
        sum += f64::from(sample);
        if sample.abs() >= 0.999 {
            clipped += 1;
        }
        if sample.abs() < 1.0e-5 {
            silent += 1;
        }
    }
    let count = samples.len() as f64;
    let rms = (samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>() / count).sqrt();
    note(&format!(
        "合成：{:.3} 秒 · {} Hz · {} 声道 · 峰值 {:.3} · 均方根 {:.4} · 直流 {:+.5} · 削顶 {:.1}% · 静音 {:.1}%",
        audio.duration_seconds(),
        audio.sample_rate(),
        audio.layout().channels(),
        peak,
        rms,
        sum / count,
        100.0 * clipped as f64 / count,
        100.0 * silent as f64 / count,
    ));
}

/// 阶段耗时：找出到底哪一段慢（时长/音高/音色/声码器）。
fn note_stages(timings: &engine::StageTimings) {
    note(&format!(
        "阶段耗时：时长 {:.0} ms · 音高 {:.0} ms · 音色 {:.0} ms · 声码器 {:.0} ms · 视觉 {:.0} ms",
        timings.duration_ms,
        timings.pitch_ms,
        timings.timbre_ms,
        timings.vocoder_ms,
        timings.visuals_ms,
    ));
}

fn note_failure(error: &str) {
    note(&format!("合成失败：{error}"));
}

fn note(message: &str) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message.to_owned());
    #[cfg(not(target_os = "android"))]
    eprintln!("{message}");
}

fn finish_error(state: &mut WorkState<'_, '_>, events: &Events, job: &RenderJob, error: String) {
    crate::diagnostics::note(&format!("合成失败：{error}"));
    if let Completion::Failed(error) = state.cache.finish(job, Err(error)) {
        let _ = events.send(Event::Error {
            revision: Some(state.revision),
            error: format!("音符组合成失败：{error}"),
        });
    }
}

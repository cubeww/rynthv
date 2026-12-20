mod phonemes;
mod publication;
mod runner;
mod scheduling;
mod standard;
mod state;
mod visuals;

use super::{
    VoiceState,
    control::Control,
    events::{Events, WakeOnExit},
};
use crate::synthesis::{
    audio::{LiveAudio, RenderedAudio},
    plan::{OwnerId, RenderPlan},
    render_cache::{CacheStats, PublishedOwner},
    rendered::{PhonemeSnapshot, VisualPatch, VisualSnapshot},
};
use runner::run;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::Duration,
};

pub(super) enum Command {
    Plan {
        plan: RenderPlan,
        revision: u64,
        solo_tracks: BTreeSet<u64>,
    },
    Demand {
        seconds: f64,
        playing: bool,
        seek: bool,
    },
    Reset,
    Retry,
}

pub(super) enum Event {
    Voice {
        state: VoiceState,
        elapsed: Duration,
    },
    Ready,
    ContextRequired {
        error: String,
    },
    Error {
        revision: Option<u64>,
        error: String,
    },
    Progress {
        revision: u64,
        owner: OwnerId,
        stage: String,
    },
    Source {
        revision: u64,
        source: Option<Arc<LiveAudio>>,
    },
    Publication {
        revision: u64,
        audio: Option<Arc<RenderedAudio>>,
        owners: Vec<PublishedOwner>,
        visuals: BTreeMap<OwnerId, VisualSnapshot>,
    },
    VisualPatches {
        revision: u64,
        patches: Vec<(OwnerId, VisualPatch)>,
    },
    Phonemes {
        revision: u64,
        snapshots: BTreeMap<OwnerId, PhonemeSnapshot>,
    },
    Status {
        revision: u64,
        stats: CacheStats,
        failures: Vec<(OwnerId, String)>,
    },
}

pub(super) struct Worker {
    tx: Sender<Command>,
    pub rx: Receiver<Event>,
    alive: Arc<AtomicBool>,
    control: Arc<Control>,
}

impl Worker {
    pub fn spawn(
        path: PathBuf,
        dictionaries: PathBuf,
        repaint: eframe::egui::Context,
    ) -> Result<Self, String> {
        let (tx, commands) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let running = Arc::clone(&alive);
        let control = Arc::new(Control::default());
        let dispatch = Arc::clone(&control);
        thread::Builder::new()
            .name("synthesis-worker".into())
            // 长乐句的模型执行是深递归 + 大张量，默认 2 MB 栈在真机上会踩爆；
            // 64 MB 只是保留地址空间，按页实际提交。
            .stack_size(64 << 20)
            .spawn(move || {
                let _wake = WakeOnExit(repaint.clone());
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run(
                        path,
                        dictionaries,
                        commands,
                        Events::new(events, repaint),
                        running,
                        dispatch,
                    );
                }));
                if result.is_err() {
                    crate::diagnostics::note("合成线程发生 panic（详细栈见上面的 PANIC 行）");
                }
            })
            .map_err(|error| format!("无法启动合成线程：{error}"))?;
        Ok(Self {
            tx,
            rx,
            alive,
            control,
        })
    }

    pub fn send(&self, command: Command) -> bool {
        self.control.send(&self.tx, command)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        // Wake the idle receiver without joining a model kernel on the UI thread.
        self.send(Command::Reset);
    }
}

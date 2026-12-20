//! Android 入口点 + 启动日志。
//!
//! `android-activity` 在专用线程上调用 `android_main`，eframe/winit 的事件循环
//! 必须跑在这个线程上，所以这里不做任何轮询，生命周期交给 winit 自己处理。
//!
//! 手机上看不到 stderr，所以每个启动阶段都写进
//! `/sdcard/Android/data/com.rynthv.mobile/files/startup.log`（没有外部目录时
//! 退到应用私有目录）。闪退时这个文件最后一行就是现场。

use std::{
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use android_activity::AndroidApp;

static LOG_FILE: OnceLock<Mutex<std::fs::File>> = OnceLock::new();
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

/// 启动日志的落地位置。
pub fn log_path() -> Option<PathBuf> {
    LOG_PATH.get().cloned()
}

fn open_log(app: &AndroidApp) {
    let directory = app
        .external_data_path()
        .map(|path| path.to_path_buf())
        .or_else(|| app.internal_data_path().map(|path| path.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("/data/local/tmp"));
    let _ = std::fs::create_dir_all(&directory);
    let path = directory.join("startup.log");
    let file = OpenOptions::new().create(true).append(true).open(&path).ok();
    let _ = LOG_PATH.set(path);
    if let Some(file) = file {
        let _ = LOG_FILE.set(Mutex::new(file));
    }
}

/// 写一行带时间戳的日志并立刻 flush —— 闪退时最后一行就是现场。
pub fn log(message: impl AsRef<str>) {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let line = format!("[{elapsed}] {}\n", message.as_ref());
    let _ = std::io::stderr().write_all(line.as_bytes());
    if let Some(file) = LOG_FILE.get()
        && let Ok(mut file) = file.lock()
    {
        let _ = file.write_all(line.as_bytes());
        let _ = file.flush();
    }
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map(|location| format!("{}:{}", location.file(), location.line()))
            .unwrap_or_else(|| "unknown".into());
        log(format!("PANIC at {location}: {info}"));
        let backtrace = std::backtrace::Backtrace::force_capture();
        log(format!("BACKTRACE:\n{backtrace}"));
    }));
}

#[unsafe(no_mangle)]
pub extern "C" fn android_main(app: AndroidApp) {
    open_log(&app);
    install_panic_hook();
    crate::diagnostics::spawn_sampler();
    // 词典不再内置：后台只做一次目录定位并写日志，不做解压，不挡首帧。
    crate::bundled::warm_up();
    log("── RynthV android_main 进入 ──");
    log(format!("arch: {}", std::env::consts::ARCH));

    // 注意：ndk-context 由 android-activity 在 init.rs 里初始化好了
    // （cpal 的 AAudio 后端就是从这里取 JavaVM/Activity）。这里再初始化一次会
    // 触发 `assertion failed: previous.is_none()`，而 android_main 是 extern "C"
    // 函数，panic 无法展开 → 进程直接被 abort，表现就是"一打开就闪退"。
    log("ndk-context 已由 android-activity 初始化，跳过");

    // 后面任何 panic 都不能穿过 extern "C" 边界，统一在这里接住。
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::startup::run_android(app)
    }));
    match result {
        Ok(Ok(())) => log("事件循环正常退出"),
        Ok(Err(error)) => log(format!("run_native 返回错误：{error}")),
        Err(_) => {
            // panic 之后 android-activity 会在同一进程里重入 android_main，
            // 而 winit 的事件循环不能重建，只会连续报 EventLoop can't be recreated。
            // 直接结束进程，下次点图标就是干净的启动。
            log("启动过程中发生 panic（见上面的 BACKTRACE）");
            log("── 进程即将结束 ──");
            std::process::abort();
        }
    }
    log("── 进程即将结束 ──");
}
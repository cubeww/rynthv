//! 轻量运行期诊断：只做内存与进度打点，不参与合成结果。

/// 当前进程常驻内存（MB）与峰值（MB）。读不到就返回 None。
pub fn resident_mb() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let mut current = None;
    let mut peak = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("VmRSS:") {
            current = value
                .split_whitespace()
                .next()
                .and_then(|kb| kb.parse::<u64>().ok())
                .map(|kb| kb / 1024);
        } else if let Some(value) = line.strip_prefix("VmHWM:") {
            peak = value
                .split_whitespace()
                .next()
                .and_then(|kb| kb.parse::<u64>().ok())
                .map(|kb| kb / 1024);
        }
    }
    Some((current?, peak.unwrap_or(current?)))
}

pub fn note(message: &str) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message.to_owned());
    #[cfg(not(target_os = "android"))]
    eprintln!("{message}");
}

/// 打一行「内存：阶段 · 常驻 xx MB · 峰值 yy MB」。
pub fn note_memory(stage: &str) {
    match resident_mb() {
        Some((current, peak)) => note(&format!(
            "内存：{stage} · 常驻 {current} MB · 峰值 {peak} MB"
        )),
        None => note(&format!("内存：{stage} · 无法读取")),
    }
}

/// 后台每 3 秒采一次常驻内存，变化超过 24 MB 才写日志（够看出泄漏/爆内存趋势）。
pub fn spawn_sampler() {
    std::thread::Builder::new()
        .name("memory-sampler".into())
        .stack_size(256 << 10)
        .spawn(|| {
            let mut last = 0u64;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3));
                let Some((current, peak)) = resident_mb() else {
                    continue;
                };
                let jump = current.abs_diff(last);
                if last == 0 || jump >= 24 {
                    note(&format!(
                        "内存采样：常驻 {current} MB · 峰值 {peak} MB"
                    ));
                    last = current;
                }
            }
        })
        .ok();
}

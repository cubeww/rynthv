//! 安装声库包（.svpk / .sfpk）：解压要几秒到几十秒，丢到后台线程做。

use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use eframe::egui::Context;

use crate::app::App;

pub struct VoiceInstall {
    name: String,
    done: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    slot: Arc<Mutex<Option<Result<(PathBuf, Option<String>), String>>>>,
}

impl VoiceInstall {
    pub fn status(&self) -> String {
        let total = self.total.load(Ordering::Relaxed);
        let done = self.done.load(Ordering::Relaxed);
        if total == 0 {
            return format!("正在安装 {}…（读取包目录）", self.name);
        }
        let percent = (done.min(total) * 100 / total) as u32;
        format!(
            "正在安装 {}… {percent}%（{} / {}）",
            self.name,
            size_text(done),
            size_text(total)
        )
    }
}

fn size_text(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (MB * 1024.0))
    } else {
        format!("{:.0} MB", bytes as f64 / MB)
    }
}

impl App {
    /// 开始安装一个声库包；装完会自动重新扫描声库。
    pub fn install_voice_package(&mut self, path: PathBuf, ctx: &Context) {
        let root = self.install_root();
        let slot: Arc<Mutex<Option<Result<(PathBuf, Option<String>), String>>>> =
            Arc::new(Mutex::new(None));
        let done = Arc::new(AtomicU64::new(0));
        let total = Arc::new(AtomicU64::new(0));
        let shared = slot.clone();
        let shared_done = done.clone();
        let shared_total = total.clone();
        let repaint = ctx.clone();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("声库包")
            .to_string();
        #[cfg(target_os = "android")]
        crate::android_entry::log(format!(
            "安装声库包：{} → {}",
            path.display(),
            root.display()
        ));
        self.voice_install = Some(VoiceInstall {
            name: name.clone(),
            done,
            total,
            slot,
        });
        std::thread::spawn(move || {
            let report = |done: u64, total: u64| {
                shared_done.store(done, Ordering::Relaxed);
                shared_total.store(total, Ordering::Relaxed);
            };
            // 装完顺手把 DNNI 形态的声库（info.nofs + models/*.dnni）转成单文件
            // voice.nofs：SV1 引擎只认这个，转完用户直接就能用。
            let result = crate::voice_package::install(&path, &root, &report).and_then(|directory| {
                match crate::dnni_convert::convert_if_needed(&directory) {
                    Ok(Some(converted)) => Ok((
                        directory,
                        Some(format!(
                            "已转成 NOFS 声库（{}，{:.0} MB）",
                            converted.name,
                            converted.bytes as f64 / (1024.0 * 1024.0)
                        )),
                    )),
                    Ok(None) => Ok((directory, None)),
                    Err(error) => Ok((directory, Some(format!("DNNI 转 NOFS 失败：{error}")))),
                }
            });
            if let Ok(mut slot) = shared.lock() {
                *slot = Some(result);
            }
            repaint.request_repaint();
        });
    }

    /// 每帧调一次：安装线程有结果了就收尾。
    pub fn poll_voice_install(&mut self, ctx: &Context) {
        let Some(install) = self.voice_install.as_ref() else {
            return;
        };
        ctx.request_repaint_after(std::time::Duration::from_millis(120));
        let taken = install
            .slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let Some(result) = taken else {
            return;
        };
        self.voice_install = None;
        match result {
            Ok((directory, note)) => {
                #[cfg(target_os = "android")]
                crate::android_entry::log(format!(
                    "声库包已安装：{}（{}）",
                    directory.display(),
                    note.clone().unwrap_or_else(|| "无需转换".to_owned())
                ));
                self.status = match note {
                    Some(note) => format!("声库已装到 {}；{note}", directory.display()),
                    None => format!("声库已安装到 {}", directory.display()),
                };
                self.synthesis.rescan_voices();
            }
            Err(error) => {
                #[cfg(target_os = "android")]
                crate::android_entry::log(format!("声库包安装失败：{error}"));
                self.error = Some(format!("声库包安装失败：{error}"));
            }
        }
    }
}

/// 目录能不能真的写进去（`create_dir_all` 成功不代表能写）。
fn writable(directory: &std::path::Path) -> bool {
    if std::fs::create_dir_all(directory).is_err() {
        return false;
    }
    let probe = directory.join(".rynthv-install-test");
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

impl App {
    /// 装声库的落点：优先装进用户当前设置的声库目录，这样装完立刻就能在列表里
    /// 看到，不用再手动把目录加进扫描根；设置目录不可写时才回到内置 RynthV/Voices。
    fn install_root(&self) -> PathBuf {
        let settings = &self.synthesis.library.settings;
        for root in [&settings.sv1_databases, &settings.databases]
            .into_iter()
            .flatten()
        {
            if writable(root) {
                return root.clone();
            }
        }
        voices_root()
    }
}

/// 声库安装目录：手机上就是内置的 RynthV/Voices。
fn voices_root() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        let root = crate::platform::builtin_voices_directory();
        let _ = std::fs::create_dir_all(&root);
        return root;
    }
    #[cfg(not(target_os = "android"))]
    {
        let root = crate::platform::config_directory()
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("Voices");
        let _ = std::fs::create_dir_all(&root);
        root
    }
}
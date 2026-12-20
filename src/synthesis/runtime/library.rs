use super::{Runtime, events::WakeOnExit};
use crate::synthesis::{
    settings::{SynthesisSettings, VoiceSelection},
    voice::{VoiceAvailability, VoiceCatalog, VoiceCatalogEntry},
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

pub struct VoiceLibrary {
    pub settings: SynthesisSettings,
    catalog: Option<VoiceCatalog>,
    scan: Option<Receiver<LibraryScan>>,
    catalog_error: Option<String>,
    settings_error: Option<String>,
    invalid_settings: bool,
}

struct LibraryScan {
    catalog: VoiceCatalog,
    error: Option<String>,
}

fn scan_roots(settings: &SynthesisSettings) -> LibraryScan {
    let mut catalog = VoiceCatalog::default();
    let mut errors = Vec::new();
    let roots: Vec<_> = settings.database_roots().collect();
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!(
        "声库扫描开始：{}",
        roots
            .iter()
            .map(|(label, root)| format!("{label}={}", root.display()))
            .collect::<Vec<_>>()
            .join("，")
    ));
    // 时长模型：确保目录存在并在日志里报识别结果，方便用户核对文件放没放对。
    #[cfg(target_os = "android")]
    {
        let created = crate::synthesis::duration_models::ensure();
        let usable = crate::synthesis::voice::duration_inventory();
        crate::android_entry::log(format!(
            "时长模型目录{}：{}",
            if created { "（已建立）" } else { "" },
            usable
                .iter()
                .map(|(path, count)| format!("{}={} 个可用", path.display(), count))
                .collect::<Vec<_>>()
                .join("，")
        ));
    }
    for (label, root) in roots {
        let scanned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            VoiceCatalog::scan(root)
        }));
        let scanned = match scanned {
            Ok(result) => result,
            Err(payload) => {
                let text = crate::synthesis::voice::panic_message(&payload);
                errors.push(format!(
                    "声库目录 {} 扫描崩溃：{text}",
                    root.display()
                ));
                continue;
            }
        };
        match scanned {
            Ok(found) => {
                catalog.entries.extend(found.entries);
                catalog.warnings.extend(
                    found
                        .warnings
                        .into_iter()
                        .map(|warning| format!("{label} {}：{warning}", root.display())),
                );
            }
            Err(error) => errors.push(format!(
                "无法扫描 {label} 声库目录 {}：{error}",
                root.display()
            )),
        }
    }
    catalog.entries.sort_by(|left, right| {
        left.database_id
            .cmp(&right.database_id)
            .then_with(|| left.revision.cmp(&right.revision))
            .then_with(|| left.directory.cmp(&right.directory))
    });
    catalog.entries.dedup_by(|left, right| {
        left.database_id == right.database_id
            && left.revision == right.revision
            && left.directory == right.directory
    });
    for duplicates in catalog.entries.chunk_by_mut(|left, right| {
        left.database_id == right.database_id && left.revision == right.revision
    }) {
        if duplicates.len() > 1 {
            let message = format!(
                "声库 {}/{} 对应多个文件，请检查声库目录配置。",
                duplicates[0].database_id, duplicates[0].revision
            );
            errors.push(message.clone());
            for entry in duplicates {
                entry.availability = VoiceAvailability::Unsupported(message.clone());
            }
        }
    }
    catalog.entries.sort_by(|left, right| {
        left.display_name
            .cmp(&right.display_name)
            .then_with(|| left.database_id.cmp(&right.database_id))
            .then_with(|| right.revision.cmp(&left.revision))
    });
    LibraryScan {
        catalog,
        error: (!errors.is_empty()).then(|| errors.join("\n")),
    }
}

impl VoiceLibrary {
    pub(super) fn new(repaint: eframe::egui::Context) -> Self {
        let (settings, settings_error) = match SynthesisSettings::load() {
            Ok(settings) => (settings, None),
            Err(error) => (SynthesisSettings::default(), Some(error)),
        };
        let invalid_settings = settings_error.is_some();
        let mut library = Self {
            settings,
            catalog: None,
            scan: None,
            catalog_error: None,
            settings_error,
            invalid_settings,
        };
        if !invalid_settings {
            library.rescan(repaint);
        }
        library
    }

    pub fn catalog(&self) -> Option<&VoiceCatalog> {
        self.catalog.as_ref()
    }

    pub fn is_scanning(&self) -> bool {
        self.scan.is_some()
    }

    pub fn catalog_error(&self) -> Option<&str> {
        self.catalog_error.as_deref()
    }

    pub fn settings_error(&self) -> Option<&str> {
        self.settings_error.as_deref()
    }

    fn update(&mut self, settings: SynthesisSettings) -> bool {
        if self.invalid_settings {
            return false;
        }
        match settings.save() {
            Ok(()) => {
                self.settings = settings;
                self.settings_error = None;
                true
            }
            Err(error) => {
                self.settings_error = Some(error);
                false
            }
        }
    }

    pub fn entry(&self, selection: &VoiceSelection) -> Option<&VoiceCatalogEntry> {
        self.catalog.as_ref()?.entry(selection)
    }
    fn rescan(&mut self, repaint: eframe::egui::Context) {
        // Dropping the receiver prevents an earlier directory scan from
        // replacing the catalog after the user changes paths again.
        self.scan = None;
        self.catalog = None;
        self.catalog_error = None;
        if self.invalid_settings {
            return;
        }
        if !self.settings.has_databases() {
            return;
        }
        let settings = self.settings.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        match thread::Builder::new()
            .name("voice-library-scan".into())
            .spawn(move || {
                let _wake = WakeOnExit(repaint);
                let sender = tx;
                // 扫描线程 panic 时不能一声不响地断掉通道，那样界面只会显示
                // 「线程意外终止」，连是哪个库出的问题都看不到。
                let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    scan_roots(&settings)
                })) {
                    Ok(result) => result,
                    Err(payload) => {
                        let text = crate::synthesis::voice::panic_message(&payload);
                        #[cfg(target_os = "android")]
                        crate::android_entry::log(format!("声库扫描 panic：{text}"));
                        LibraryScan {
                            catalog: VoiceCatalog::default(),
                            error: Some(format!("声库扫描出错：{text}")),
                        }
                    }
                };
                let _ = sender.send(result);
            }) {
            Ok(_) => self.scan = Some(rx),
            Err(error) => self.catalog_error = Some(format!("无法启动声库扫描：{error}")),
        }
    }

    fn poll(&mut self) -> bool {
        let Some(scan) = &self.scan else {
            return false;
        };
        match scan.try_recv() {
            Ok(result) => {
                self.scan = None;
                self.catalog = Some(result.catalog);
                self.catalog_error = result.error;
                true
            }
            Err(TryRecvError::Disconnected) => {
                self.scan = None;
                self.catalog_error = Some("声库扫描线程意外终止。".into());
                true
            }
            Err(TryRecvError::Empty) => false,
        }
    }
}

impl Runtime {
    pub fn dictionaries(&self) -> Option<PathBuf> {
        if let Some(configured) = self.library.settings.dictionaries.as_deref()
            && let Some(found) = crate::bundled::resolve_dictionary_directory(configured)
        {
            return Some(found);
        }
        crate::bundled::ensure_dictionaries()
    }
    pub fn set_databases(&mut self, path: PathBuf) {
        let mut settings = self.library.settings.clone();
        settings.databases = Some(crate::platform::absolute(&path));
        if self.library.update(settings) {
            self.rescan_voices();
        }
    }
    pub fn set_sv1_databases(&mut self, path: PathBuf) {
        let mut settings = self.library.settings.clone();
        settings.sv1_databases = Some(crate::platform::absolute(&path));
        if self.library.update(settings) {
            self.rescan_voices();
        }
    }
    pub fn set_dictionaries(&mut self, path: PathBuf) {
        let mut settings = self.library.settings.clone();
        settings.dictionaries = Some(crate::platform::absolute(&path));
        if self.library.update(settings) {
            self.clear_voices();
        }
    }
    pub fn rescan_voices(&mut self) {
        self.clear_voices();
        self.library.rescan(self.repaint.clone());
    }
    pub(super) fn poll_library(&mut self) {
        if self.library.poll() {
            self.last_revision = None;
        }
    }
}

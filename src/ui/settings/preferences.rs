use eframe::egui::Context;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    pub zoom: f32,
    pub show_status_bar: bool,
    pub control_hints: bool,
    /// 歌声面板顶部是否显示歌手立绘。
    #[serde(default = "yes")]
    pub show_singer_art: bool,
    /// 播放时是否让播放位置始终停在屏幕水平中央。
    #[serde(default = "yes")]
    pub center_playhead: bool,
    /// 是否已经把默认缩放调成适合手机的比例（只迁移一次）。
    #[serde(default)]
    pub scale_tuned: bool,
    /// 歌手立绘透明度（0.15 ~ 1.0）。
    #[serde(default = "portrait_alpha")]
    pub portrait_opacity: f32,
    /// 歌手立绘相对默认尺寸的倍数（0.4 ~ 1.5）。
    #[serde(default = "one")]
    pub portrait_scale: f32,
    /// 默认工程文件夹；空 = 内置 RynthV/Projects。
    #[serde(default)]
    pub project_dir: String,
    /// 默认导出文件夹；空 = 内置 RynthV/Export。
    #[serde(default)]
    pub export_dir: String,
    /// 首次启动向导是否已经走过。
    #[serde(default)]
    pub guide_done: bool,
}

fn portrait_alpha() -> f32 {
    0.78
}

fn one() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            zoom: if cfg!(target_os = "android") { 0.8 } else { 1.0 },
            show_status_bar: true,
            control_hints: false,
            show_singer_art: true,
            center_playhead: true,
            scale_tuned: false,
            portrait_opacity: portrait_alpha(),
            portrait_scale: 1.0,
            project_dir: String::new(),
            export_dir: String::new(),
            guide_done: false,
        }
    }
}

impl Preferences {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(format!("无法读取界面设置：{error}")),
        };
        let value: Self =
            serde_json::from_slice(&bytes).map_err(|e| format!("无法读取界面设置：{e}"))?;
        if !value.zoom.is_finite() || !(0.5..=2.0).contains(&value.zoom) {
            return Err("界面缩放必须为 50% 至 200%".into());
        }
        let mut value = value;
        value.portrait_opacity = if value.portrait_opacity.is_finite() {
            value.portrait_opacity.clamp(0.1, 1.0)
        } else {
            portrait_alpha()
        };
        value.portrait_scale = if value.portrait_scale.is_finite() {
            value.portrait_scale.clamp(0.4, 1.4)
        } else {
            1.0
        };
        Ok(value)
    }

    /// 立绘透明度换算成 0~255 的 alpha。
    pub fn portrait_alpha(&self) -> u8 {
        (self.portrait_opacity.clamp(0.05, 1.0) * 255.0).round() as u8
    }

    pub fn apply(&self, ctx: &Context) {
        crate::platform::set_directory_overrides(
            (!self.project_dir.trim().is_empty())
                .then(|| std::path::PathBuf::from(self.project_dir.trim())),
            (!self.export_dir.trim().is_empty())
                .then(|| std::path::PathBuf::from(self.export_dir.trim())),
        );
        ctx.set_zoom_factor(self.zoom);
        ctx.style_mut_of(eframe::egui::Theme::Dark, |style| {
            style.explanation_tooltips = self.control_hints
        });
    }
}

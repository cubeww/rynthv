use std::path::Path;

use crate::ui::{icons::Icon, theme::*};
use eframe::egui::*;

/// Artwork is cached by egui's file and image loaders.
pub(super) fn paint(ui: &Ui, rect: Rect, path: Option<&Path>) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.painter()
        .rect_filled(rect, 4, Color32::from_rgb(53, 57, 55));
    if let Some(path) = path {
        Image::from_uri(file_uri(path))
            .fit_to_exact_size(rect.size())
            .corner_radius(4)
            .paint_at(ui, rect);
    } else {
        Icon::Microphone.paint(ui, rect.shrink(rect.width() * 0.26), MUTED);
    }
}

/// 头像：方形卡片位置。图本身接近方图就直接铺满；立绘（窄高）则取中间偏上的
/// 一块方形区域裁切，保证脸在框里、不变形。
pub(super) fn paint_avatar(ui: &Ui, rect: Rect, path: Option<&Path>) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.painter()
        .rect_filled(rect, 4, Color32::from_rgb(53, 57, 55));
    let Some(path) = path else {
        Icon::Microphone.paint(ui, rect.shrink(rect.width() * 0.26), MUTED);
        return;
    };
    let Some(texture) = portrait_texture(ui.ctx(), path) else {
        Icon::Microphone.paint(ui, rect.shrink(rect.width() * 0.26), MUTED);
        return;
    };
    let size = texture.size_vec2();
    if size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    // 目标帧的宽高比决定了取图里多大的窗口。
    let aspect = rect.width() / rect.height().max(1.0);
    let (mut w, mut h) = (1.0f32, 1.0f32);
    if size.x / size.y > aspect {
        w = (aspect * size.y / size.x).clamp(0.05, 1.0); // 图更宽：裁左右
    } else {
        h = (size.x / aspect / size.y).clamp(0.05, 1.0); // 图更高：裁上下
    }
    let cx = 0.5;
    // 竖版立绘的脸通常在画面上部，窗口顶边压到 6% 处。
    let top = if h < 0.999 { (0.06f32).min(1.0 - h) } else { 0.0 };
    let uv = Rect::from_min_max(pos2(cx - w / 2.0, top), pos2(cx + w / 2.0, top + h));
    ui.painter()
        .image(texture.id(), rect, uv, Color32::WHITE);
}

/// 立绘：铺满给定区域但保持比例，居中裁切。
pub(super) fn paint_cover(ui: &Ui, rect: Rect, path: Option<&Path>) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.painter().rect_filled(rect, 4, Color32::from_rgb(53, 57, 55));
    let Some(path) = path else {
        Icon::Microphone.paint(ui, rect.shrink(rect.width() * 0.3), MUTED);
        return;
    };
    let image = Image::from_uri(file_uri(path))
        .maintain_aspect_ratio(true)
        .corner_radius(4);
    image.paint_at(ui, rect);
}

/// 钢琴窗立绘：自己解码 PNG 再建纹理，不依赖 egui 的 file:// 加载器
/// （Android 上它拿不到共享存储里的文件，表现为“图不出现”）。
pub(crate) fn paint_watermark(ui: &Ui, rect: Rect, path: Option<&Path>, alpha: u8) {
    let Some(path) = path else {
        return;
    };
    if !ui.is_rect_visible(rect) || rect.width() < 8.0 || rect.height() < 8.0 {
        return;
    }
    let Some(texture) = portrait_texture(ui.ctx(), path) else {
        return;
    };
    let size = texture.size_vec2();
    if size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    // 等比缩放后贴着给定区域的底边放。
    let scale = (rect.width() / size.x).min(rect.height() / size.y);
    let drawn = size * scale;
    let target = Rect::from_min_max(
        pos2(rect.center().x - drawn.x * 0.5, rect.bottom() - drawn.y),
        pos2(rect.center().x + drawn.x * 0.5, rect.bottom()),
    );
    ui.painter().image(
        texture.id(),
        target,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::from_white_alpha(alpha),
    );
}

/// 立绘纹理缓存：按路径 + 修改时间 + 文件大小失效。
fn portrait_texture(ctx: &Context, path: &Path) -> Option<TextureHandle> {
    use std::{
        collections::HashMap,
        sync::{Mutex, OnceLock},
        time::UNIX_EPOCH,
    };
    static CACHE: OnceLock<Mutex<HashMap<std::path::PathBuf, (u64, u64, TextureHandle)>>> =
        OnceLock::new();
    let metadata = std::fs::metadata(path).ok()?;
    let stamp = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((cached_stamp, cached_len, texture)) = cache.get(path)
        && *cached_stamp == stamp
        && *cached_len == metadata.len()
    {
        return Some(texture.clone());
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            note_error(path, format!("读取失败 {error}"));
            return None;
        }
    };
    let decoded = match image::load_from_memory(&bytes) {
        Ok(decoded) => decoded,
        Err(error) => {
            note_error(path, format!("解码失败 {error}"));
            return None;
        }
    };
    // 立绘可能是很大的图，先缩到长边 1080，省内存也省带宽。
    let decoded = if decoded.width().max(decoded.height()) > 1080 {
        decoded.thumbnail(1080, 1080)
    } else {
        decoded
    };
    let rgba = decoded.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    let texture = ctx.load_texture(
        format!("portrait:{}", path.display()),
        color,
        TextureOptions::LINEAR,
    );
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!(
        "立绘纹理：{}×{}，{} 字节，{}",
        size[0],
        size[1],
        metadata.len(),
        path.file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default()
    ));
    cache.insert(
        path.to_path_buf(),
        (stamp, metadata.len(), texture.clone()),
    );
    Some(texture)
}

/// 同一个路径只记一次失败原因，避免每帧刷日志。
fn note_error(path: &Path, message: String) {
    #[cfg(target_os = "android")]
    {
        use std::sync::Mutex;
        static LAST: Mutex<Option<String>> = Mutex::new(None);
        let key = format!("{}:{message}", path.display());
        let mut last = LAST.lock().unwrap_or_else(|error| error.into_inner());
        if last.as_deref() == Some(key.as_str()) {
            return;
        }
        crate::android_entry::log(format!("立绘纹理失败：{}（{message}）", path.display()));
        *last = Some(key);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (path, message);
    }
}

fn file_uri(path: &Path) -> String {
    #[cfg(windows)]
    {
        let path = path.to_string_lossy().replace('\\', "/");
        if path.starts_with("//") {
            format!("file:{path}")
        } else {
            format!("file:///{path}")
        }
    }
    #[cfg(not(windows))]
    {
        // Unix absolute paths already supply the third slash. Backslashes are
        // valid filename characters, and egui's file loader consumes raw paths.
        format!("file://{}", path.to_string_lossy())
    }
}

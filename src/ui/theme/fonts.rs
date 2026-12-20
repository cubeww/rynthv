use eframe::egui::{Context, FontData, FontDefinitions, FontFamily};
use std::path::Path;

#[cfg(target_os = "linux")]
mod linux;

pub fn install(ctx: &Context) -> Result<(), String> {
    // 系统字体是"外来数据"：TTC 索引不对、字体损坏都可能让 egui 在解析时 panic。
    // 手机上界面全靠中文字形，宁可退回内置字体（显示成方框）也不要整个进程挂掉。
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| install_inner(ctx))) {
        Ok(result) => result,
        Err(_) => {
            // 系统字体解析炸了也要保住内置思源黑体，不然整个界面变成方框。
            let mut fonts = FontDefinitions::default();
            install_bundled(&mut fonts);
            let mut heading = fonts.families[&FontFamily::Proportional].clone();
            heading.insert(0, "HeitiBold".into());
            fonts
                .families
                .insert(FontFamily::Name("Transport".into()), heading.clone());
            fonts
                .families
                .insert(FontFamily::Name("SectionTitle".into()), heading);
            ctx.set_fonts(fonts);
            Err("系统字体加载失败，已改用内置思源黑体".into())
        }
    }
}

/// 随包打进 APK 的思源黑体 CN（子集：GB2312 全集 + 假名 + 界面全部文案）。
/// 系统字体只当缺字兜底，所以界面字重、字形在任何设备上都一致。
const HEITI_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/SourceHanSansCN-Medium.otf");
const HEITI_BOLD: &[u8] = include_bytes!("../../../assets/fonts/SourceHanSansCN-Bold.otf");

fn install_bundled(fonts: &mut FontDefinitions) {
    fonts.font_data.insert(
        "Heiti".into(),
        FontData::from_static(HEITI_REGULAR).into(),
    );
    fonts.font_data.insert(
        "HeitiBold".into(),
        FontData::from_static(HEITI_BOLD).into(),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "Heiti".into());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "Heiti".into());
}

fn install_inner(ctx: &Context) -> Result<(), String> {
    let mut fonts = FontDefinitions::default();
    install_bundled(&mut fonts);
    let result = load(&mut fonts);

    // Register named families even if a system font is missing, so the error
    // can be displayed instead of panicking on the first heading or clock.
    let mut heading = fonts.families[&FontFamily::Proportional].clone();
    if fonts.font_data.contains_key("HeitiBold") {
        heading.insert(0, "HeitiBold".into());
    } else if fonts.font_data.contains_key("ChineseBold") {
        heading.insert(0, "ChineseBold".into());
    }
    fonts
        .families
        .insert(FontFamily::Name("Transport".into()), heading.clone());
    fonts
        .families
        .insert(FontFamily::Name("SectionTitle".into()), heading);
    ctx.set_fonts(fonts);
    result
}

fn load(fonts: &mut FontDefinitions) -> Result<(), String> {
    // 系统字体排在思源黑体后面：内置子集里没有的罕用字、外语，再回落到它。
    let mut note = String::new();
    match system_font(false) {
        Ok(font) => {
            fonts.font_data.insert("Chinese".into(), font.into());
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                let list = fonts.families.entry(family).or_default();
                let at = list.len().min(1);
                list.insert(at, "Chinese".into());
            }
        }
        Err(error) => note = format!("系统兜底字体没装上，只用内置思源黑体：{error}"),
    }
    // 粗体系统字体只是锦上添花，内置的 Bold 子集已经能顶上，缺了不算错。
    if let Ok(bold) = system_font(true) {
        fonts.font_data.insert("ChineseBold".into(), bold.into());
    }
    if note.is_empty() { Ok(()) } else { Err(note) }
}

fn read_font(path: &Path, index: u32) -> Result<FontData, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("Cannot load UI font {}: {error}", path.display()))?;
    Ok(FontData {
        index,
        ..FontData::from_owned(bytes)
    })
}

#[cfg(target_os = "windows")]
fn system_font(bold: bool) -> Result<FontData, String> {
    let root = std::env::var_os("WINDIR").ok_or("缺少 WINDIR，无法加载中文字体")?;
    let path = std::path::PathBuf::from(root).join("Fonts").join(if bold {
        "msyhbd.ttc"
    } else {
        "msyh.ttc"
    });
    read_font(&path, 0)
}

#[cfg(target_os = "linux")]
fn system_font(bold: bool) -> Result<FontData, String> {
    linux::load(bold)
}

// Android 没有字体配置服务，直接读系统字体目录。国产 ROM 基本都带
// Noto Sans CJK；老设备退化到 DroidSansFallback。
#[cfg(target_os = "android")]
fn system_font(bold: bool) -> Result<FontData, String> {
    // 界面统一走黑体，优先挑 Medium 字重：手机屏小、底色又深，
    // Regular 在这类界面里显得发虚。找不到 Medium 再退回 Regular。
    const CANDIDATES: &[(&str, u32)] = &[
        ("HarmonyOS_Sans_SC_Medium.ttf", 0),
        ("HarmonyOS_Sans_SC_Medium.ttc", 0),
        ("MiSans-Medium.ttf", 0),
        ("MiSans.ttf", 0),
        ("OPPOSans-M.ttf", 0),
        ("NotoSansCJKsc-Medium.otf", 0),
        ("NotoSansCJK-Medium.ttc", 0),
        ("SourceHanSansSC-Medium.otf", 0),
        ("HarmonyOS_Sans_SC_Regular.ttf", 0),
        ("HarmonyOS_Sans_SC_Regular.ttc", 0),
        ("NotoSansCJK-Regular.ttc", 0),
        ("NotoSansCJKsc-Regular.otf", 0),
        ("NotoSansSC-Regular.otf", 0),
        ("NotoSansMonoCJKsc-Regular.otf", 0),
        ("DroidSansFallback.ttf", 0),
        ("DroidSansFallbackFull.ttf", 0),
    ];
    const BOLD_CANDIDATES: &[(&str, u32)] = &[
        ("HarmonyOS_Sans_SC_Bold.ttf", 0),
        ("MiSans-Demibold.ttf", 0),
        ("NotoSansCJK-Bold.ttc", 0),
        ("NotoSansCJKsc-Bold.otf", 0),
        ("NotoSansSC-Bold.otf", 0),
    ];
    let mut tried = Vec::new();
    let list = if bold { BOLD_CANDIDATES } else { CANDIDATES };
    for (name, index) in list {
        let path = Path::new("/system/fonts").join(name);
        if path.is_file() {
            match read_font(&path, *index) {
                Ok(font) => return Ok(font),
                Err(error) => tried.push(error),
            }
        } else {
            tried.push(format!("{} 不存在", path.display()));
        }
    }
    // 上面都没命中就扫一遍目录，挑黑体系（CJK / SC / HarmonyOS / MiSans …）。
    let mut scanned: Vec<(u8, std::path::PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/system/fonts") {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let lower = name.to_ascii_lowercase();
            if !(lower.ends_with(".ttf") || lower.ends_with(".ttc") || lower.ends_with(".otf")) {
                continue;
            }
            let heiti = lower.contains("harmonyos_sans")
                || lower.contains("misans")
                || lower.contains("opposans")
                || lower.contains("colorossans")
                || lower.contains("vivosans")
                || lower.contains("sourcehan")
                || lower.contains("notosans")
                || lower.contains("cjk")
                || lower.contains("_sc")
                || lower.contains("fallback");
            if !heiti {
                continue;
            }
            // Medium 优先，Regular 次之，其余（Light/Thin）排后面。
            let mut weight = 1;
            if lower.contains("medium") || lower.contains("-m.") {
                weight = 0;
            } else if lower.contains("light") || lower.contains("thin") {
                weight = 2;
            }
            scanned.push((weight, path.clone()));
        }
    }
    scanned.sort_by(|left, right| left.0.cmp(&right.0));
    for (_, path) in scanned {
        if let Ok(font) = read_font(&path, 0) {
            return Ok(font);
        }
        tried.push(format!("{} 解析失败", path.display()));
    }
    // 粗体缺失时退回常规字重，宁可少一层字重也别让整个界面报错。
    if bold {
        return system_font(false);
    }
    Err(format!(
        "未找到可用的中文系统字体：{}",
        tried.join("；")
    ))
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
fn system_font(_bold: bool) -> Result<FontData, String> {
    Err("UI system font loading is supported on Windows, Linux and Android only".into())
}

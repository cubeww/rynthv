//! 桌面端与 Android 共用的启动流程。
//!
//! 原来这段代码只存在于 `main.rs`，Android 端需要同一条路径（同一个 App、
//! 同一套 wgpu 配置），所以抽到库里。

use std::path::PathBuf;

use crate::app::App;

/// 按目标平台挑选 wgpu 后端。
pub fn gpu_setup() -> eframe::egui_wgpu::WgpuSetupCreateNew {
    let mut gpu = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    #[cfg(windows)]
    {
        gpu.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
        gpu.instance_descriptor.backend_options.dx12.shader_compiler =
            eframe::wgpu::Dx12Compiler::Fxc;
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        gpu.instance_descriptor.backends = eframe::wgpu::Backends::VULKAN | eframe::wgpu::Backends::GL;
    }
    #[cfg(target_os = "macos")]
    {
        gpu.instance_descriptor.backends =
            eframe::wgpu::Backends::METAL | eframe::wgpu::Backends::VULKAN | eframe::wgpu::Backends::GL;
    }
    gpu
}

/// 桌面端的窗口参数。Android 上由系统决定尺寸，不使用这些值。
pub fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!(
                    "../assets/branding/app-icon.png"
                ))
                .expect("embedded app icon must be a valid PNG"),
            )
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([820.0, 560.0]),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(gpu_setup()),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// 桌面入口。
pub fn run(path: Option<PathBuf>) -> eframe::Result {
    eframe::run_native(
        "Rynthv Tracy",
        native_options(),
        Box::new(move |cc| Ok(Box::new(App::new(cc, path)))),
    )
}

/// Android 入口：eframe 要求 `NativeOptions::android_app` 带上 activity，
/// Android 入口：先探测可用 GPU 后端并写进启动日志，再拉起事件循环。
/// 窗口尺寸由系统给出，所以不设置 inner_size。
#[cfg(target_os = "android")]
pub fn run_android(app: android_activity::AndroidApp) -> eframe::Result {
    use crate::android_entry::log;

    crate::platform::init_android(&app);
    log(format!(
        "配置目录：{:?}",
        crate::platform::config_directory()
    ));
    let granted = crate::platform::permission::has_storage_permission();
    log(format!("存储权限：{}", if granted { "已授予" } else { "未授予" }));
    if !granted {
        let _ = crate::platform::permission::request_storage_permission();
        log("已尝试弹出存储权限申请框");
    }
    log(crate::platform::permission::probe(
        &crate::platform::shared_storage_root().display().to_string(),
    ));
    // 内置文件夹：声库 / 词典 / 工程 / 导出，开箱就有地方放东西。
    crate::platform::ensure_standard_folders();
    // 上次异常退出可能留着「编辑歌词」的请求文件，先清掉，别一开就弹输入框。
    crate::platform::ime::clear_pending();

    let backends = choose_backends();
    log(format!("选用 wgpu 后端：{backends:?}"));

    let mut setup = gpu_setup();
    setup.instance_descriptor.backends = backends;

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup),
            ..Default::default()
        },
        android_app: Some(app),
        ..Default::default()
    };
    log("进入 run_native（创建事件循环、窗口、surface）");
    let result = eframe::run_native(
        "RynthV",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, None)))),
    );
    log("run_native 返回");
    result
}

/// 挑后端：先看用户在 `/sdcard/RynthV/backend.txt` 里写了什么
/// （`vulkan` / `gl` / `auto`），否则按探测结果自动选。
#[cfg(target_os = "android")]
fn choose_backends() -> eframe::wgpu::Backends {
    use crate::android_entry::log;
    use eframe::wgpu::Backends;

    let override_file = crate::platform::shared_storage_root()
        .join("RynthV")
        .join("backend.txt");
    if let Ok(text) = std::fs::read_to_string(&override_file) {
        match text.trim().to_ascii_lowercase().as_str() {
            "vulkan" | "vk" => {
                log(format!("backend.txt 指定 vulkan（{:?}）", override_file));
                return Backends::VULKAN;
            }
            "gl" | "gles" | "opengl" => {
                log(format!("backend.txt 指定 gles（{:?}）", override_file));
                return Backends::GL;
            }
            _ => {}
        }
    }

    let vulkan = probe(Backends::VULKAN);
    let gl = probe(Backends::GL);
    log(format!("Vulkan 适配器：{vulkan:?}"));
    log(format!("GLES 适配器：{gl:?}"));
    if !vulkan.is_empty() {
        Backends::VULKAN
    } else if !gl.is_empty() {
        Backends::GL
    } else {
        // 一个都没探到也别放弃，交给 wgpu 自己再试一次。
        Backends::VULKAN | Backends::GL
    }
}

#[cfg(target_os = "android")]
fn probe(backends: eframe::wgpu::Backends) -> Vec<String> {
    // InstanceDescriptor 没有实现 Default，用 eframe 那份现成配置改后端即可。
    let mut descriptor = gpu_setup().instance_descriptor;
    descriptor.backends = backends;
    descriptor.display = None;
    let instance = eframe::wgpu::Instance::new(descriptor);
    pollster::block_on(instance.enumerate_adapters(backends))
        .into_iter()
        .map(|adapter| {
            let info = adapter.get_info();
            format!(
                "{} / {} / {:?} / driver {}",
                info.backend, info.name, info.device_type, info.driver_info
            )
        })
        .collect()
}

//! 允许在库内部用 `rynthv::` 绝对路径引用自身（app / editor / ui 三个模块
//! 原本在二进制 crate 里，靠 extern prelude 才能这么写）。
extern crate self as rynthv;

pub mod app;
pub mod audio_analysis;
pub mod bundled;
pub mod diagnostics;
pub mod dnni_convert;
pub mod editor;
pub mod formats;
pub mod game;
pub mod midi;
pub mod model;
pub mod platform;
pub mod startup;
pub mod storage;
pub mod synthesis;
pub mod ui;
pub mod voice_package;

#[cfg(target_os = "android")]
pub(crate) mod android_entry;
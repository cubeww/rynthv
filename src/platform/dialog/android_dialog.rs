//! Android 端的文件对话框 / 消息框实现。
//!
//! 上游 `rfd` 没有 Android 后端：桌面实现依赖原生文件对话框，Android 对应的是
//! SAF（Storage Access Framework），必须由 Java 侧 `startActivityForResult` +
//! `onActivityResult` 才能拿到结果，纯 Rust 侧无法同步取得。
//!
//! 所以这里保持与 `rfd` 相同的接口形状：选择器一律返回 `None`（等价于“用户
//! 取消”），消息框返回 `Yes`。RynthV 在 Android 上因此提供手动输入路径的
//! 入口，见 `src/ui/voice_library/paths.rs`。

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct FileDialog {
    pub title: Option<String>,
    pub directory: Option<PathBuf>,
    pub file_name: Option<String>,
    pub filter: Option<(String, Vec<String>)>,
}

impl FileDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn set_directory(mut self, directory: impl AsRef<Path>) -> Self {
        self.directory = Some(directory.as_ref().to_path_buf());
        self
    }

    pub fn set_file_name(mut self, name: impl Into<String>) -> Self {
        self.file_name = Some(name.into());
        self
    }

    pub fn add_filter(mut self, name: impl Into<String>, extensions: &[impl AsRef<str>]) -> Self {
        self.filter = Some((
            name.into(),
            extensions
                .iter()
                .map(|value| value.as_ref().to_string())
                .collect(),
        ));
        self
    }

    /// 本平台是否有原生选择器；UI 据此提示用户改用手动输入路径。
    pub const fn is_available(&self) -> bool {
        false
    }

    pub fn pick_file(self) -> Option<PathBuf> {
        None
    }

    pub fn pick_files(self) -> Option<Vec<PathBuf>> {
        None
    }

    pub fn pick_folder(self) -> Option<PathBuf> {
        None
    }

    pub fn save_file(self) -> Option<PathBuf> {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageButtons {
    Ok,
    OkCancel,
    YesNo,
    YesNoCancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageDialogResult {
    Ok,
    Cancel,
    Yes,
    No,
}

#[derive(Clone, Debug, Default)]
pub struct MessageDialog {
    pub title: Option<String>,
    pub description: Option<String>,
    pub buttons: Option<MessageButtons>,
}

impl MessageDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn set_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn set_buttons(mut self, buttons: MessageButtons) -> Self {
        self.buttons = Some(buttons);
        self
    }

    /// 没有原生消息框：按“继续”返回，避免阻塞现有流程。
    pub fn show(self) -> MessageDialogResult {
        match self.buttons.unwrap_or(MessageButtons::Ok) {
            MessageButtons::YesNo | MessageButtons::YesNoCancel => MessageDialogResult::Yes,
            _ => MessageDialogResult::Ok,
        }
    }
}
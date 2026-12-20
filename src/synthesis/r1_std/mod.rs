//! R1 标准版（STD）单元合成声库：读取与存储单元解码（引擎第一步）。
//!
//! R1 声库由两部分组成：
//! - `master.s5l`：元数据，记录词典音素、每个音节库的单元（syllable）与各音素
//!   的起止时间/交叉淡化长度，以及逐音素的编码/特征向量；
//! - `master.s5d`：存储的 LLSM2 帧参数（基频 f0、脉冲形状 rd、谐波谱包络 vt、
//!   噪声 PSD 与分带包络、可选的原始波形片段等），按单元（unit）分目录索引。
//!
//! 本模块目前提供：元数据与数据文件头解析（供声库页显示自检信息）、
//! `master.s5d` 的单元目录与逐帧解码。单元选择、时长/音高变形与 LLSM2
//! 合成渲染在后续版本接入。

mod data;
mod metadata;
mod reader;

pub use data::{DataBank, DataHeader, Frame, Noise, Wave};
pub use metadata::MetadataHeader;

use std::path::Path;

/// 轻量自检：只读两个文件的文件头，不加载大文件。
/// 返回一行给声库页/日志用的说明；文件不完整时返回 `None`。
pub fn inspect(folder: &Path) -> Option<String> {
    let metadata = MetadataHeader::read(&folder.join("master.s5l"))?;
    let data = DataHeader::read(&folder.join("master.s5d")).ok()?;
    let mut detail = format!(
        "s5l：{} 个音节条目 / {} 组上下文 · 语言 {}/{}",
        metadata.entries, metadata.contexts, metadata.language, metadata.phoneset
    );
    detail.push_str(&format!(
        " · s5d：{} 个单元 · 帧步长 {:.1} ms · 谐波上限 {} · 噪声带宽 {} · 噪声 {} bin · 采样率 {} Hz",
        data.units,
        f64::from(data.hop) * 1000.0,
        data.harmonics,
        data.bands(),
        data.bins,
        (f64::from(data.nyquist) * 2.0).round() as u32
    ));
    if data.timbre {
        detail.push_str(" · 含音色变换表");
    }
    Some(detail)
}

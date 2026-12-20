//! `master.s5l` 文件头解析（只读开头的身份与语言字段）。

use std::fs::File;
use std::io::Read;
use std::path::Path;

use super::reader::Reader;

pub struct MetadataHeader {
    pub entries: usize,
    pub contexts: usize,
    pub language: String,
    pub phoneset: String,
    pub flags: [u8; 4],
}

impl MetadataHeader {
    pub fn read(path: &Path) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let mut bytes = vec![0u8; 1024];
        let read = file.read(&mut bytes).ok()?;
        bytes.truncate(read);
        let mut r = Reader::new(&bytes);
        if r.take(4)? != b"s5l " || r.u32()? != 3 {
            return None;
        }
        r.skip(24)?;
        let entries = r.u32()? as usize;
        let contexts = r.u32()? as usize;
        if entries > 1_000_000 || contexts > 1_000_000 {
            return None;
        }
        let language = r.name()?;
        let phoneset = r.name()?;
        let flags: [u8; 4] = r.take(4)?.try_into().ok()?;
        if flags.iter().any(|byte| *byte > 1) {
            return None;
        }
        Some(Self {
            entries,
            contexts,
            language,
            phoneset,
            flags,
        })
    }
}

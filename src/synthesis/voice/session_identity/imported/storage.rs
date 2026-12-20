//! Bounded context reads and serialized, atomic updates of the owned store.

use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};

use zeroize::Zeroizing;

use super::{Context, Result, VoiceContext, VoiceError, location};

const MAX_CONTEXT_BYTES: u64 = 1024 * 1024;

pub(super) fn load_saved(path: &Path) -> Result<Option<Context>> {
    let file = match location::open_read(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    location::verify(&file, path)?;
    decode(file).map(Some)
}

pub(super) fn load_source(path: &Path) -> Result<Context> {
    // The source is explicitly chosen by the user; it may live anywhere and
    // may be a link. Only our own destination is subject to location checks.
    decode(File::open(path)?)
}

fn decode(file: File) -> Result<Context> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_CONTEXT_BYTES {
        return Err(VoiceError::new(
            "模型上下文必须是大小不超过 1 MiB 的 JSON 文件。",
        ));
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX_CONTEXT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONTEXT_BYTES {
        return Err(VoiceError::new("模型上下文文件超过 1 MiB 大小限制。"));
    }
    // serde diagnostics may include a source value. Never expose them because
    // this document contains model conditions, not public project metadata.
    let context: Context = serde_json::from_slice(&bytes).map_err(|_| {
        let preview = String::from_utf8_lossy(&bytes[..bytes.len().min(8192)]);
        if preview.contains("\"voices\"") {
            VoiceError::new("模型上下文文件格式无效：voices 数组里的记录字段不对（需要 voiceName、modelVersion、identity）。")
        } else if preview.contains("\"vendor\"") && preview.contains("\"name\"") {
            VoiceError::new("这是 SV2 声库的元数据文件（databases/meta/*.json），不是模型上下文。上下文文件形如 {\"voices\":[{\"voiceName\":\"…\",\"modelVersion\":2,\"identity\":123…}]}。")
        } else if preview.trim_start().starts_with('[') || preview.trim_start().starts_with('"') {
            VoiceError::new("模型上下文文件格式无效：需要 {\"voices\": […]} 这样的对象。")
        } else {
            VoiceError::new("模型上下文文件格式无效：不是 JSON，或者字段不对。")
        }
    })?;
    super::validate(&context)?;
    Ok(context)
}

pub(super) fn save(path: &Path, entry: VoiceContext) -> Result<()> {
    let directory = path.parent().expect("context has its RynthV directory");
    fs::create_dir_all(directory)?;
    // Lock a stable sibling because the destination is atomically replaced.
    // The guard stays alive through the entire read/merge/write transaction.
    let lock_path = path.with_extension("lock");
    let context_lock = location::open_lock(&lock_path)?;
    location::verify(&context_lock, &lock_path)?;
    context_lock.lock()?;
    let mut context = load_saved(path)?.unwrap_or_default();
    if let Some(existing) = context.voices.iter_mut().find(|existing| {
        existing.voice_name == entry.voice_name && existing.model_version == entry.model_version
    }) {
        *existing = entry;
    } else {
        context.voices.push(entry);
    }
    let bytes = Zeroizing::new(
        serde_json::to_vec_pretty(&context).map_err(|_| VoiceError::new("无法编码模型上下文。"))?,
    );
    if bytes.len() as u64 > MAX_CONTEXT_BYTES {
        return Err(VoiceError::new("模型上下文文件超过 1 MiB 大小限制。"));
    }
    let temporary = directory.join(format!("context-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = location::create_temporary(&temporary)?;
        location::verify(&file, &temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        replace(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(windows)]
fn replace(source: &Path, target: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(source: *const u16, target: *const u16, flags: u32) -> i32;
    }

    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let target: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: Both strings are NUL-terminated and alive for the call. Replacing
    // only our own context file atomically avoids exposing a partial import.
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0x1 | 0x8) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace(source: &Path, target: &Path) -> Result<()> {
    fs::rename(source, target)?;
    // Persist the rename as well as the file contents on Unix filesystems.
    File::open(target.parent().expect("context has a parent directory"))?.sync_all()?;
    Ok(())
}

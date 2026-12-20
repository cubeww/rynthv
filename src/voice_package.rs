//! 声库包安装：`.svpk` / `.sfpk`（本质是 zip）解压到 Voices 下。
//!
//! 官方包动辄几百 MB 到 1 GB 以上，整包读进内存会直接把手机撑爆，所以这里
//! 全程按偏移流式读取：读中央目录 → 逐条 seek 到本地头 → 边解压边写盘。
//! 另外兼容：
//! - 安装器前缀（zip 前面垫了一段 exe/脚本，中央目录偏移相对 zip 起点）
//! - Zip64（大于 4 GB，或条目数超过 65535）
//! - 压缩方式 0（store）与 8（deflate）
//! - 非 UTF-8 文件名（GBK 回退）

use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use flate2::read::DeflateDecoder;

const EOCD_SIG: [u8; 4] = *b"PK\x05\x06";
const ZIP64_LOCATOR_SIG: [u8; 4] = *b"PK\x06\x07";
const ZIP64_EOCD_SIG: [u8; 4] = *b"PK\x06\x06";
const CENTRAL_SIG: [u8; 4] = *b"PK\x01\x02";
const LOCAL_SIG: [u8; 4] = *b"PK\x03\x04";

/// 中央目录最多吃这么多内存（声库包的目录通常只有几 KB）。
const DIRECTORY_LIMIT: u64 = 64 * 1024 * 1024;
/// 找结尾记录时从文件尾部回看的长度（注释最长 64 KB，再加 Zip64 记录）。
const TAIL_WINDOW: u64 = 256 * 1024;
/// 逐条解压时的缓冲大小。
const CHUNK: usize = 256 * 1024;

/// 安装一个声库包；返回安装后的目录。`on_progress` 会拿到已解压/总字节数。
pub fn install(
    package: &Path,
    voices_root: &Path,
    on_progress: &dyn Fn(u64, u64),
) -> Result<PathBuf, String> {
    let mut archive = Archive::open(package)?;
    if archive.entries.is_empty() {
        return Err("这个包里没有文件（不是声库包？）".into());
    }
    let total: u64 = archive.entries.iter().map(|entry| entry.size).sum();
    on_progress(0, total);
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!(
        "声库包：{} 个条目，共 {:.0} MB，前缀修正 {} 字节",
        archive.entries.len(),
        total as f64 / (1024.0 * 1024.0),
        archive.prefix
    ));

    let stem = package
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("声库")
        .to_string();
    fs::create_dir_all(voices_root).map_err(|error| format!("建不了 Voices 目录：{error}"))?;

    let staging = voices_root.join(format!(".installing-{stem}"));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging).map_err(|error| format!("建不了临时目录：{error}"))?;

    let entries = std::mem::take(&mut archive.entries);
    let mut done = 0u64;
    let mut extracted = 0usize;
    for entry in &entries {
        let Some(relative) = safe_relative(&entry.name) else {
            continue;
        };
        let target = staging.join(&relative);
        if let Some(parent) = target.parent() {
            if let Err(error) = fs::create_dir_all(parent) {
                let _ = fs::remove_dir_all(&staging);
                return Err(format!("建目录失败：{error}"));
            }
        }
        if let Err(error) = copy_entry(
            &mut archive.file,
            archive.len,
            entry,
            &target,
            &mut done,
            total,
            on_progress,
        ) {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
        extracted += 1;
    }
    if extracted == 0 {
        let _ = fs::remove_dir_all(&staging);
        return Err("包里没有可解出的文件".into());
    }
    on_progress(done, total);

    // 找到真正含 .nofs 的那一层；声库包一般是 sv1-名字-版本-UUID/voice.nofs。
    let Some(payload) = find_voice_root(&staging) else {
        let _ = fs::remove_dir_all(&staging);
        return Err("包里没有找到 voice.nofs，这不是可用的声库包（可能是不支持的版本）".into());
    };
    let final_dir = unique_directory(voices_root, &stem);
    let moved = if payload == staging {
        fs::rename(&staging, &final_dir)
    } else {
        let result = fs::rename(&payload, &final_dir);
        let _ = fs::remove_dir_all(&staging);
        result
    };
    moved.map_err(|error| format!("搬不动目录：{error}"))?;
    Ok(final_dir)
}

/// 包里写进路径的相对路径（挡掉绝对路径和 `..`）。
fn safe_relative(name: &str) -> Option<PathBuf> {
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(':') {
        return None;
    }
    // 打包工具顺手塞进包的垃圾目录。
    if normalized.starts_with("__MACOSX/") || normalized.starts_with("._") {
        return None;
    }
    let mut path = PathBuf::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            continue;
        }
        path.push(part);
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

/// 找出直接含 `.nofs` 文件的目录；没有 nofs 时也接受 SV2 的数据库目录
/// （版本子目录里放 `.dnni` 模型，返回版本目录的上一级）。
fn find_voice_root(root: &Path) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    let mut dnni_parent: Option<PathBuf> = None;
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                subdirs.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("nofs"))
            {
                return Some(directory.clone());
            } else if dnni_parent.is_none()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("dnni"))
            {
                let parent = directory.clone();
                let version_named = parent
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.parse::<u32>().is_ok());
                dnni_parent = Some(if version_named {
                    parent
                        .parent()
                        .filter(|grand| grand.starts_with(root) && *grand != root)
                        .map(Path::to_owned)
                        .unwrap_or(parent)
                } else {
                    parent
                });
            }
        }
        stack.extend(subdirs);
    }
    dnni_parent
}

fn unique_directory(root: &Path, stem: &str) -> PathBuf {
    let mut candidate = root.join(stem);
    let mut index = 2;
    while candidate.exists() {
        candidate = root.join(format!("{stem} ({index})"));
        index += 1;
    }
    candidate
}

/// 极简 zip 目录：只读中央目录里的名字与偏移，解压时按偏移流式读。
struct Archive {
    file: File,
    len: u64,
    entries: Vec<Entry>,
    /// 安装器垫在 zip 前面的字节数（正常包是 0）。
    prefix: i64,
}

struct Entry {
    name: String,
    method: u16,
    flags: u16,
    compressed: u64,
    size: u64,
    offset: u64,
}

impl Archive {
    /// 打开包并解析中央目录，同时算出安装器前缀造成的偏移修正量。
    fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|error| format!("读不了文件：{error}"))?;
        let len = file
            .metadata()
            .map_err(|error| format!("读不了文件大小：{error}"))?
            .len();
        if len < 22 {
            return Err("这不是 zip 包（文件太小）".into());
        }

        let window = len.min(TAIL_WINDOW);
        let mut tail = vec![0u8; window as usize];
        file.seek(SeekFrom::Start(len - window))
            .map_err(|error| format!("读不了文件：{error}"))?;
        file.read_exact(&mut tail)
            .map_err(|error| format!("读不了文件：{error}"))?;

        let eocd = find_eocd(&tail).ok_or("这不是 zip 包（找不到目录结尾标记）")?;
        let eocd_abs = len - window + eocd as u64;

        let mut count = u16_at(&tail, eocd + 10).ok_or("zip 目录被截断")? as u64;
        let mut cd_size = u32_at(&tail, eocd + 12).ok_or("zip 目录被截断")? as u64;
        let mut cd_offset = u32_at(&tail, eocd + 16).ok_or("zip 目录被截断")? as u64;
        let mut directory_end = eocd_abs;

        // Zip64：三个字段任一撑满就翻到 Zip64 结尾记录取真值。
        if count == 0xffff || cd_size == 0xffff_ffff || cd_offset == 0xffff_ffff {
            let record = find_zip64_end(&mut file, &tail, len - window, eocd, eocd_abs)?;
            count = read_u64(&mut file, record + 32)?;
            cd_size = read_u64(&mut file, record + 40)?;
            cd_offset = read_u64(&mut file, record + 48)?;
            directory_end = record;
        }
        if count == 0 || cd_size == 0 {
            return Err("这个包里没有文件".into());
        }

        // 中央目录紧贴在结尾记录（或 Zip64 结尾记录）之前，用它反推真实起点；
        // 起点与记录里的 cd_offset 差值就是安装器垫在 zip 前面的前缀长度。
        let start = directory_end
            .checked_sub(cd_size)
            .ok_or("zip 目录大小异常")?;
        let (cd_start, base) = match read_sig(&mut file, start, directory_end)? {
            Some(sig) if sig == CENTRAL_SIG => (start, start as i64 - cd_offset as i64),
            _ => {
                // 少数包在目录和结尾记录之间还有数字签名，往后挪一点再试。
                let found = scan_for(&mut file, start, directory_end, &CENTRAL_SIG)
                    .ok_or("zip 目录结构异常（找不到中央目录）")?;
                (found, found as i64 - cd_offset as i64)
            }
        };

        let read = cd_size.min(DIRECTORY_LIMIT) as usize;
        let mut directory = vec![0u8; read];
        file.seek(SeekFrom::Start(cd_start))
            .map_err(|error| format!("读不了中央目录：{error}"))?;
        file.read_exact(&mut directory)
            .map_err(|error| format!("读不了中央目录：{error}"))?;
        let entries = read_entries(&directory, count, base)?;
        Ok(Self {
            file,
            len,
            entries,
            prefix: base,
        })
    }
}

fn read_entries(bytes: &[u8], count: u64, base: i64) -> Result<Vec<Entry>, String> {
    let mut files = Vec::new();
    let mut cursor = 0usize;
    for _ in 0..count {
        if bytes.get(cursor..cursor + 4) != Some(&CENTRAL_SIG) {
            // 目录里能读多少算多少，别因为末尾一条坏项整包失败。
            break;
        }
        let flags = u16_at(bytes, cursor + 8).ok_or("zip 目录项被截断")?;
        let method = u16_at(bytes, cursor + 10).ok_or("zip 目录项被截断")?;
        let mut compressed = u32_at(bytes, cursor + 20).ok_or("zip 目录项被截断")? as u64;
        let mut size = u32_at(bytes, cursor + 24).ok_or("zip 目录项被截断")? as u64;
        let name_len = u16_at(bytes, cursor + 28).ok_or("zip 目录项被截断")? as usize;
        let extra_len = u16_at(bytes, cursor + 30).ok_or("zip 目录项被截断")? as usize;
        let comment_len = u16_at(bytes, cursor + 32).ok_or("zip 目录项被截断")? as usize;
        let mut offset = u32_at(bytes, cursor + 42).ok_or("zip 目录项被截断")? as u64;
        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        let extra_end = name_end + extra_len;
        if extra_end > bytes.len() {
            break;
        }
        let name = decode_name(&bytes[name_start..name_end], flags);
        // Zip64 扩展字段：0x0001，字段顺序是 size、compressed、offset。
        if size == 0xffff_ffff || compressed == 0xffff_ffff || offset == 0xffff_ffff {
            let mut at = name_end;
            while at + 4 <= extra_end {
                let tag = u16_at(bytes, at).unwrap_or(0);
                let len = u16_at(bytes, at + 2).unwrap_or(0) as usize;
                if tag == 0x0001 {
                    let mut field = at + 4;
                    let limit = (at + 4 + len).min(extra_end);
                    if size == 0xffff_ffff && field + 8 <= limit {
                        size = u64_at(bytes, field).unwrap_or(0);
                        field += 8;
                    }
                    if compressed == 0xffff_ffff && field + 8 <= limit {
                        compressed = u64_at(bytes, field).unwrap_or(0);
                        field += 8;
                    }
                    if offset == 0xffff_ffff && field + 8 <= limit {
                        offset = u64_at(bytes, field).unwrap_or(0);
                    }
                    break;
                }
                at += 4 + len;
            }
        }
        cursor = extra_end + comment_len;
        if name.ends_with('/') || name.ends_with('\\') {
            continue;
        }
        let adjusted = offset as i64 + base;
        if adjusted < 0 {
            return Err("zip 目录偏移为负（前缀修正失败）".into());
        }
        files.push(Entry {
            name,
            method,
            flags,
            compressed,
            size,
            offset: adjusted as u64,
        });
    }
    Ok(files)
}

/// 从尾部倒着找结尾记录；要求「注释长度正好补到文件末尾」，避免撞到注释里的假标记。
fn find_eocd(tail: &[u8]) -> Option<usize> {
    let last = tail.len().checked_sub(22)?;
    (0..=last).rev().find(|&at| {
        tail[at..at + 4] == EOCD_SIG
            && u16_at(tail, at + 20).is_some_and(|comment| at + 22 + comment as usize == tail.len())
    })
}

/// 找 Zip64 结尾记录，返回它的绝对位置。
fn find_zip64_end(
    file: &mut File,
    tail: &[u8],
    tail_start: u64,
    eocd: usize,
    eocd_abs: u64,
) -> Result<u64, String> {
    let missing = || "Zip64 目录结构异常（找不到 Zip64 结尾记录）".to_string();
    // 定位器紧贴在普通结尾记录之前；结尾记录落在回看窗口外时单独补读一小段。
    let (buffer, base) = if eocd >= 20 {
        (tail[..eocd].to_vec(), tail_start)
    } else {
        let size = eocd_abs.min(4096);
        let mut buffer = vec![0u8; size as usize];
        file.seek(SeekFrom::Start(eocd_abs - size))
            .map_err(|error| format!("读不了文件：{error}"))?;
        file.read_exact(&mut buffer)
            .map_err(|error| format!("读不了文件：{error}"))?;
        (buffer, eocd_abs - size)
    };
    let local = (eocd_abs.checked_sub(20).ok_or_else(missing)? - base) as usize;
    if buffer.get(local..local + 4) != Some(&ZIP64_LOCATOR_SIG) {
        return Err(missing());
    }
    // 记录就在定位器之前；扩展数据区可能让它比 56 字节长，往前多找一点。
    let from = local.saturating_sub(4096);
    let record = (from..local)
        .rev()
        .find(|&at| buffer[at..at + 4] == ZIP64_EOCD_SIG)
        .ok_or_else(missing)?;
    Ok(base + record as u64)
}

fn read_u64(file: &mut File, at: u64) -> Result<u64, String> {
    let mut buffer = [0u8; 8];
    file.seek(SeekFrom::Start(at))
        .map_err(|error| format!("读不了文件：{error}"))?;
    file.read_exact(&mut buffer)
        .map_err(|error| format!("读不了文件：{error}"))?;
    Ok(u64::from_le_bytes(buffer))
}

/// 读 [at, limit) 开头的 4 字节签名；越界返回 None。
fn read_sig(file: &mut File, at: u64, limit: u64) -> Result<Option<[u8; 4]>, String> {
    if at + 4 > limit {
        return Ok(None);
    }
    let mut buffer = [0u8; 4];
    file.seek(SeekFrom::Start(at))
        .map_err(|error| format!("读不了文件：{error}"))?;
    if file.read_exact(&mut buffer).is_err() {
        return Ok(None);
    }
    Ok(Some(buffer))
}

/// 在 [from, to) 里逐字节找签名（只在目录边界对不上时用）。
fn scan_for(file: &mut File, from: u64, to: u64, sig: &[u8; 4]) -> Option<u64> {
    if to <= from {
        return None;
    }
    let size = (to - from).min(1024 * 1024) as usize;
    let mut buffer = vec![0u8; size];
    file.seek(SeekFrom::Start(from)).ok()?;
    file.read_exact(&mut buffer).ok()?;
    (0..buffer.len().saturating_sub(3)).find_map(|at| (buffer[at..at + 4] == *sig).then_some(from + at as u64))
}

/// 把一条条目解到目标文件，全程流式，不把包读进内存。
fn copy_entry(
    file: &mut File,
    len: u64,
    entry: &Entry,
    target: &Path,
    done: &mut u64,
    total: u64,
    on_progress: &dyn Fn(u64, u64),
) -> Result<(), String> {
    if entry.flags & 1 != 0 {
        return Err(format!(
            "{} 在包里是加密的，解不开（需要先在其他地方安装好再拷贝目录）",
            entry.name
        ));
    }
    if entry.offset + 30 > len {
        return Err(format!("{} 的本地头越界", entry.name));
    }
    let mut header = [0u8; 30];
    file.seek(SeekFrom::Start(entry.offset))
        .map_err(|error| format!("读不了 {}：{error}", entry.name))?;
    file.read_exact(&mut header)
        .map_err(|error| format!("读不了 {}：{error}", entry.name))?;
    if header[..4] != LOCAL_SIG {
        return Err(format!("{} 的本地头损坏", entry.name));
    }
    let name_len = u16::from_le_bytes([header[26], header[27]]) as u64;
    let extra_len = u16::from_le_bytes([header[28], header[29]]) as u64;
    let data_start = entry.offset + 30 + name_len + extra_len;
    if data_start > len {
        return Err(format!("{} 的数据越界", entry.name));
    }
    file.seek(SeekFrom::Start(data_start))
        .map_err(|error| format!("读不了 {}：{error}", entry.name))?;

    let handle = File::create(target).map_err(|error| format!("写入失败：{error}"))?;
    let mut writer = BufWriter::with_capacity(CHUNK, handle);

    // 有的写入器把长度填 0 放在中央目录里，这时按「读到文件尾」处理。
    let available = len - data_start;
    let take = match (entry.compressed, entry.size) {
        (0, 0) => available,
        (0, size) => size.min(available),
        (compressed, _) => compressed.min(available),
    };

    match entry.method {
        0 => {
            let mut reader = BufReader::with_capacity(CHUNK, file.take(take));
            pump(&mut reader, &mut writer, done, total, on_progress)
                .map_err(|error| format!("{} {error}", entry.name))?;
        }
        8 => {
            let source = BufReader::with_capacity(CHUNK, file.take(take));
            let mut reader = DeflateDecoder::new(source);
            pump(&mut reader, &mut writer, done, total, on_progress)
                .map_err(|error| format!("{} 解压失败：{error}", entry.name))?;
        }
        12 | 14 | 93 | 95 | 98 => {
            return Err(format!(
                "{} 用了 bzip2/LZMA/Zstd 压缩（方式 {}），暂时不支持",
                entry.name, entry.method
            ));
        }
        other => {
            return Err(format!("{} 使用了不支持的压缩方式 {other}", entry.name));
        }
    }
    writer
        .flush()
        .map_err(|error| format!("写入失败：{error}"))?;
    Ok(())
}

fn pump<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    done: &mut u64,
    total: u64,
    on_progress: &dyn Fn(u64, u64),
) -> io::Result<()> {
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        writer.write_all(&buffer[..read])?;
        *done += read as u64;
        on_progress(*done, total);
    }
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

fn decode_name(raw: &[u8], flags: u16) -> String {
    if let Ok(text) = std::str::from_utf8(raw) {
        return text.to_string();
    }
    // 非 UTF-8（bit 11 没置、又是中文名）按 GBK 解。
    let _ = flags;
    let (text, _, _) = encoding_rs::GBK.decode(raw);
    text.into_owned()
}
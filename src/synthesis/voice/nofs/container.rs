//! Bounded, read-only access to the NOFS key/value container.
//!
//! Index validation checks record references and complete coverage, without
//! authenticating the hashes or reading private binding values during scans.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use super::super::{Result, VoiceError};

const MAGIC: [u8; 8] = [0x80, 0xf5, 0, 0, 0x0a, 0, 0, 0];
const INDEX_START: usize = 16;
const INDEX_BYTES: usize = 4096;
const RECORDS_START: usize = INDEX_START + INDEX_BYTES;
const INDEX_ENTRIES_START: usize = INDEX_START + 6;
const INDEX_FOOTER: usize = RECORDS_START - 4;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_METADATA_BYTES: usize = 64 * 1024;

#[derive(Clone)]
pub(in crate::synthesis::voice) struct NofsRecord {
    pub key: Vec<u8>,
    pub range: Range<u64>,
}

pub(in crate::synthesis::voice) struct NofsArchive {
    pub path: PathBuf,
    pub length: u64,
    pub records: Vec<NofsRecord>,
    file: File,
}

/// 解析结果缓存：同一个文件（路径 + 大小 + 修改时间不变）只解析一次。
/// 声库列表刷新会反复扫同一批文件，SHIAN 这种几百 MB 的库每次重解析太贵，
/// 而且会把结构提示刷成几万行日志。
type RecordCache = HashMap<(PathBuf, u64, u128), Arc<Vec<NofsRecord>>>;
static CACHE: OnceLock<Mutex<RecordCache>> = OnceLock::new();

/// 每次解析允许写多少行「结构提示」，其余折叠成一行汇总。
static NOTE_BUDGET: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static NOTE_SKIPPED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const NOTE_LIMIT: usize = 12;

fn reset_notes() {
    NOTE_BUDGET.store(NOTE_LIMIT, std::sync::atomic::Ordering::Relaxed);
    NOTE_SKIPPED.store(0, std::sync::atomic::Ordering::Relaxed);
}

fn flush_notes() {
    let skipped = NOTE_SKIPPED.swap(0, std::sync::atomic::Ordering::Relaxed);
    if skipped > 0 {
        note_direct(format!("还有 {skipped} 条同类结构提示已省略"));
    }
}

impl NofsArchive {
    pub fn open(path: &Path) -> Result<Self> {
        reset_notes();
        let archive = Self::open_inner(path);
        flush_notes();
        archive
    }

    fn open_inner(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let metadata = file.metadata()?;
        let length = metadata.len();
        if !metadata.is_file() || !(RECORDS_START as u64..=MAX_FILE_BYTES).contains(&length) {
            return Err(VoiceError::new("Invalid NOFS file size or file type"));
        }
        if length > 0 {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |elapsed| elapsed.as_nanos());
            let key = (path.to_owned(), length, modified);
            if let Some(cached) = CACHE
                .get_or_init(Default::default)
                .lock()
                .ok()
                .and_then(|cache| cache.get(&key).cloned())
            {
                return Ok(Self {
                    path: path.to_owned(),
                    length,
                    records: (*cached).clone(),
                    file,
                });
            }
        }
        let header = read_array::<RECORDS_START>(&mut file, 0)?;
        if header[..8] != MAGIC {
            return Err(VoiceError::new("Invalid NOFS signature"));
        }
        // 头部里写的长度不一定等于文件大小：有些声库（同一批 SV1 标准版 / 精简版）
        // 尾部带填充或截断，按声明值一刀切会让整库不可用。这里只把它当提示，
        // 真正可读的范围用「声明值 ∩ 实际大小」，越界就退回实际大小。
        let declared = u64::from_le_bytes(header[8..16].try_into().expect("eight bytes"));
        // 一律以真实文件大小为准：记录链自带长度，走到头自然停，尾部残留的填充
        // 会被当成链尾忽略。头部声明值只在日志里提示，不参与截断。
        let limit = length;
        if declared != length {
            note(format!(
                "NOFS 头部声明 {declared} 字节，实际 {length} 字节，按实际大小读取"
            ));
        }
        // 索引块只是加速表，不同声库库的写法不统一，只校验、不据此拒绝加载。
        if header[16..20] != (INDEX_BYTES as u32).to_le_bytes()
            || header[20..22] != 0x1000u16.to_le_bytes()
            || header[INDEX_FOOTER..RECORDS_START] != (INDEX_BYTES as u32).to_le_bytes()
        {
            note("NOFS 索引块布局与标准不同，忽略索引，按记录链读取".to_string());
        }
        // 索引块：键哈希 → 偏移。不同版本的写法并不统一，这里不拿它判定
        // 库是否合法，只在记录链断掉时当「恢复点」用（SHIAN 这类库中间会
        // 夹一段非记录数据，靠它才能接着往下读）。
        let index_offsets = parse_index(&header, limit);
        let mut keys = HashSet::new();
        let mut records = Vec::new();
        let mut key_bytes = 0usize;

        // 记录区起点：标准布局是 4112。有些包（老版本 / 转换工具产物）不是，
        // 这时扫一段找第一条自洽的记录。
        let mut offset = RECORDS_START as u64;
        if parse_record(&mut file, offset, limit)?.is_none() {
            if let Some(found) = scan_start(&mut file, limit)? {
                note(format!("NOFS 记录区起点不是 {offset}，改从 {found} 读取"));
                offset = found;
            }
        }

        let mut recovered = 0usize;
        loop {
            if offset + 16 > limit {
                break;
            }
            match parse_record(&mut file, offset, limit)? {
                Some(record) => {
                    key_bytes += record.key.len();
                    if key_bytes > MAX_METADATA_BYTES {
                        note("NOFS 键名总量超出上限，停止解析".to_string());
                        break;
                    }
                    if record.value_end > record.start {
                        if keys.insert(record.key.clone()) {
                            records.push(NofsRecord {
                                key: record.key,
                                range: record.start..record.value_end,
                            });
                        } else {
                            note(format!(
                                "NOFS 记录 {} 重复，保留第一条",
                                String::from_utf8_lossy(&record.key)
                            ));
                        }
                    } else {
                        // 这几个空记录每个声库都有一份，日志里说一次就够，不要每次扫描刷一遍。
                        note_once(format!(
                            "NOFS 记录 {} 没有有效数据，跳过",
                            String::from_utf8_lossy(&record.key)
                        ));
                    }
                    offset = record.end;
                }
                None => {
                    // 链断了：拿索引里下一个偏移接着读。
                    let next = index_offsets
                        .iter()
                        .copied()
                        .find(|&candidate| candidate > offset && candidate + 16 <= limit);
                    match next {
                        Some(candidate) => {
                            recovered += 1;
                            offset = candidate;
                        }
                        None => {
                            note(format!(
                                "NOFS 记录链在偏移 {offset} 处结束，余下 {} 字节忽略",
                                limit - offset
                            ));
                            break;
                        }
                    }
                }
            }
        }
        if recovered > 0 {
            note(format!("NOFS 记录链中断 {recovered} 次，已用索引跳过坏块"));
        }
        // 链中间有断点（或被垃圾数据截停）时，用「严格自洽」重扫一遍：
        // 记录长度、值长度、尾校验值三处必须完全对得上，误判率极低。
        if (recovered > 0 || limit.saturating_sub(offset) > 4 * 1024 * 1024)
            && let Some(scanned) = strict_scan(&mut file, limit)?
            && scanned.len() > records.len()
        {
            note(format!(
                "NOFS 结构链不可靠，改用严格扫描（{} 条记录）",
                scanned.len()
            ));
            records = scanned;
        }
        if records.is_empty() {
            if length < 1024 * 1024 {
                return Err(VoiceError::new(format!(
                    "这个声库文件不完整（只有 {} KB），正常声库通常是几十到几百 MB",
                    length / 1024
                )));
            }
            return Err(VoiceError::new("NOFS file has no records"));
        }
        if let Ok(modified) = file.metadata().and_then(|m| m.modified()) {
            if let Ok(elapsed) = modified.duration_since(std::time::UNIX_EPOCH) {
                let key = (path.to_owned(), length, elapsed.as_nanos());
                if let Ok(mut cache) = CACHE.get_or_init(Default::default).lock() {
                    if cache.len() > 32 {
                        cache.clear();
                    }
                    cache.insert(key, Arc::new(records.clone()));
                }
            }
        }
        if file.metadata()?.len() != length {
            return Err(VoiceError::new("NOFS file changed while reading its index"));
        }
        Ok(Self {
            path: path.to_owned(),
            length,
            records,
            file,
        })
    }

    /// Read a complete value only after its caller supplies an explicit bound.
    pub fn read(&mut self, index: usize, max_bytes: usize) -> Result<Vec<u8>> {
        let range = self.record_range(index)?;
        let length = usize::try_from(range.end - range.start)
            .map_err(|_| VoiceError::new("NOFS value exceeds addressable memory"))?;
        if length > max_bytes {
            return Err(VoiceError::new("NOFS value exceeds requested read limit"));
        }
        self.read_value(range.start, length)
    }

    /// Inspect magic or public metadata without loading model weight payloads.
    pub fn prefix(&mut self, index: usize, max_bytes: usize) -> Result<Vec<u8>> {
        if max_bytes > MAX_METADATA_BYTES {
            return Err(VoiceError::new("NOFS prefix exceeds metadata read limit"));
        }
        let range = self.record_range(index)?;
        let length = (range.end - range.start).min(max_bytes as u64) as usize;
        self.read_value(range.start, length)
    }

    fn record_range(&self, index: usize) -> Result<Range<u64>> {
        self.records
            .get(index)
            .map(|record| record.range.clone())
            .ok_or_else(|| VoiceError::new("Unknown NOFS record index"))
    }

    fn read_value(&mut self, offset: u64, length: usize) -> Result<Vec<u8>> {
        if self.file.metadata()?.len() != self.length {
            return Err(VoiceError::new("NOFS file size changed after inventory"));
        }
        self.file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0; length];
        self.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}

fn parse_index(header: &[u8; RECORDS_START], file_length: u64) -> Vec<u64> {
    // 只收集落在记录区的偏移，重复/越界/零填充一律忽略。
    let mut offsets = Vec::new();
    let mut offset = INDEX_ENTRIES_START;
    while offset + 12 <= INDEX_FOOTER {
        let entry = &header[offset..offset + 12];
        if entry.iter().all(|byte| *byte == 0) {
            break;
        }
        let record_offset = u64::from_le_bytes(entry[4..12].try_into().expect("eight bytes"));
        if (RECORDS_START as u64..file_length).contains(&record_offset) {
            offsets.push(record_offset);
        }
        offset += 12;
    }
    offsets.sort_unstable();
    offsets.dedup();
    offsets
}

/// 一条记录头解析出来的结果。
struct RawRecord {
    key: Vec<u8>,
    start: u64,
    value_end: u64,
    end: u64,
}

/// 解析偏移处的一条记录；结构不自洽返回 `None`。
fn parse_record(file: &mut File, offset: u64, limit: u64) -> Result<Option<RawRecord>> {
    if offset + 16 > limit {
        return Ok(None);
    }
    let header = read_array::<8>(file, offset)?;
    let record_bytes = u32::from_le_bytes(header[..4].try_into().expect("four bytes")) as u64;
    let key_length = u16::from_le_bytes(header[6..8].try_into().expect("two bytes")) as usize;
    // 记录长度必须罩得住头 + 键 + 值 + 尾校验，且不越过文件。
    if record_bytes < 16 + key_length as u64
        || record_bytes > MAX_FILE_BYTES
        || offset + record_bytes > limit
        || key_length > 4096
    {
        return Ok(None);
    }
    let mut key = vec![0; key_length];
    file.seek(SeekFrom::Start(offset + 8))?;
    file.read_exact(&mut key)?;
    let value_length =
        u32::from_le_bytes(read_array::<4>(file, offset + 8 + key_length as u64)?) as u64;
    let end = offset + record_bytes;
    if record_bytes != 16 + key_length as u64 + value_length {
        note(format!(
            "NOFS 记录 {} 声明的值长度与实际记录长度不一致，按记录长度为界",
            String::from_utf8_lossy(&key)
        ));
    }
    if u32::from_le_bytes(read_array::<4>(file, end - 4)?) as u64 != record_bytes {
        note(format!(
            "NOFS 记录 {} 尾部校验值不符，忽略校验继续",
            String::from_utf8_lossy(&key)
        ));
    }
    let start = offset + 12 + key_length as u64;
    Ok(Some(RawRecord {
        key,
        start,
        value_end: end.saturating_sub(4),
        end,
    }))
}

/// 从文件里读一个 u32（用于越界记录的值长度 / 尾部校验值）。
fn read_u32_at(file: &mut File, offset: u64) -> Result<u32> {
    Ok(u32::from_le_bytes(read_array::<4>(file, offset)?))
}

/// 全文件严格扫描：只认「记录长度 = 16 + 键长 + 值长」且尾部校验值也相等的头。
/// 用于记录链被中间垃圾截断的库（SHIAN 这类），能跳过坏块直接捞回真记录。
fn strict_scan(file: &mut File, limit: u64) -> Result<Option<Vec<NofsRecord>>> {
    const CHUNK: usize = 4 * 1024 * 1024;
    const OVERLAP: usize = 1024 * 1024;
    let mut found: Vec<(u64, u64)> = Vec::new();
    let mut start = 0u64;
    let mut buffer = vec![0u8; CHUNK + OVERLAP];
    file.seek(SeekFrom::Start(0))?;
    let mut filled = 0usize;
    loop {
        let want = buffer.len() - filled;
        if want == 0 {
            break;
        }
        let read = file.read(&mut buffer[filled..filled + want])?;
        filled += read;
        if filled < 16 {
            break;
        }
        // 在本段里找自洽记录头。
        let base = start;
        let mut cursor = 0usize;
        while cursor + 16 <= filled {
            let head = &buffer[cursor..cursor + 8];
            let record_bytes = u32::from_le_bytes(head[..4].try_into().expect("four")) as u64;
            let kind = u16::from_le_bytes(head[4..6].try_into().expect("two"));
            let key_length = u16::from_le_bytes(head[6..8].try_into().expect("two")) as usize;
            let absolute = base + cursor as u64;
            let plausible = kind <= 2
                && (1..=512).contains(&key_length)
                && record_bytes >= 16 + key_length as u64
                && absolute + record_bytes <= limit;
            // 值长度和尾部校验值可能落在本段缓冲之外（模型记录动辄几十 MB），
            // 越界的部分回文件里读，绝不能直接切 buffer（会 panic）。
            let value_at = cursor + 8 + key_length;
            let end = cursor + record_bytes as usize;
            let value_length = if value_at + 4 <= filled {
                Some(u32::from_le_bytes(
                    buffer[value_at..value_at + 4].try_into().expect("four"),
                ) as u64)
            } else if value_at as u64 + 4 <= limit {
                Some(u64::from(read_u32_at(file, absolute + 8 + key_length as u64)?))
            } else {
                None
            };
            let tail_ok = if end <= filled {
                u32::from_le_bytes(buffer[end - 4..end].try_into().expect("four")) as u64
                    == record_bytes
            } else if absolute + record_bytes >= 4 {
                u64::from(read_u32_at(file, absolute + record_bytes - 4)?) == record_bytes
            } else {
                false
            };
            if plausible
                && let Some(value_length) = value_length
                && record_bytes == 16 + key_length as u64 + value_length
                && tail_ok
            {
                found.push((absolute, record_bytes));
                cursor = end;
                continue;
            }
            cursor += 1;
        }
        if read == 0 {
            break;
        }
        // 上面可能为了越界记录回文件读过字节，把位置摆回本段末尾再继续。
        file.seek(SeekFrom::Start(base + filled as u64))?;
        // 保留尾部重叠，避免记录头被切在两段之间。
        if filled == buffer.len() {
            let keep = OVERLAP.min(filled);
            buffer.copy_within(filled - keep..filled, 0);
            start += (filled - keep) as u64;
            filled = keep;
        }
    }
    if found.is_empty() {
        return Ok(None);
    }
    found.sort_unstable();
    let mut records = Vec::new();
    let mut keys = HashSet::new();
    let mut end_of_previous = 0u64;
    for (offset, record_bytes) in found {
        if offset < end_of_previous {
            continue;
        }
        end_of_previous = offset + record_bytes;
        let key_length = u16_at_offset(file, offset + 6)? as usize;
        if key_length == 0 || key_length > 512 {
            continue;
        }
        let mut key = vec![0; key_length];
        file.seek(SeekFrom::Start(offset + 8))?;
        file.read_exact(&mut key)?;
        if !keys.insert(key.clone()) {
            continue;
        }
        records.push(NofsRecord {
            key,
            range: offset + 12 + key_length as u64..offset + record_bytes - 4,
        });
    }
    Ok((!records.is_empty()).then_some(records))
}

fn u16_at_offset(file: &mut File, offset: u64) -> Result<u16> {
    let bytes = read_array::<2>(file, offset)?;
    Ok(u16::from_le_bytes(bytes))
}

/// 在前 12 MB 里扫一个可信的记录链起点（要求连续两条记录自洽）。
fn scan_start(file: &mut File, limit: u64) -> Result<Option<u64>> {
    const WINDOW: u64 = 12 * 1024 * 1024;
    let size = limit.min(WINDOW) as usize;
    let mut buffer = vec![0u8; size];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut buffer)?;
    let plausible = |at: usize| -> Option<u64> {
        let head = buffer.get(at..at + 8)?;
        let record_bytes = u32::from_le_bytes(head[..4].try_into().ok()?) as u64;
        let key_length = u16::from_le_bytes(head[6..8].try_into().ok()?) as u64;
        if record_bytes < 16 + key_length
            || record_bytes > limit
            || at as u64 + record_bytes > limit
            || key_length > 4096
        {
            return None;
        }
        let end = at + record_bytes as usize;
        let footer = u32::from_le_bytes(buffer.get(end - 4..end)?.try_into().ok()?);
        (footer as u64 == record_bytes).then_some(record_bytes)
    };
    let mut at = RECORDS_START;
    while at + 16 < buffer.len() {
        if let Some(record_bytes) = plausible(at) {
            let next = at + record_bytes as usize;
            // 链尾（正好到窗口末尾或文件末尾）也算可信。
            if next + 16 > buffer.len() || plausible(next).is_some() {
                return Ok(Some(at as u64));
            }
        }
        at += 4;
    }
    Ok(None)
}

fn read_array<const N: usize>(file: &mut File, offset: u64) -> Result<[u8; N]> {
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = [0; N];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// 结构不标准时写一行日志（手机上进 startup.log），不影响加载。
fn note(message: String) {
    let left = NOTE_BUDGET.load(std::sync::atomic::Ordering::Relaxed);
    if left == 0 {
        NOTE_SKIPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return;
    }
    NOTE_BUDGET.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    note_direct(message);
}

fn note_direct(message: String) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!("声库解析：{message}"));
    #[cfg(not(target_os = "android"))]
    eprintln!("声库解析：{message}");
}

/// 同一条消息整个进程只写一次（刷新声库列表会反复解析同一批文件）。
fn note_once(message: String) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    let fresh = seen
        .lock()
        .map(|mut seen| seen.insert(message.clone()))
        .unwrap_or(true);
    if fresh {
        note(message);
    }
}

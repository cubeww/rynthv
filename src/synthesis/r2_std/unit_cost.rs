type DistanceKey = ([usize; 5], [usize; 5], bool);

// SPDX-License-Identifier: MIT
use super::{Error, Result, StdBank, archive::Reader};
use std::{collections::HashMap, fs, path::Path, sync::{Arc, Mutex}};

const JP: &[&str] = &[
    "a", "i", "u", "e", "o", "N", "cl", "t", "d", "s", "sh", "j", "z", "ts", "k", "kw", "g", "gw",
    "h", "b", "p", "f", "ch", "ry", "ky", "py", "dy", "ty", "ny", "hy", "my", "gy", "by", "n", "m",
    "r", "w", "v", "y", "pau", "sil",
];
pub(super) const ZH: &[&str] = &[
    "a", "A", "o", "@", "e", "7", "U", "u", "i", "i\\", "i`", "y", "AU", "@U", "ia", "iA", "iAU",
    "ie", "iE", "iU", "i@U", "y{", "yE", "ua", "uA", "u@", "ue", "uo", ":\\i", "r\\`", ":n", "N",
    "p", "ph", "t", "th", "k", "kh", "ts\\", "ts", "tsh", "ts`", "ts`h", "x", "f", "s", "s`",
    "ts\\h", "s\\", "m", "n", "l", "z`", "w", "j", "pau", "sil",
];
const CATEGORIES: &[&str] = &[
    "vowel", "diphthong", "stop", "affricate", "fricative", "aspirate",
    "liquid", "nasal", "semivowel", "coda", "silence",
];
pub(crate) struct UnitCostModel {
    members: Vec<Member>,
    ids: HashMap<String, usize>,
    japanese: bool,
    categories: HashMap<String, u8>,
    cache: Mutex<HashMap<[usize; 5], Arc<[f32]>>>,
    distances: Mutex<HashMap<DistanceKey, f64>>,
}
struct Tensor {
    rows: usize,
    columns: usize,
    weights: Vec<f32>,
    biases: Vec<f32>,
}
struct Member {
    parts: Vec<Tensor>,
}

impl UnitCostModel {
    pub fn open(bank: &StdBank, clf_directory: &Path) -> Result<Self> {
        let japanese = bank.profile.language == "japanese";
        let english = bank.profile.language == "english";
        let file = clf_directory.join(if japanese {
            "japanese-romaji-phones.txt"
        } else if english {
            "english-arpabet-phones.txt"
        } else {
            "mandarin-xsampa-phones.txt"
        });
        let text = fs::read_to_string(file)?;
        if text.len() > 1_048_576 {
            return Err(Error::Unsupported("phone inventory extent"));
        }
        let rows: Vec<Vec<&str>> = text
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| line.split_whitespace().collect())
            .collect();
        let expected = if japanese { 42 } else if english { 48 } else { 59 };
        let base = expected - if japanese { 1 } else { 2 };
        let known = if japanese { Some(JP) } else if english { None } else { Some(ZH) };
        if rows.len() != expected
            || rows.iter().any(|row| row.len() != 2)
            || known.is_some_and(|names| rows[..base].iter().zip(names).any(|(row, name)| row[0] != *name))
            || rows[base - 2] != ["pau", "silence"] || rows[base - 1] != ["sil", "silence"]
            || rows[expected - 1] != ["br", "silence"]
            || !japanese && rows[base] != ["cl", "stop"]
        {
            return Err(Error::Unsupported("exact STD embedding phone order"));
        }
        let ids: HashMap<_, _> = rows[..base].iter().enumerate()
            .map(|(i, row)| (row[0].to_owned(), i)).collect();
        if ids.len() != base { return Err(Error::Format("duplicate embedding phone")); }
        let mut categories = HashMap::new();
        for row in &rows {
            let kind = CATEGORIES
                .iter()
                .position(|name| *name == row[1])
                .ok_or(Error::Format("phone category"))? as u8;
            categories.insert(row[0].to_owned(), kind);
        }
        if bank.configuration.single_text("ude_arch")? != "factorized" {
            return Err(Error::Unsupported("STD UDE architecture"));
        }
        let selectors = bank.configuration.strings("ude_ensemble")?;
        if selectors.len() != 5 {
            return Err(Error::Unsupported("five-member STD UDE ensemble"));
        }
        let mut members = Vec::with_capacity(5);
        for selector in selectors {
            if selector.is_empty() || selector.contains(&0) {
                return Err(Error::Format("UDE selector name"));
            }
            let mut name = vec![0x8d, 0xc6, 0x2b, 0x5b, 0x69];
            name.extend_from_slice(selector);
            let mut reader = Reader::new(bank.archive.named(&name)?);
            let mut parts = Vec::with_capacity(7);
            for (i, (rows, columns)) in [
                (base, 32),
                (base, 16),
                (64, 48),
                (32, 64),
                (64, 48),
                (32, 64),
                (1, 96),
            ]
            .into_iter()
            .enumerate()
            {
                parts.push(Tensor::read(&mut reader, rows, columns, i >= 2)?);
            }
            reader.end()?;
            members.push(Member { parts });
        }
        Ok(Self {
            members,
            ids,
            japanese,
            categories,
            cache: Mutex::new(HashMap::new()),
            distances: Mutex::new(HashMap::new()),
        })
    }
    fn map(&self, context: [&str; 5]) -> Result<[usize; 5]> {
        let mut ids = [0; 5];
        for (i, label) in context.into_iter().enumerate() {
            let lookup = if self.japanese {
                label.trim_end_matches(|c: char| c.is_ascii_digit())
            } else {
                label
            };
            match self.resolve(lookup) {
                Some(id) => ids[i] = id,
                None => {
                    // 标签对不上时不要整句失败：先报出具体标签，再退到静音类，
                    // 至少能出声、能听出是哪一段有问题。日志只留前 16 条，
                    // 否则一首歌能刷几千行。
                    static MISSES: std::sync::atomic::AtomicUsize =
                        std::sync::atomic::AtomicUsize::new(0);
                    let seen = MISSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if seen < 16 {
                        let mut sample = self.ids.keys().cloned().collect::<Vec<_>>();
                        sample.sort();
                        crate::diagnostics::note(&format!(
                            "标准版 UDE 标签缺失：[{lookup}]，已知标签示例 [{}]",
                            sample.iter().take(24).cloned().collect::<Vec<_>>().join(" ")
                        ));
                    }
                    ids[i] = *self.ids.get("sil").or_else(|| self.ids.get("pau")).unwrap_or(&0);
                }
            }
        }
        Ok(ids)
    }
    /// 标签解析：先精确匹配，再容忍调号/分隔符/大小写/常见别名差异。
    fn resolve(&self, label: &str) -> Option<usize> {
        if let Some(id) = self.ids.get(label) {
            return Some(*id);
        }
        let trimmed = label.trim();
        if let Some(id) = self.ids.get(trimmed) {
            return Some(*id);
        }
        let without_digits = trimmed.trim_end_matches(|c: char| c.is_ascii_digit());
        if let Some(id) = self.ids.get(without_digits) {
            return Some(*id);
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(id) = self.ids.get(&lower) {
            return Some(*id);
        }
        let upper = trimmed.to_ascii_uppercase();
        if let Some(id) = self.ids.get(&upper) {
            return Some(*id);
        }
        let compact = lower.replace(['_', '.', '-'], "");
        if let Some(id) = self.ids.get(&compact) {
            return Some(*id);
        }
        // 去掉所有非字母数字再比一次（`ts\h` 与 `tsh` 这类写法差异）。
        let alnum = trimmed
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        if let Some(id) = self.ids.get(&alnum) {
            return Some(*id);
        }
        // 停顿/换气/塞音闭口这些不在嵌入表里，按静音处理。
        // 声库把换气单元编号成 `br1`、`brl2` 这类符号，前缀判断必须放在
        // 通用前缀匹配之前，否则会被误判成 `b` 之类的塞音。
        if lower.is_empty()
            || lower.starts_with("br")
            || lower.starts_with("cl")
            || matches!(lower.as_str(), "pau" | "sil" | "sp" | "ap")
        {
            return self.ids.get("sil").or_else(|| self.ids.get("pau")).copied();
        }
        // 前缀匹配：`tsh` 找不到时退到 `ts`、`ts\h` 退到 `ts\`，总比静音像话。
        let mut best: Option<(usize, usize)> = None;
        for (name, &id) in &self.ids {
            let known = name.to_ascii_lowercase();
            let hits = label.to_ascii_lowercase().starts_with(&known)
                || known.starts_with(&label.to_ascii_lowercase());
            if hits && !known.is_empty() {
                let score = known.chars().count();
                if best.is_none_or(|(_, length)| score > length) {
                    best = Some((id, score));
                }
            }
        }
        best.map(|(id, _)| id)
    }

    fn features(&self, context: [&str; 5]) -> Result<Arc<[f32]>> {
        let ids = self.map(context)?;
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| Error::Format("UDE feature cache poisoned"))?;
        if let Some(value) = cache.get(&ids) {
            return Ok(Arc::clone(value));
        }
        let mut features = Vec::with_capacity(480);
        for member in &self.members {
            features.extend(member.parts[0].gather(ids[2])?);
            for side in 0..2 {
                let mut x = Vec::with_capacity(48);
                for j in 0..3 {
                    x.extend(member.parts[1].gather(ids[side * 2 + j])?);
                }
                let mut y = member.parts[2 + side * 2].affine(&x)?;
                for value in &mut y {
                    *value = value.tanh();
                }
                features.extend(member.parts[3 + side * 2].affine(&y)?);
            }
        }
        let features: Arc<[f32]> = features.into();
        if cache.len() < 4096 {
            cache.insert(ids, Arc::clone(&features));
        }
        Ok(features)
    }
    pub fn category_name(&self, phone: &str) -> Option<&'static str> {
        self.categories.get(phone).map(|&i| CATEGORIES[usize::from(i)])
    }
    pub fn category(&self, phone: &str) -> u8 {
        let phone = if self.japanese {
            phone.trim_end_matches(|c: char| c.is_ascii_digit())
        } else {
            phone
        };
        self.categories.get(phone).copied().unwrap_or(10)
    }
    pub fn cost(&self, target: [&str; 5], candidate: [&str; 5], silence: bool) -> Result<f64> {
        let equal = target[2] == candidate[2];
        if equal && silence {
            return Ok(0.0);
        }
        let key = (self.map(target)?, self.map(candidate)?, equal);
        if let Some(value) = self.distances.lock()
            .map_err(|_| Error::Format("UDE distance cache poisoned"))?.get(&key) {
            return Ok(*value);
        }
        let target_features = self.features(target)?;
        let source_features = self.features(candidate)?;
        let mut sum = 0.0;
        for (i, member) in self.members.iter().enumerate() {
            let squares: Vec<_> = source_features[i * 96..(i + 1) * 96]
                .iter()
                .zip(&target_features[i * 96..(i + 1) * 96])
                .map(|(a, b)| {
                    let d = a - b;
                    d * d
                })
                .collect();
            let reduced = member.parts[6].affine(&squares)?[0];
            sum += f64::from(if reduced > 0.0 { reduced } else { 0.0 });
        }
        let value = sum / (self.members.len() as f64) + if equal { 0.0 } else { 2.0 };
        let mut distances = self.distances.lock()
            .map_err(|_| Error::Format("UDE distance cache poisoned"))?;
        if distances.len() < 65536 { distances.insert(key, value); }
        Ok(value)
    }
}
impl Tensor {
    fn read(reader: &mut Reader<'_>, rows: usize, columns: usize, affine: bool) -> Result<Self> {
        if reader.f32()? != rows as f32
            || reader.f32()? != columns as f32
            || affine && reader.f32()? != rows as f32
        {
            return Err(Error::Unsupported("UDE tensor dimensions"));
        }
        let weights = (0..rows * columns)
            .map(|_| reader.f32())
            .collect::<Result<Vec<_>>>()?;
        let biases = if affine {
            (0..rows)
                .map(|_| reader.f32())
                .collect::<Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        if weights.iter().chain(&biases).any(|v| !v.is_finite()) {
            return Err(Error::Format("UDE finite weights"));
        }
        Ok(Self {
            rows,
            columns,
            weights,
            biases,
        })
    }
    fn gather(&self, index: usize) -> Result<Vec<f32>> {
        if index >= self.rows {
            return Err(Error::Format("UDE embedding index"));
        }
        Ok((0..self.columns)
            .map(|j| self.weights[j * self.rows + index])
            .collect())
    }
    fn affine(&self, input: &[f32]) -> Result<Vec<f32>> {
        if input.len() != self.columns || self.biases.len() != self.rows {
            return Err(Error::Format("UDE affine shape"));
        }
        let mut output = vec![0.0; self.rows];
        for (k, &value) in input.iter().enumerate() {
            for (i, target) in output.iter_mut().enumerate() {
                *target += self.weights[k * self.rows + i] * value;
            }
        }
        for (target, bias) in output.iter_mut().zip(&self.biases) {
            *target += bias;
        }
        if output.iter().any(|v| !v.is_finite()) {
            return Err(Error::Format("UDE affine nonfinite output"));
        }
        Ok(output)
    }
}

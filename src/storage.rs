use crate::model::*;
use std::{collections::HashSet, fs, io::Write, path::Path};

mod identity;

pub fn load(path: &Path) -> Result<Project, String> {
    if fs::metadata(path).map_err(|e| e.to_string())?.len() > 64 * 1024 * 1024 {
        return Err("工程超过 64 MiB 读取上限".into());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(&bytes);
    let mut project = parse(bytes)?;
    #[cfg(target_os = "android")]
    crate::android_entry::log(format!(
        "SVP 已解析：version {}，{} 条音轨",
        project.version,
        project.tracks.len()
    ));
    // 真实工程里偶尔有零时长或越界音高的音符，直接丢音符比整份打不开好。
    let mut dropped = 0usize;
    for group in project
        .library
        .iter_mut()
        .chain(project.tracks.iter_mut().map(|track| &mut track.main_group))
    {
        let before = group.notes.len();
        group.notes.retain(|note| {
            note.onset >= 0
                && note.duration > 0
                && (0..=127).contains(&note.pitch)
                && note.onset.checked_add(note.duration).is_some()
        });
        dropped += before - group.notes.len();
    }
    if dropped > 0 {
        #[cfg(target_os = "android")]
        crate::android_entry::log(format!("SVP：丢弃 {dropped} 个无效音符"));
    }
    validate(&project)?;
    let base = std::path::absolute(path).map_err(|e| e.to_string())?;
    for track in &mut project.tracks {
        if let Some(clip) = track.instrumental.as_mut().and_then(|t| t.clip.as_mut())
            && clip.path.is_relative()
        {
            clip.path = base.parent().unwrap().join(&clip.path);
        }
    }
    project.tracks.sort_by_key(|t| t.disp_order);
    for group in project
        .library
        .iter_mut()
        .chain(project.tracks.iter_mut().map(|t| &mut t.main_group))
    {
        group.notes.sort_by_key(|n| n.onset);
    }
    Ok(project)
}

/// 真实 Synthesizer V 工程里有些字段是可省略的（例如 `startTimeSeconds`），
/// 直接反序列化会整份失败。这里先用"字段最全"的模板补齐缺失键，再解析。
fn parse(bytes: &[u8]) -> Result<Project, String> {
    match serde_json::from_slice::<Project>(bytes) {
        Ok(project) => Ok(project),
        Err(strict) => {
            let mut value: serde_json::Value =
                serde_json::from_slice(bytes).map_err(|e| format!("SVP 解析失败：{e}"))?;
            fill_missing(&mut value, &template());
            serde_json::from_value::<Project>(value)
                .map_err(|e| format!("SVP 解析失败：{e}（原本：{strict}）"))
        }
    }
}

/// 模板：一个带音符、音高控制、参数点和音轨实例的工程，字段最齐全。
fn template() -> serde_json::Value {
    let mut project = Project::default();
    let mut group = Group::new("main");
    group.notes.push(Note::new(0, crate::model::QUARTER, 60));
    group.parameters.insert(
        "pitchDelta".into(),
        Automation {
            mode: "cubic".into(),
            points: vec![(0, 0.0)],
            extra: Default::default(),
        },
    );
    let reference = GroupRef::new(&group, 0);
    project.library = vec![group.clone()];
    if let Some(track) = project.tracks.first_mut() {
        track.groups = vec![reference.clone()];
        track.main_ref = reference;
        track.main_group = group;
    }
    serde_json::to_value(&project).unwrap_or(serde_json::Value::Null)
}

/// 只补"文件里缺的键"，已有值一律保留；数组按模板的第一个元素补齐每个成员。
fn fill_missing(node: &mut serde_json::Value, proto: &serde_json::Value) {
    match (node, proto) {
        (serde_json::Value::Object(map), serde_json::Value::Object(pattern)) => {
            for (key, value) in pattern {
                match map.get_mut(key) {
                    Some(existing) => fill_missing(existing, value),
                    None => {
                        map.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (serde_json::Value::Array(items), serde_json::Value::Array(pattern)) => {
            if let Some(first) = pattern.first() {
                for item in items.iter_mut() {
                    fill_missing(item, first);
                }
            }
        }
        _ => {}
    }
}

pub fn save(path: &Path, project: &Project) -> Result<(), String> {
    validate(project)?;
    let mut ordered = project.clone();
    let base = std::path::absolute(path).map_err(|e| e.to_string())?;
    for track in &mut ordered.tracks {
        if let Some(clip) = track.instrumental.as_mut().and_then(|t| t.clip.as_mut())
            && let Ok(relative) = clip.path.strip_prefix(base.parent().unwrap())
        {
            clip.path = relative.to_owned();
        }
    }
    for group in ordered
        .library
        .iter_mut()
        .chain(ordered.tracks.iter_mut().map(|t| &mut t.main_group))
    {
        group.notes.sort_by_key(|n| n.onset);
    }
    let bytes = serde_json::to_vec_pretty(&ordered).map_err(|e| e.to_string())?;
    atomic_write(path, &bytes)
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|e| format!("写入 {} 失败：{e}", path.display()))
}

fn validate(p: &Project) -> Result<(), String> {
    let bad = |s: &str| Err(format!("工程校验失败：{s}"));
    // 真实工程的 version 随 Synthesizer V 版本变化（105 / 196 / 200…），
    // 只要落在 SV 的版本区间就继续，结构问题交给后面的校验。
    if !(100..=999).contains(&p.version) {
        return bad(&format!(
            "无法识别的 SVP 版本 {}（本工程写入的是 {SVP_VERSION}）",
            p.version
        ));
    }
    identity::validate(p)?;
    if p.tracks.is_empty() {
        return bad("至少需要一条音轨");
    }
    for (name, dictionary) in &p.dictionaries {
        if name.trim().is_empty() || name != name.trim() {
            return bad("发音词典名称不能为空或包含首尾空白");
        }
        if dictionary.entries.iter().any(|(word, phones)| {
            word.trim().is_empty()
                || word != word.trim()
                || phones.split_whitespace().next().is_none()
        }) {
            return bad("发音词典的字词或音素无效");
        }
    }
    if p.time.tempo.first().is_none_or(|t| t.position != 0)
        || p.time.meter.first().is_none_or(|m| m.index != 0)
    {
        return bad("时间轴必须从 0 开始");
    }
    if !p.time.start_time_seconds.is_finite()
        || p.time
            .tempo
            .iter()
            .any(|t| !t.bpm.is_finite() || t.bpm <= 0.0 || t.position < 0)
        || p.time
            .tempo
            .windows(2)
            .any(|a| a[0].position >= a[1].position)
    {
        return bad("曲速必须为正数，标记按时间严格递增");
    }
    if p.time.meter.iter().any(|m| {
        m.index < 0
            || m.numerator == 0
            || m.numerator > 64
            || !m.denominator.is_power_of_two()
            || m.denominator > 64
    }) || p.time.meter.windows(2).any(|a| a[0].index >= a[1].index)
    {
        return bad("拍号或拍号位置无效");
    }
    let mut ids = HashSet::new();
    for g in p
        .library
        .iter()
        .chain(p.tracks.iter().map(|t| &t.main_group))
    {
        if g.uuid.is_empty() || !ids.insert(g.uuid.as_str()) {
            return bad("音符组 UUID 缺失或重复");
        }
        if g.notes.iter().any(|n| {
            n.duration <= 0
                || n.onset.checked_add(n.duration).is_none()
                || !(0..=127).contains(&n.pitch)
        }) {
            return bad("音符时间或 MIDI 音高无效");
        }
        for note in &g.notes {
            NotePerformance::from_note(note)
                .map_err(|error| format!("工程校验失败：音符 {}：{error}", note.lyrics))?;
            PhonemeAttributes::read(&note.attributes)
                .map_err(|error| format!("工程校验失败：音符 {}：{error}", note.lyrics))?;
            TakeSet::from_extra(&note.extra)
                .map_err(|error| format!("工程校验失败：音符 {}：{error}", note.lyrics))?;
        }
        for (name, curve) in g.parameters.iter().chain(&g.vocal_modes) {
            if name.trim().is_empty() {
                return bad("参数名称不能为空");
            }
            curve
                .validate()
                .map_err(|error| format!("工程校验失败：参数 {name}：{error}"))?;
        }
        for control in &g.pitch_controls {
            match control {
                PitchControl::Point(point) if !point.valid() => {
                    return bad("音高控制点的音高或标识无效");
                }
                PitchControl::Curve(curve) if !curve.valid() => {
                    return bad("手绘音高曲线必须包含至少两个按时间递增的有效控制点");
                }
                _ => {}
            }
        }
    }
    for track in &p.tracks {
        if track.audio_clip().is_some_and(|c| !c.valid()) {
            return bad("伴奏文件路径或时间范围无效");
        }
        if track.is_instrumental()
            && (!track.groups.is_empty() || !track.main_group.notes.is_empty())
        {
            return bad("伴奏轨不能包含音符组");
        }
        if track.main_ref.group_id != track.main_group.uuid {
            return bad("主组引用不匹配");
        }
        for r in track.references() {
            TakeSet::from_extra(&r.extra)
                .map_err(|error| format!("工程校验失败：音轨 {}：{error}", track.name))?;
            let Some(group) = p.group(&r.group_id) else {
                return bad("存在悬空音符组引用");
            };
            if r.blick_absolute_begin < 0
                || (r.blick_absolute_end != -1 && r.blick_absolute_end < r.blick_absolute_begin)
            {
                return bad("片段可见范围无效");
            }
            if group.notes.iter().any(|n| {
                n.onset.checked_add(r.blick_offset).is_none()
                    || (n.onset + n.duration).checked_add(r.blick_offset).is_none()
            }) {
                return bad("实例时间溢出");
            }
            if group.pitch_controls.iter().any(|control| match control {
                PitchControl::Point(point) => point.pos.checked_add(r.blick_offset).is_none(),
                PitchControl::Curve(curve) => curve
                    .absolute_points()
                    .any(|(time, _)| time.checked_add(r.blick_offset).is_none()),
                PitchControl::Unsupported(_) => false,
            }) {
                return bad("实例音高控制时间溢出");
            }
        }
    }
    Ok(())
}

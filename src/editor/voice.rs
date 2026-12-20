use super::Editor;
use crate::model::{Extra, Language, VocalModeValues, VoiceParameter, VoiceSettings};
use std::collections::BTreeMap;

/// 换歌声时把新声库不支持的分量归零，避免残留参数把整首合成卡死。
/// `components` 是 [音高, 音色, 发音]，`styles` 是新声库自带的唱法名。
fn clear_unsupported(extra: &mut Extra, styles: &[String], components: [bool; 3]) {
    let Ok(settings) = VoiceSettings::from_extra(extra) else {
        return;
    };
    let changes: BTreeMap<_, _> = settings
        .vocal_modes
        .iter()
        .filter_map(|(name, values)| {
            let known = styles.is_empty() || styles.contains(name);
            let mut changed = values.as_array();
            for (value, enabled) in changed.iter_mut().zip(components) {
                if !known || !enabled {
                    *value = 0.0;
                }
            }
            let changed = VocalModeValues::from_array(changed);
            (changed != *values).then(|| (name.clone(), changed))
        })
        .collect();
    if changes.is_empty() {
        return;
    }
    let _ = VoiceSettings::write_vocal_modes(extra, &changes);
    note(&format!(
        "切换歌声：已清空 {} 组新声库不支持的唱法参数",
        changes.len()
    ));
}

fn note(message: &str) {
    #[cfg(target_os = "android")]
    crate::android_entry::log(message.to_owned());
    #[cfg(not(target_os = "android"))]
    eprintln!("{message}");
}

impl Editor {
    pub fn set_track_voice(&mut self, singer: Option<(&str, &str, u32)>) -> Result<(), String> {
        self.set_track_voice_filtered(singer, &[], [true; 3])
    }

    /// 与 `set_track_voice` 相同，但按新声库的能力清掉不支持的唱法参数。
    pub fn set_track_voice_filtered(
        &mut self,
        singer: Option<(&str, &str, u32)>,
        styles: &[String],
        components: [bool; 3],
    ) -> Result<(), String> {
        if self.current_track().is_instrumental() {
            return Err("伴奏轨不能设置歌手".into());
        }
        if self
            .current_track()
            .references()
            .any(|r| !r.database.is_object())
        {
            return Err("音轨的歌声 database 字段必须是对象".into());
        }
        self.begin("切换音轨歌手");
        let track = self
            .project
            .tracks
            .iter_mut()
            .find(|t| t.id == self.track)
            .expect("selected track exists");
        for reference in std::iter::once(&mut track.main_ref).chain(&mut track.groups) {
            let database = reference
                .database
                .as_object_mut()
                .expect("validated database");
            database.remove("id");
            let (name, version) = match singer {
                Some((id, name, version)) => {
                    database.insert("id".into(), id.into());
                    (name, version.to_string())
                }
                None => ("", "-2".to_owned()),
            };
            database.insert("name".into(), name.into());
            database.insert("version".into(), version.into());
            // These are bank defaults; explicit user language overrides stay intact.
            for key in ["language", "phoneset", "backendType"] {
                database.insert(key.into(), "".into());
            }
            if singer.is_some() {
                clear_unsupported(&mut reference.extra, styles, components);
                // 标量参数跟着音符组走（与上游一致），换声库时不会自动归零；
                // 这里显式记一条日志，方便核对「换库后张力还是上一个值」。
                if let Ok(settings) = VoiceSettings::from_extra(&reference.extra) {
                    let tension = settings.scalar(VoiceParameter::Tension).unwrap_or(0.0);
                    if tension != 0.0 {
                        note(&format!(
                            "切换歌声：沿用本音符组原张力 {tension:+.2}（参数跟随音符组，调回 0 即中性）"
                        ));
                    }
                }
            }
        }
        self.finish();
        Ok(())
    }

    /// With a group selected, edit only that instance. Otherwise edit the track
    /// defaults, which are inherited by subsequently created groups.
    pub fn set_voice_language(&mut self, language: Option<Language>) -> Result<(), String> {
        let target = self.active_ref().unwrap_or(&self.current_track().main_ref);
        let target_id = target.id;
        let database = target
            .database
            .as_object()
            .ok_or("歌声的 database 字段必须是对象")?;
        let value = language.map_or("", Language::id);
        let alphabet = language.map_or("", Language::phoneme_alphabet);
        if database
            .get("languageOverride")
            .and_then(serde_json::Value::as_str)
            == Some(value)
            && database
                .get("phonesetOverride")
                .and_then(serde_json::Value::as_str)
                == Some(alphabet)
        {
            return Ok(());
        }
        self.begin("切换歌声语言");
        let track = self
            .project
            .tracks
            .iter_mut()
            .find(|track| track.id == self.track)
            .expect("selected track exists");
        let reference = std::iter::once(&mut track.main_ref)
            .chain(&mut track.groups)
            .find(|reference| reference.id == target_id)
            .expect("selected reference exists");
        let database = reference
            .database
            .as_object_mut()
            .expect("validated database");
        database.insert("languageOverride".into(), value.into());
        database.insert("phonesetOverride".into(), alphabet.into());
        self.finish();
        Ok(())
    }
}

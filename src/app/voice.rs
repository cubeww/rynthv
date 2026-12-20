use super::App;
use crate::synthesis::{
    runtime::VoiceState,
    settings::VoiceSelection,
    voice::{VoiceFamily, VoiceInventory},
};

impl App {
    pub fn voice_name(&self) -> Option<&str> {
        let track = self.editor.current_track();
        let database = crate::model::singer_database(
            &track.main_ref.database,
            &self.editor.active_ref().unwrap_or(&track.main_ref).database,
        );
        database
            .get("name")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
    }
    pub fn has_voice(&self) -> bool {
        self.editor.current_track().references().any(|r| {
            ["name", "id"].iter().any(|key| {
                r.database
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            })
        })
    }
    pub fn voice_selection(&self) -> Option<VoiceSelection> {
        let track = self.editor.current_track();
        self.synthesis
            .resolve_voice(track, self.editor.active_ref().unwrap_or(&track.main_ref))
            .ok()
            .flatten()
    }
    pub fn voice_inventory(&self) -> Option<&VoiceInventory> {
        self.synthesis.inventory(&self.voice_selection()?)
    }
    pub fn voice_state(&self) -> &VoiceState {
        self.voice_selection()
            .as_ref()
            .map_or(&VoiceState::Unloaded, |key| self.synthesis.voice_state(key))
    }
    pub fn voice_error(&self) -> Option<&str> {
        self.synthesis.voice_error(&self.voice_selection()?)
    }
    pub fn select_voice(&mut self, selection: VoiceSelection) {
        let Some(entry) = self.synthesis.library.entry(&selection) else {
            return;
        };
        if !entry.availability.is_loadable() {
            return;
        }
        let name = entry.display_name.clone();
        let styles = entry.styles.clone();
        // 伴奏轨没有唱法可选，不必尝试。
        if !matches!(self.editor.voice_parameter_state(), Ok(Some(_))) {
            return;
        }
        let components = match entry.family {
            Some(VoiceFamily::Sv2) => [true; 3],
            Some(VoiceFamily::Sv1 | VoiceFamily::Sv2Compatible) => [false, true, false],
            _ => [false; 3],
        };
        self.commit_lyric();
        if let Err(error) = self.editor.set_track_voice_filtered(
            Some((&selection.database_id, &name, selection.revision)),
            &styles,
            components,
        ) {
            self.error = Some(error);
            return;
        }
        if self.synthesis.voice_error(&selection).is_some() {
            self.synthesis.reload_voice(&selection);
        }
    }
    /// 切换歌声后把新声库不支持的唱法参数清零。
    ///
    /// 声库清单里带唱法名的（大多数 SV1 与部分 SV2）在切换当时就能判；
    /// 配置里没写唱法的 SV2，等模型加载完成后用模型里的唱法名再判一次。
    /// 判过的组合记在 `style_sync` 里，同一组合不重复清。
    pub fn sync_voice_styles(&mut self) {
        let Some(selection) = self.voice_selection() else {
            return;
        };
        let Some(entry) = self.synthesis.library.entry(&selection) else {
            return;
        };
        let mut styles = entry.styles.clone();
        if styles.is_empty()
            && let Some(voice) = self
                .synthesis
                .inventory(&selection)
                .and_then(|inventory| inventory.preparation())
        {
            styles = voice.style_names.clone();
        }
        if styles.is_empty() {
            return;
        }
        let key = (selection.database_id.clone(), selection.revision, styles.clone());
        if self.style_sync.as_ref() == Some(&key) {
            return;
        }
        let components = match entry.family {
            Some(VoiceFamily::Sv2) => [true; 3],
            Some(VoiceFamily::Sv1 | VoiceFamily::Sv2Compatible) => [false, true, false],
            _ => [false; 3],
        };
        // 正在编辑（拖参数、输入歌词）时先不动，下一帧再试。
        match self.editor.reset_unsupported_vocal_modes(&styles, components) {
            Ok(()) => {
                self.style_sync = Some(key);
            }
            Err(_) => {}
        }
    }
    pub fn unload_voice(&mut self) {
        self.commit_lyric();
        if let Err(error) = self.editor.set_track_voice(None) {
            self.error = Some(error);
        }
    }
    pub fn reload_voice(&mut self) {
        if let Some(key) = self.voice_selection() {
            self.synthesis.reload_voice(&key);
        }
    }
}

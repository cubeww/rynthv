use super::{
    VoiceAvailability, VoiceCatalog, VoiceCatalogEntry, metadata::MetadataIndex, resource,
};
use crate::synthesis::voice::{Result, VoiceFamily, format::FormatContext};
use std::{fs, path::Path};

pub(super) fn scan(
    database: &Path,
    database_id: uuid::Uuid,
    catalog: &mut VoiceCatalog,
    metadata: &MetadataIndex,
) -> Result<()> {
    let context = FormatContext::dnni_v3();
    let revisions = match fs::read_dir(database) {
        Ok(revisions) => revisions,
        Err(error) => {
            catalog
                .warnings
                .push(format!("无法读取声库 {database_id}：{error}"));
            return Ok(());
        }
    };
    for revision in revisions {
        let revision = revision?;
        if !revision.file_type()?.is_dir() {
            continue;
        }
        let name = revision.file_name().to_string_lossy().into_owned();
        // 版本目录正常叫 `201`、`100` 这类数字；用户改名后用声库配置里自带的 version 兜底。
        let version = match name.parse::<u32>() {
            Ok(version) => version,
            Err(_) => match resource::configuration(&revision.path(), &context) {
                Ok(configuration) => match configuration.version.parse::<u32>() {
                    Ok(version) => version,
                    Err(_) => continue,
                },
                Err(_) => continue,
            },
        };
        let mut entry = VoiceCatalogEntry {
            database_id: database_id.to_string(),
            revision: version,
            model_version: None,
            family: None,
            directory: revision.path(),
            display_name: database_id.to_string(),
            vendor: String::new(),
            genres: Vec::new(),
            pitch_range: None,
            languages: Vec::new(),
            styles: Vec::new(),
            icon_path: None,
            availability: VoiceAvailability::Loadable,
        };
        match resource::configuration(&entry.directory, &context) {
            Ok(configuration) => {
                entry.model_version = Some(configuration.model_version);
                let family = if configuration.model_version == 1 {
                    VoiceFamily::Sv2Compatible
                } else {
                    VoiceFamily::Sv2
                };
                entry.family = Some(family);
                let missing = configuration.models.missing(configuration.model_version);
                // 新版 R3 声库常常不带本地时长模型，靠共享时长模型目录补齐；
                // 只要共享目录里有时长模型就照常列出，真正加载时由 prepare 按结构匹配挑选。
                let only_duration_missing = missing.len() == 1
                    && missing[0] == "时长"
                    && crate::synthesis::duration_models::available();
                if configuration.version != version.to_string() {
                    entry.availability =
                        VoiceAvailability::Unsupported("声库配置版本与目录版本不一致".to_owned());
                } else if !missing.is_empty() && !only_duration_missing {
                    entry.availability = VoiceAvailability::Unsupported(format!(
                        "缺少本地{}模型，当前安装内容无法在本机合成",
                        missing.join("、")
                    ));
                }
                entry.display_name = configuration.name;
                entry.vendor = configuration.vendor;
                entry.languages = configuration.languages;
                // 声库声明的唱法：切换歌声时按这份清单清掉新声库不支持的参数。
                entry.styles.clone_from(&configuration.styles);
                if let Some(display) = metadata.lookup(&entry.display_name, &entry.vendor) {
                    entry.genres.clone_from(&display.genres);
                    entry.pitch_range.clone_from(&display.pitch_range);
                    // Product metadata names the voice's native languages, not every
                    // language the inference model can synthesize.
                    if !display.languages.is_empty() {
                        entry.languages.clone_from(&display.languages);
                    }
                    entry.icon_path.clone_from(&display.icon_path);
                }
                if entry.icon_path.is_none() {
                    entry.icon_path = super::directory_icon(&entry.directory);
                }
            }
            Err(error) => {
                entry.availability = VoiceAvailability::Unsupported(error.to_string());
            }
        }
        if entry.icon_path.is_none() {
            entry.icon_path = super::directory_icon(&entry.directory);
        }
        catalog.entries.push(entry);
    }

    Ok(())
}

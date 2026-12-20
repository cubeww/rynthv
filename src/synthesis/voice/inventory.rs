pub(super) mod inspect;
mod nofs;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{
    Result, VoiceError,
    archive::Archive,
    config::{CONFIGURATION_ID, VoiceConfiguration},
    format::FormatContext,
    preparation::{PreparedFile, PreparedModel, PreparedVoice},
    prepared::PreparedTree,
    tree::ModuleTree,
};

/// Metadata is safe to serialize; retained archives contain private model bytes.
#[derive(Serialize)]
pub struct VoiceInventory {
    pub database_id: String,
    pub directory: PathBuf,
    pub display_name: String,
    pub content_hash: String,
    pub resource_count: usize,
    pub graph_count: usize,
    pub tensor_count: usize,
    pub files: Vec<VoiceFile>,
    pub configuration: Option<VoiceConfiguration>,
    #[serde(skip)]
    _models: Vec<LoadedModel>,
    #[serde(skip)]
    preparation: OnceLock<Result<Arc<PreparedVoice>>>,
}

/// Each arena stays with its archive: a ResourceId is container-local.
enum LoadedModel {
    Dnni {
        archive: Arc<Archive>,
        trees: Vec<LoadedTree>,
    },
    Nofs {
        trees: Vec<Vec<u8>>,
    },
}

pub(super) enum LoadedTree {
    Indexed(ModuleTree),
    Embedded { resource_index: usize },
}

#[derive(Serialize)]
pub struct VoiceFile {
    pub name: String,
    pub bytes: usize,
    pub sha256: String,
    pub sha256_scope: &'static str,
    pub resources: usize,
    pub borrowed_resources: usize,
    pub encoded_resources: usize,
    pub header_signature_equal_branch_verified: bool,
    pub index_digest_verified: bool,
    pub all_resource_digests_verified: bool,
    pub graphs: Vec<GraphSummary>,
    pub referenced_modules: usize,
    pub unreferenced_resources: usize,
    pub tensors: BTreeMap<&'static str, TensorSummary>,
    pub configuration_parsed: bool,
}

#[derive(Serialize)]
pub struct GraphSummary {
    pub resource_index: usize,
    pub nodes: usize,
    pub root_children: usize,
    pub maximum_depth: usize,
    pub role: &'static str,
}

#[derive(Default, Serialize)]
pub struct TensorSummary {
    pub resources: usize,
    pub borrowed_resources: usize,
    pub decoded_resources: usize,
    pub elements: usize,
    pub scales: usize,
}

impl VoiceInventory {
    /// 标准版（R2 单元拼接）声库只有存储单元，没有神经网络节点。
    /// 合成线程需要一个清单对象来给界面报告「已加载」，这里按配置块补齐。
    pub fn standard(
        directory: &Path,
        name: &str,
        version: &str,
        vendor: &str,
        language: &str,
    ) -> Self {
        Self {
            database_id: format!("std:{}", directory.display()),
            directory: directory.to_owned(),
            display_name: name.to_owned(),
            content_hash: String::new(),
            resource_count: 0,
            graph_count: 0,
            tensor_count: 0,
            files: Vec::new(),
            configuration: Some(VoiceConfiguration::materialized(
                super::VoiceFamily::R2Std,
                name.to_owned(),
                version.to_owned(),
                vendor.to_owned(),
                language.to_owned(),
                vec![language.to_owned()],
                None,
                Vec::new(),
            )),
            _models: Vec::new(),
            preparation: OnceLock::new(),
        }
    }

    pub fn prepare(&self) -> Result<Arc<PreparedVoice>> {
        self.preparation
            .get_or_init(|| {
                let files = self
                    ._models
                    .iter()
                    .zip(&self.files)
                    .map(|(model, metadata)| {
                        let trees = metadata
                            .graphs
                            .iter()
                            .enumerate()
                            .map(|(index, graph)| {
                                let tree = match model {
                                    LoadedModel::Dnni { archive, trees } => match &trees[index] {
                                        LoadedTree::Indexed(tree) => {
                                            PreparedTree::prepare(Arc::clone(archive), tree)?
                                        }
                                        LoadedTree::Embedded { resource_index } => {
                                            PreparedTree::prepare_embedded(
                                                &archive.read(*resource_index, None)?,
                                            )?
                                        }
                                    },
                                    LoadedModel::Nofs { trees } => {
                                        PreparedTree::prepare_embedded(&trees[index])?
                                    }
                                };
                                Ok(PreparedModel {
                                    role: graph.role,
                                    tree: Arc::new(tree),
                                })
                            })
                            .collect::<Result<Vec<_>>>()?;
                        Ok(PreparedFile {
                            name: metadata.name.clone(),
                            trees,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                let configuration = self
                    .configuration
                    .as_ref()
                    .ok_or_else(|| VoiceError::new("Voice configuration is missing"))?;
                // SV2 声库常常不带 duration 模型：先看本地，再补共享目录里的。
                let mut files = files;
                let attached = super::shared_duration::attach(&mut files, configuration.family);
                if let Some(name) = attached {
                    crate::android_entry::log(format!("时长模型：为 {} 选用了 {name}", self.display_name));
                }
                Ok(Arc::new(PreparedVoice::new(
                    files,
                    configuration.family,
                    configuration.f0_enhancement,
                    configuration.compatible,
                    configuration.styles.clone(),
                )))
            })
            .clone()
    }

    /// Flat 声库的清单：配置直接来自描述文件，准备工作立刻完成。
    fn flat(manifest: &Path) -> Result<Self> {
        let (voice, configuration) = super::flat::load(manifest)?;
        let directory = manifest
            .parent()
            .map(Path::to_owned)
            .unwrap_or_else(|| manifest.to_owned());
        let preparation = OnceLock::new();
        let _ = preparation.set(Ok(voice));
        Ok(Self {
            database_id: format!("flat:{}", directory.display()),
            display_name: configuration.name.clone(),
            content_hash: voice_hash(&directory, &configuration.name),
            directory,
            resource_count: 4,
            graph_count: 4,
            tensor_count: 0,
            files: Vec::new(),
            configuration: Some(configuration),
            _models: Vec::new(),
            preparation,
        })
    }

    pub fn preparation(&self) -> Option<&Arc<PreparedVoice>> {
        self.preparation.get()?.as_ref().ok()
    }

    pub fn identity(&self) -> &str {
        &self.content_hash
    }

    /// Load exactly the selected revision directory. Catalog selection, not
    /// the model loader, resolves a database root and its installed revisions.
    pub fn load(directory: &Path) -> Result<Self> {
        // Flat 声库：目录里是 info.nofs（JSON）+ models/*.dnni。
        let manifest = if directory.is_dir() {
            directory.join(super::flat::MANIFEST_NAME)
        } else {
            directory.to_owned()
        };
        if super::flat::is_manifest(&manifest) {
            return Self::flat(&manifest);
        }
        if super::nofs::is_file(directory) {
            return nofs::load(directory);
        }
        let nofs_files = super::nofs::voice_files(directory)?;
        if !nofs_files.is_empty() {
            if nofs_files.len() != 1 {
                return Err(VoiceError::new(
                    "SV1 目录包含多个声库文件，请从声库列表选择明确版本",
                ));
            }
            let has_dnni = fs::read_dir(directory)?.try_fold(false, |found, entry| {
                let path = entry?.path();
                Ok::<_, std::io::Error>(
                    found
                        || (path.is_file()
                            && path
                                .extension()
                                .is_some_and(|extension| extension.eq_ignore_ascii_case("dnni"))),
                )
            })?;
            if has_dnni {
                return Err(VoiceError::new(
                    "目录同时包含 SV1 与 SV2 模型，请选择明确的声库文件或版本目录",
                ));
            }
            return nofs::load(&nofs_files[0]);
        }
        let context = FormatContext::dnni_v3();
        let mut paths = fs::read_dir(directory)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.retain(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("dnni"))
        });
        paths.sort();
        if paths.is_empty() {
            return Err(VoiceError::new(format!(
                "No DNNI model files in {}",
                directory.display()
            )));
        }
        let mut inventory = Self {
            // 与声库列表（catalog）同一套 id：目录被改成易读名字时也能和选中项对上。
            database_id: directory
                .parent()
                .and_then(super::catalog::database_id)
                .map(|id| id.to_string())
                .or_else(|| {
                    directory
                        .parent()
                        .and_then(Path::file_name)
                        .and_then(|name| name.to_str())
                        .map(str::to_owned)
                })
                .unwrap_or_default(),
            directory: directory.to_owned(),
            files: Vec::new(),
            configuration: None,
            display_name: String::new(),
            content_hash: String::new(),
            resource_count: 0,
            graph_count: 0,
            tensor_count: 0,
            _models: Vec::new(),
            preparation: OnceLock::new(),
        };
        for path in paths {
            let archive = Arc::new(Archive::load(&path, &context)?);
            archive.verify_all()?;
            let (file, trees) = inspect::file(&path, &archive)?;
            if let Some(index) = archive.index(CONFIGURATION_ID) {
                if inventory.configuration.is_some() {
                    return Err(VoiceError::new(
                        "Multiple voice configuration resources need explicit model routing",
                    ));
                }
                inventory.configuration =
                    Some(VoiceConfiguration::parse(&archive.read(index, None)?)?);
            }
            inventory.files.push(file);
            inventory._models.push(LoadedModel::Dnni { archive, trees });
        }
        let mut identity = Sha256::new();
        for file in &inventory.files {
            identity.update((file.name.len() as u64).to_le_bytes());
            identity.update(file.name.as_bytes());
            identity.update(file.sha256.as_bytes());
            inventory.resource_count += file.resources;
            inventory.graph_count += file.graphs.len();
            inventory.tensor_count += file
                .tensors
                .values()
                .map(|tensor| tensor.resources)
                .sum::<usize>();
        }
        inventory.content_hash = super::hex(&identity.finalize());
        inventory.display_name = inventory.configuration.as_ref().map_or_else(
            || "未识别声库".to_owned(),
            |configuration| configuration.name.clone(),
        );
        Ok(inventory)
    }
}

fn voice_hash(directory: &Path, name: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(directory.display().to_string().as_bytes());
    digest.update(name.as_bytes());
    super::hex(&digest.finalize())
}

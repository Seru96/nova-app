//! Catálogo de modelos locales y su descarga.

use crate::brain::Brain;
use crate::downloads;
use crate::protocol::*;
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

struct Preset {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    /// Memoria recomendada, en GB.
    memory_gb: u32,
    size_mb: u32,
    model: &'static str,
    vision: Option<&'static str>,
}

const PRESETS: &[Preset] = &[
    Preset {
        id: "qwen3.5-9b",
        name: "Qwen3.5 9B",
        description: "Recomendado. Razona, usa herramientas y ve la pantalla. Para GPU de 8 GB o Mac de 16 GB.",
        memory_gb: 8,
        size_mb: 6_600,
        model: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-Q4_K_M.gguf",
        vision: Some("https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/mmproj-F16.gguf"),
    },
    Preset {
        id: "qwen3.5-4b",
        name: "Qwen3.5 4B",
        description: "Más ligero, para equipos con 8 GB. Suficiente para vigilar el correo.",
        memory_gb: 5,
        size_mb: 3_500,
        model: "https://huggingface.co/SoAIHQ/Qwen3.5-4B-GGUF/resolve/main/Qwen3.5-4B-Q4_K_M.gguf",
        vision: Some("https://huggingface.co/SoAIHQ/Qwen3.5-4B-GGUF/resolve/main/mmproj-Qwen3.5-4B-f16.gguf"),
    },
];

#[derive(Debug, Serialize)]
pub struct ModelInfo {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    memory_gb: u32,
    size_mb: u32,
    installed: bool,
    active: bool,
    downloading: bool,
}

pub struct Models {
    brain: Arc<Brain>,
    active: Mutex<HashMap<String, CancellationToken>>,
}

impl Models {
    pub fn new(brain: Arc<Brain>) -> Arc<Self> {
        Arc::new(Self { brain, active: Mutex::default() })
    }

    /// Cada modelo en su carpeta: varios comparten nombre de proyector.
    fn path(&self, preset: &Preset, url: &str) -> Result<PathBuf> {
        Ok(self.brain.data_dir.join("models").join(preset.id).join(downloads::file_name(url)?))
    }

    pub fn list(&self) -> Result<Vec<ModelInfo>> {
        let current = self.brain.settings().engine.model_path;
        let downloading = self.active.lock().unwrap();
        PRESETS
            .iter()
            .map(|preset| {
                let path = self.path(preset, preset.model)?;
                Ok(ModelInfo {
                    id: preset.id,
                    name: preset.name,
                    description: preset.description,
                    memory_gb: preset.memory_gb,
                    size_mb: preset.size_mb,
                    installed: path.is_file(),
                    active: !current.is_empty() && path == std::path::Path::new(&current),
                    downloading: downloading.contains_key(preset.id),
                })
            })
            .collect()
    }

    /// Descarga lo que falte y deja el modelo elegido en Ajustes.
    pub fn install(self: &Arc<Self>, id: &str) -> Result<()> {
        let preset = PRESETS.iter().find(|preset| preset.id == id).context("Ese modelo no está en el catálogo.")?;
        let cancel = CancellationToken::new();
        {
            let mut active = self.active.lock().unwrap();
            if active.contains_key(id) {
                bail!("Ese modelo ya se está descargando.");
            }
            active.insert(id.into(), cancel.clone());
        }
        let models = Arc::clone(self);
        tokio::spawn(async move {
            let outcome = models.fetch(preset, &cancel).await;
            models.active.lock().unwrap().remove(preset.id);
            let error = match outcome {
                Ok(()) => None,
                Err(_) if cancel.is_cancelled() => Some("Descarga pausada.".to_string()),
                Err(error) => Some(format!("{error:#}")),
            };
            models.brain.emit(ServerEvent::DownloadProgress {
                download: DownloadProgress {
                    id: preset.id.into(),
                    file: preset.name.into(),
                    received: 0,
                    total: None,
                    done: true,
                    error,
                },
            });
        });
        Ok(())
    }

    pub fn cancel(&self, id: &str) {
        if let Some(cancel) = self.active.lock().unwrap().get(id) {
            cancel.cancel();
        }
    }

    async fn fetch(&self, preset: &Preset, cancel: &CancellationToken) -> Result<()> {
        let model = self.path(preset, preset.model)?;
        let vision = preset.vision.map(|url| self.path(preset, url)).transpose()?;
        if let Some(folder) = model.parent() {
            tokio::fs::create_dir_all(folder).await?;
        }
        let files = [Some((preset.model, &model)), preset.vision.zip(vision.as_ref())];
        for (url, destination) in files.into_iter().flatten() {
            let file = downloads::file_name(url)?;
            let report = |progress: downloads::Progress| {
                self.brain.emit(ServerEvent::DownloadProgress {
                    download: DownloadProgress {
                        id: preset.id.into(),
                        file: file.clone(),
                        received: progress.received,
                        total: progress.total,
                        done: false,
                        error: None,
                    },
                });
            };
            downloads::download(&self.brain.http, url, destination, cancel, report).await?;
        }
        let mut settings = self.brain.settings();
        settings.engine.model_path = model.display().to_string();
        settings.engine.mmproj_path = vision.map(|path| path.display().to_string()).unwrap_or_default();
        self.brain.save_settings(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::TestBrain;

    #[tokio::test]
    async fn installed_models_become_active_without_downloading_again() {
        let test = TestBrain::new(&[]);
        let models = Models::new(Arc::clone(&test.brain));
        for preset in PRESETS {
            let path = models.path(preset, preset.model).unwrap();
            assert!(path.starts_with(test.folder.path()));
        }
        assert!(models.list().unwrap().iter().all(|model| !model.installed));
        assert!(models.install("otro").is_err());

        let preset = &PRESETS[0];
        for url in [Some(preset.model), preset.vision].into_iter().flatten() {
            let path = models.path(preset, url).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "GGUF").unwrap();
        }
        models.fetch(preset, &CancellationToken::new()).await.unwrap();
        let info = &models.list().unwrap()[0];
        assert!(info.installed && info.active);
        assert!(test.brain.settings().engine.mmproj_path.ends_with("mmproj-F16.gguf"));
    }
}

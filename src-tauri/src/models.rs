//! Modelos locales: recomendados, elegidos en el buscador, y su descarga.

use crate::brain::Brain;
use crate::downloads;
use crate::model_search::{self, Details, Hardware, Range, SearchReply, Sort, Variant, HUB};
use crate::model_files::Headers;
use crate::protocol::*;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

/// Ficha de un modelo elegido en el buscador, junto a sus archivos.
const MANIFEST: &str = "nova.json";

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

/// Un modelo que se puede descargar y usar.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Package {
    id: String,
    name: String,
    description: String,
    memory_gb: u32,
    size_mb: u32,
    /// El primero es el que se carga; los demás son el resto de sus partes.
    files: Vec<String>,
    vision: Option<String>,
}

impl From<&Preset> for Package {
    fn from(preset: &Preset) -> Self {
        Self {
            id: preset.id.into(),
            name: preset.name.into(),
            description: preset.description.into(),
            memory_gb: preset.memory_gb,
            size_mb: preset.size_mb,
            files: vec![preset.model.into()],
            vision: preset.vision.map(Into::into),
        }
    }
}

impl Package {
    fn from_search(hub: &str, details: &Details, variant: &Variant) -> Result<Self> {
        let url = |file: &model_search::RemoteFile| {
            model_search::file_url(hub, &details.repo, &file.path).map(|url| url.to_string())
        };
        let mut all = variant.files.clone();
        all.extend(details.projector.clone());
        model_search::local_names(&all)?;
        let gb = variant.size_bytes.div_ceil(1 << 30);
        Ok(Self {
            id: package_id(&details.repo, &variant.id),
            name: format!("{} · {}", details.name, variant.name),
            description: format!("De {} en Hugging Face.", details.repo),
            memory_gb: u32::try_from(gb + 1)?,
            size_mb: u32::try_from(variant.size_bytes >> 20)?,
            files: variant.files.iter().map(url).collect::<Result<_>>()?,
            vision: details.projector.as_ref().map(url).transpose()?,
        })
    }

    fn urls(&self) -> impl Iterator<Item = &String> {
        self.files.iter().chain(&self.vision)
    }
}

/// Nombre de carpeta legible, válido en Windows y distinto para cada versión.
fn package_id(repo: &str, variant: &str) -> String {
    let name = repo.rsplit('/').next().unwrap_or(repo).to_ascii_lowercase();
    let readable: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(48).collect();
    let digest = Sha256::digest(format!("{repo}\n{variant}").as_bytes());
    let suffix: String = digest.iter().take(5).map(|byte| format!("{byte:02x}")).collect();
    format!("hf-{}-{suffix}", readable.trim_matches('-'))
}

#[derive(Debug, Serialize)]
pub struct ModelInfo {
    id: String,
    name: String,
    description: String,
    memory_gb: u32,
    size_mb: u32,
    installed: bool,
    active: bool,
    downloading: bool,
    /// Ve imágenes en esta versión de Nova.
    vision: bool,
    /// Lo que ocupan ahora mismo sus archivos, también a medio descargar.
    disk_bytes: u64,
    /// Nova tiene algo suyo que borrar.
    removable: bool,
}

pub struct InstalledModel {
    pub name: String,
    pub model: PathBuf,
    pub mmproj: Option<PathBuf>,
}

pub struct Models {
    pub brain: Arc<Brain>,
    hub: String,
    active: Mutex<HashMap<String, CancellationToken>>,
    pub headers: Headers,
}

impl Models {
    pub fn new(brain: Arc<Brain>) -> Arc<Self> {
        Self::with_hub(brain, HUB)
    }

    pub fn with_hub(brain: Arc<Brain>, hub: &str) -> Arc<Self> {
        Arc::new(Self { brain, hub: hub.into(), active: Mutex::default(), headers: Headers::default() })
    }

    fn root(&self) -> PathBuf {
        self.brain.data_dir.join("models")
    }

    /// Cada modelo en su carpeta: varios comparten nombre de proyector.
    fn path(&self, package: &Package, url: &str) -> Result<PathBuf> {
        Ok(self.root().join(&package.id).join(downloads::file_name(url)?))
    }

    /// Los recomendados y, después, los que se han elegido en el buscador.
    fn packages(&self) -> Vec<Package> {
        let mut packages: Vec<Package> = PRESETS.iter().map(Package::from).collect();
        let folders = std::fs::read_dir(self.root()).into_iter().flatten().flatten();
        let mut chosen: Vec<Package> = folders.filter_map(|folder| read_manifest(&folder.path())).collect();
        chosen.sort_by(|a, b| a.name.cmp(&b.name));
        packages.extend(chosen);
        packages
    }

    /// Lo que Nova ha descargado de un modelo, exista o no todavía.
    fn own_files(&self, package: &Package) -> Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        for url in package.urls() {
            files.extend(downloads::files_of(&self.path(package, url)?));
        }
        Ok(files)
    }

    pub fn list(&self) -> Result<Vec<ModelInfo>> {
        let current = self.brain.settings().engine.model_path;
        let packages = self.packages();
        let downloading = self.active.lock().unwrap();
        packages
            .into_iter()
            .map(|package| {
                let main = self.path(&package, package.files.first().context("Modelo sin archivos.")?)?;
                let mut installed = true;
                for url in &package.files {
                    installed &= self.path(&package, url)?.is_file();
                }
                let own = self.own_files(&package)?;
                let vision = match &package.vision {
                    // Sin descargar no se puede saber más: los del buscador ya vienen comprobados.
                    Some(url) => crate::gguf::projector_problem(&self.path(&package, url)?).is_none(),
                    None => false,
                };
                Ok(ModelInfo {
                    vision,
                    disk_bytes: own.iter().filter_map(|file| file.metadata().ok()).map(|file| file.len()).sum(),
                    removable: own.iter().any(|file| file.exists())
                        || self.root().join(&package.id).join(MANIFEST).is_file(),
                    installed,
                    active: !current.is_empty() && main == Path::new(&current),
                    downloading: downloading.contains_key(&package.id),
                    id: package.id,
                    name: package.name,
                    description: package.description,
                    memory_gb: package.memory_gb,
                    size_mb: package.size_mb,
                })
            })
            .collect()
    }

    /// Los que están enteros en el disco, con la ruta de su visión si la tienen.
    pub fn installed(&self) -> Result<Vec<InstalledModel>> {
        let mut found = Vec::new();
        for package in self.packages() {
            let files = package.files.iter().map(|url| self.path(&package, url)).collect::<Result<Vec<_>>>()?;
            let Some(model) = files.first().filter(|_| files.iter().all(|file| file.is_file())) else { continue };
            let vision = package.vision.as_ref().map(|url| self.path(&package, url)).transpose()?;
            found.push(InstalledModel {
                model: model.clone(),
                mmproj: vision.filter(|file| file.is_file()),
                name: package.name,
            });
        }
        Ok(found)
    }

    async fn hardware(&self) -> Result<Hardware> {
        let mut memory =
            self.brain.engines.memory().context("Nova aún está midiendo la memoria. Prueba en unos segundos.")?;
        if self.brain.settings().engine.gpu_layers == 0 {
            memory.gpu_free = 0;
        }
        let folder = self.root();
        let disk_free = tokio::task::spawn_blocking(move || model_search::disk_free(&folder)).await?;
        Ok(Hardware { memory, disk_free, phone: false })
    }

    pub async fn search(&self, text: &str, sort: Sort, range: Range) -> Result<SearchReply> {
        model_search::search(&self.brain.http, &self.hub, text, sort, range, self.hardware().await?).await
    }

    pub async fn details(&self, repo: &str) -> Result<Details> {
        model_search::details(&self.brain.http, &self.hub, repo, self.hardware().await?).await
    }

    /// Descarga una versión encontrada con el buscador. Devuelve su `id`.
    pub async fn install_found(self: &Arc<Self>, repo: &str, variant: &str) -> Result<String> {
        // Se vuelve a consultar: los tamaños y archivos no los decide el cliente.
        let details = self.details(repo).await?;
        if let Some(problem) = &details.problem {
            bail!("{problem}");
        }
        let variant = details
            .variants
            .iter()
            .find(|candidate| candidate.id == variant)
            .context("Esa versión ya no está en Hugging Face. Vuelve a buscar el modelo.")?;
        let package = Package::from_search(&self.hub, &details, variant)?;
        let folder = self.root().join(&package.id);
        // Con la carpeta creada puede haber una descarga a medias que continuar.
        if variant.no_space && !folder.is_dir() {
            bail!("No queda sitio en el disco para descargar este modelo.");
        }
        tokio::fs::create_dir_all(&folder).await?;
        tokio::fs::write(folder.join(MANIFEST), serde_json::to_vec_pretty(&package)?).await?;
        let id = package.id.clone();
        self.start(package)?;
        Ok(id)
    }

    /// Descarga lo que falte y deja el modelo elegido en Ajustes.
    pub fn install(self: &Arc<Self>, id: &str) -> Result<()> {
        let package = self
            .packages()
            .into_iter()
            .find(|package| package.id == id)
            .context("Ese modelo no está en el catálogo.")?;
        self.start(package)
    }

    fn start(self: &Arc<Self>, package: Package) -> Result<()> {
        let cancel = CancellationToken::new();
        {
            let mut active = self.active.lock().unwrap();
            if active.contains_key(&package.id) {
                bail!("Ese modelo ya se está descargando.");
            }
            active.insert(package.id.clone(), cancel.clone());
        }
        let models = Arc::clone(self);
        tokio::spawn(async move {
            let outcome = models.fetch(&package, &cancel).await;
            models.active.lock().unwrap().remove(&package.id);
            let error = match outcome {
                Ok(()) => None,
                Err(_) if cancel.is_cancelled() => Some("Descarga pausada.".to_string()),
                Err(error) => Some(format!("{error:#}")),
            };
            models.brain.emit(ServerEvent::DownloadProgress {
                download: DownloadProgress {
                    id: package.id,
                    file: package.name,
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

    /// Borra del disco un modelo descargado por Nova. Solo toca sus propios
    /// archivos: la carpeta se queda si alguien ha guardado algo más en ella.
    pub async fn delete(&self, id: &str) -> Result<()> {
        let package = self
            .packages()
            .into_iter()
            .find(|package| package.id == id)
            .context("Ese modelo no lo ha descargado Nova: sus archivos no se tocan.")?;
        {
            // Apuntado aquí, nadie puede empezar a descargarlo mientras se borra.
            let mut active = self.active.lock().unwrap();
            if active.contains_key(id) {
                bail!("Ese modelo se está descargando. Cancela la descarga antes de borrarlo.");
            }
            active.insert(id.into(), CancellationToken::new());
        }
        let outcome = self.delete_files(&package).await;
        self.active.lock().unwrap().remove(id);
        outcome
    }

    async fn delete_files(&self, package: &Package) -> Result<()> {
        let folder = self.root().join(&package.id);
        let files = self.own_files(package)?;
        let mut settings = self.brain.settings();
        let mut in_use = false;
        let engine = &mut settings.engine;
        for path in [&mut engine.model_path, &mut engine.mmproj_path, &mut engine.embedding_model_path] {
            if files.iter().any(|file| file == Path::new(path.trim())) {
                path.clear();
                in_use = true;
            }
        }
        if in_use {
            self.brain.save_settings(settings)?;
        }
        // Puede seguir en memoria aunque ya no sea el elegido, y Windows no
        // deja borrar un archivo abierto.
        self.brain.engines.unload_local().await;
        for file in &files {
            downloads::remove_if_exists(file).await?;
        }
        // La ficha, al final: si algo falla antes, el modelo sigue en la lista.
        downloads::remove_if_exists(&folder.join(MANIFEST)).await?;
        if let Err(error) = tokio::fs::remove_dir(&folder).await {
            tracing::info!(%error, carpeta = %folder.display(), "la carpeta del modelo no se ha quitado");
        }
        Ok(())
    }

    async fn fetch(&self, package: &Package, cancel: &CancellationToken) -> Result<()> {
        tokio::fs::create_dir_all(self.root().join(&package.id)).await?;
        for url in package.urls() {
            let file = downloads::file_name(url)?;
            let report = |progress: downloads::Progress| {
                self.brain.emit(ServerEvent::DownloadProgress {
                    download: DownloadProgress {
                        id: package.id.clone(),
                        file: file.clone(),
                        received: progress.received,
                        total: progress.total,
                        done: false,
                        error: None,
                    },
                });
            };
            downloads::download(&self.brain.http, url, &self.path(package, url)?, cancel, report).await?;
        }
        let show = |url: &String| Ok::<_, anyhow::Error>(self.path(package, url)?.display().to_string());
        let mut settings = self.brain.settings();
        settings.engine.model_path = show(package.files.first().context("Modelo sin archivos.")?)?;
        settings.engine.mmproj_path = package.vision.as_ref().map(show).transpose()?.unwrap_or_default();
        self.brain.save_settings(settings)
    }
}

/// Una ficha dañada, o copiada a otra carpeta, se ignora.
fn read_manifest(folder: &Path) -> Option<Package> {
    let package: Package = serde_json::from_slice(&std::fs::read(folder.join(MANIFEST)).ok()?).ok()?;
    let valid = folder.file_name()?.to_str()? == package.id
        && !package.files.is_empty()
        && package.urls().all(|url| downloads::file_name(url).is_ok());
    valid.then_some(package)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::{wait_for, TestBrain};
    use crate::model_search::testing::FakeHub;

    #[tokio::test]
    async fn installed_models_become_active_without_downloading_again() {
        let test = TestBrain::new(&[]);
        let models = Models::new(Arc::clone(&test.brain));
        assert!(models.list().unwrap().iter().all(|model| !model.installed));
        assert!(models.install("otro").is_err());

        let package = Package::from(&PRESETS[0]);
        for url in package.urls() {
            let path = models.path(&package, url).unwrap();
            assert!(path.starts_with(test.folder.path()));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "GGUF").unwrap();
        }
        models.fetch(&package, &CancellationToken::new()).await.unwrap();
        let info = &models.list().unwrap()[0];
        assert!(info.installed && info.active);
        assert!(test.brain.settings().engine.mmproj_path.ends_with("mmproj-F16.gguf"));
    }

    #[tokio::test]
    async fn found_models_download_every_part_and_stay_in_the_list() {
        let hub = FakeHub::start().await;
        let test = TestBrain::new(&[]);
        let models = Models::with_hub(Arc::clone(&test.brain), &hub.url);
        let mut events = test.brain.subscribe();
        assert!(models.install_found("ana/Chat-4B-GGUF", "otro.gguf").await.is_err());
        assert!(models.install_found("ana/Raro-GGUF", "Raro-Q4_K_M.gguf").await.is_err());
        let id = models.install_found("ana/Chat-4B-GGUF", "Q8_0/Chat-4B-Q8_0-00001-of-00002.gguf").await.unwrap();
        let error = wait_for(&mut events, |event| match event {
            ServerEvent::DownloadProgress { download } if download.done => Some(download.error.clone()),
            _ => None,
        })
        .await;
        assert_eq!(error, None);

        // Otra instancia lo encuentra en el disco, como tras reiniciar Nova.
        let list = Models::new(Arc::clone(&test.brain)).list().unwrap();
        let model = list.iter().find(|model| model.id == id).unwrap();
        assert!(model.installed && model.active, "{model:?}");
        assert_eq!(model.name, "Chat 4B · Q8_0");
        let engine = test.brain.settings().engine;
        assert!(engine.model_path.ends_with("Chat-4B-Q8_0-00001-of-00002.gguf"));
        assert!(engine.mmproj_path.ends_with("mmproj-F16.gguf"));
        assert!(Path::new(&engine.model_path).with_file_name("Chat-4B-Q8_0-00002-of-00002.gguf").is_file());
    }

    #[tokio::test]
    async fn deleting_a_model_touches_only_what_nova_downloaded() {
        let test = TestBrain::new(&[]);
        let models = Models::new(Arc::clone(&test.brain));
        let package = Package::from(&PRESETS[0]);
        let folder = models.root().join(&package.id);
        std::fs::create_dir_all(&folder).unwrap();
        for url in package.urls() {
            std::fs::write(models.path(&package, url).unwrap(), "GGUF").unwrap();
        }
        std::fs::write(folder.join("mmproj-F16.gguf.part"), "GG").unwrap();
        std::fs::write(folder.join("notas.txt"), "mías").unwrap();
        let outside = test.folder.path().join("externo.gguf");
        std::fs::write(&outside, "GGUF").unwrap();

        models.fetch(&package, &CancellationToken::new()).await.unwrap();
        let info = &models.list().unwrap()[0];
        assert!(info.active && info.removable && info.vision);
        std::fs::write(folder.join("mmproj-F16.gguf"), crate::gguf::testing::mmproj("proyector-nuevo")).unwrap();
        assert!(!models.list().unwrap()[0].vision);
        std::fs::write(folder.join("mmproj-F16.gguf"), "GGUF").unwrap();
        assert_eq!(info.disk_bytes, 10);

        assert!(models.delete("externo").await.is_err());
        assert!(models.delete("../models").await.is_err());
        models.active.lock().unwrap().insert(package.id.clone(), CancellationToken::new());
        assert!(models.delete(&package.id).await.is_err());
        models.active.lock().unwrap().clear();

        models.delete(&package.id).await.unwrap();
        let info = &models.list().unwrap()[0];
        assert!(!info.installed && !info.active && !info.downloading && info.disk_bytes == 0);
        let engine = test.brain.settings().engine;
        assert!(engine.model_path.is_empty() && engine.mmproj_path.is_empty());
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|file| file.unwrap().file_name()).collect();
        assert_eq!(left, ["notas.txt"]);
        assert!(outside.is_file());
    }

    #[tokio::test]
    async fn deleting_a_found_model_leaves_the_one_in_use_alone() {
        let hub = FakeHub::start().await;
        let test = TestBrain::new(&[]);
        let models = Models::with_hub(Arc::clone(&test.brain), &hub.url);
        let mut events = test.brain.subscribe();
        let id = models.install_found("ana/Chat-4B-GGUF", "Q8_0/Chat-4B-Q8_0-00001-of-00002.gguf").await.unwrap();
        wait_for(&mut events, |event| match event {
            ServerEvent::DownloadProgress { download } if download.done => Some(()),
            _ => None,
        })
        .await;
        let mut settings = test.brain.settings();
        settings.engine.model_path = "/otro/Qwen4.gguf".into();
        settings.engine.mmproj_path.clear();
        test.brain.save_settings(settings).unwrap();

        models.delete(&id).await.unwrap();
        assert!(!models.root().join(&id).exists());
        assert!(models.list().unwrap().iter().all(|model| model.id != id));
        assert_eq!(test.brain.settings().engine.model_path, "/otro/Qwen4.gguf");
    }

    #[test]
    fn folder_names_are_safe_and_unique() {
        let id = package_id("ana/Qwen4.1_35B:x", "a.gguf");
        assert!(id.starts_with("hf-qwen4-1-35b-x-") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        assert_ne!(id, package_id("ana/Qwen4.1_35B:x", "b.gguf"));
    }
}

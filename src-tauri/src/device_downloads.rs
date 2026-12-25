//! Buscar modelos en Hugging Face y descargarlos en el iPhone o el iPad.
//!
//! Van a la carpeta «Modelos» de Nova, a la vista en la app Archivos. Nova solo
//! borra los que ha descargado ella.

use crate::device_local::{LocalModels, OURS};
use crate::downloads;
use crate::model_search::{self, Details, Hardware, SearchReply, Sort};
use crate::placement::Memory;
use crate::protocol::{DownloadProgress, ServerEvent};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Un modelo que ha descargado Nova, o que está en ello.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Package {
    /// La ruta del primer archivo dentro de «Modelos».
    id: String,
    name: String,
    size_bytes: u64,
    /// Dirección y ruta dentro de «Modelos» de cada archivo.
    files: Vec<(String, String)>,
}

/// Una descarga sin terminar.
#[derive(Debug, Clone, Serialize)]
pub struct Pending {
    pub id: String,
    pub name: String,
    pub size_bytes: u64,
    pub received: u64,
    /// En marcha ahora. Si no, se puede continuar.
    pub active: bool,
}

pub type OnEvent = Arc<dyn Fn(ServerEvent) + Send + Sync>;

fn size(path: &Path) -> u64 {
    path.metadata().map_or(0, |data| data.len())
}

impl Package {
    fn new(hub: &str, details: &Details, variant: &str) -> Result<Self> {
        let variant = details
            .variants
            .iter()
            .find(|candidate| candidate.id == variant)
            .context("Esa versión ya no está en Hugging Face. Vuelve a buscar el modelo.")?;
        model_search::local_names(&variant.files)?;
        let place = |file: &model_search::RemoteFile| {
            // La ruta la escribe un desconocido: no puede salir de su carpeta.
            let safe = |part: &str| !part.is_empty() && !part.starts_with('.') && !part.contains(['\\', ':', '\0']);
            ensure!(file.path.split('/').all(safe), "El modelo tiene un nombre de archivo que Nova no puede usar.");
            let url = model_search::file_url(hub, &details.repo, &file.path)?;
            Ok((url.to_string(), format!("{}/{}", details.repo, file.path)))
        };
        let files = variant.files.iter().map(place).collect::<Result<Vec<_>>>()?;
        Ok(Self {
            id: files.first().context("Modelo sin archivos.")?.1.clone(),
            name: format!("{} · {}", details.name, variant.name),
            size_bytes: variant.size_bytes,
            files,
        })
    }

    fn paths<'a>(&'a self, folder: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
        self.files.iter().map(|(_, path)| folder.join(path))
    }

    fn ready(&self, folder: &Path) -> bool {
        self.paths(folder).all(|path| path.is_file())
    }

    /// Lo que ya está en el disco, también a medias.
    fn received(&self, folder: &Path) -> u64 {
        self.paths(folder).flat_map(|path| downloads::files_of(&path)).map(|path| size(&path)).sum()
    }
}

/// Los identificadores de los que ha descargado Nova y lo que falta por bajar.
pub(crate) fn split(packages: &[Package], folder: &Path, active: &[String]) -> (Vec<String>, Vec<Pending>) {
    let (mut own, mut pending) = (Vec::new(), Vec::new());
    for package in packages {
        let active = active.contains(&package.id);
        let received = package.received(folder);
        if package.ready(folder) && !active {
            own.push(format!("{OURS}:{}", package.id));
        } else if active || received > 0 {
            let Package { id, name, size_bytes, .. } = package.clone();
            pending.push(Pending { id, name, size_bytes, received, active });
        }
    }
    (own, pending)
}

impl LocalModels {
    async fn hardware(&self) -> Result<Hardware> {
        let (folder, room) = self.place().await?;
        let disk_free = tokio::task::spawn_blocking(move || model_search::disk_free(&folder)).await?;
        let memory = Memory { ram_total: room, unified: true, ..Memory::default() };
        Ok(Hardware { memory, disk_free, phone: true })
    }

    pub async fn search(&self, text: &str, sort: Sort) -> Result<SearchReply> {
        model_search::search(&self.http, &self.hub, text, sort, self.hardware().await?).await
    }

    pub async fn details(&self, repo: &str) -> Result<Details> {
        model_search::details(&self.http, &self.hub, repo, self.hardware().await?).await
    }

    /// Empieza a descargar una versión encontrada con el buscador.
    pub async fn install(self: &Arc<Self>, repo: &str, variant: &str, on_event: OnEvent) -> Result<()> {
        let details = self.details(repo).await?;
        if let Some(problem) = &details.problem {
            bail!("{problem}");
        }
        let package = Package::new(&self.hub, &details, variant)?;
        let (folder, _) = self.place().await?;
        let missing = package.size_bytes.saturating_sub(package.received(&folder));
        if missing + (1 << 30) > details.hardware.disk_free {
            bail!("No queda sitio en este dispositivo para descargar este modelo.");
        }
        self.change_packages(|packages| {
            packages.retain(|known| known.id != package.id && known.received(&folder) > 0);
            packages.push(package.clone());
        })?;
        self.fetch(package, folder, on_event)
    }

    /// Sigue una descarga que se quedó a medias.
    pub async fn resume(self: &Arc<Self>, id: &str, on_event: OnEvent) -> Result<()> {
        let (folder, _) = self.place().await?;
        self.fetch(self.package(id)?, folder, on_event)
    }

    /// Para la descarga. Lo bajado se queda para continuar otro día.
    pub fn pause(&self, id: &str) {
        if let Some(cancel) = self.active.lock().unwrap().get(id) {
            cancel.cancel();
        }
    }

    /// Borra un modelo que descargó Nova, entero o a medias.
    pub async fn delete(&self, id: &str) -> Result<()> {
        let id = id.strip_prefix(OURS).and_then(|id| id.strip_prefix(':')).unwrap_or(id);
        let package = self.package(id)?;
        if self.active.lock().unwrap().contains_key(id) {
            bail!("Ese modelo se está descargando. Para la descarga antes de borrarlo.");
        }
        self.free().await?;
        let (folder, _) = self.place().await?;
        for path in package.paths(&folder) {
            for file in downloads::files_of(&path) {
                downloads::remove_if_exists(&file).await?;
            }
            // Las carpetas que se quedan vacías. Con algo dentro, no se borran.
            for parent in path.ancestors().skip(1).take_while(|parent| *parent != folder) {
                if std::fs::remove_dir(parent).is_err() {
                    break;
                }
            }
        }
        self.change_packages(|packages| packages.retain(|known| known.id != id))
    }

    fn package(&self, id: &str) -> Result<Package> {
        let packages = self.packages();
        let found = packages.into_iter().find(|package| package.id == id);
        found.context("Ese modelo no lo ha descargado Nova: sus archivos no se tocan.")
    }

    fn fetch(self: &Arc<Self>, package: Package, folder: PathBuf, on_event: OnEvent) -> Result<()> {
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
            models.awake(true).await;
            let outcome = models.fetch_files(&package, &folder, &cancel, &on_event).await;
            models.active.lock().unwrap().remove(&package.id);
            models.awake(false).await;
            let error = match outcome {
                Ok(()) => None,
                Err(_) if cancel.is_cancelled() => Some("Descarga pausada.".to_string()),
                Err(error) => Some(format!("{error:#}")),
            };
            let (id, file) = (package.id, package.name);
            let download = DownloadProgress { id, file, received: 0, total: None, done: true, error };
            on_event(ServerEvent::DownloadProgress { download });
        });
        Ok(())
    }

    async fn fetch_files(
        &self,
        package: &Package,
        folder: &Path,
        cancel: &CancellationToken,
        on_event: &OnEvent,
    ) -> Result<()> {
        let mut before = 0;
        for (url, path) in &package.files {
            let path = folder.join(path);
            tokio::fs::create_dir_all(path.parent().context("Ruta sin carpeta.")?).await?;
            let report = |progress: downloads::Progress| {
                on_event(ServerEvent::DownloadProgress {
                    download: DownloadProgress {
                        id: package.id.clone(),
                        file: package.name.clone(),
                        received: before + progress.received,
                        total: Some(package.size_bytes),
                        done: false,
                        error: None,
                    },
                });
            };
            downloads::download(&self.http, url, &path, cancel, report).await?;
            before += size(&path);
        }
        Ok(())
    }
}

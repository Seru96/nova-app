//! Une `device_local` con la app Archivos, a través del puente en Swift, y con
//! llama.cpp.

use crate::device_images::StableDiffusion;
use crate::device_llama::Llama;
use crate::device_local::{Event, LocalModels, Picked, Shelf, Start};
use anyhow::{anyhow, Result};
use futures_util::future::BoxFuture;
use std::path::Path;
use std::sync::Arc;
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_device_model::DeviceModel as Bridge;

extern "C" {
    fn os_proc_available_memory() -> usize;
}

/// Lo que iOS deja ocupar todavía a Nova.
fn left() -> u64 {
    // SAFETY: función de C sin argumentos, disponible desde iOS 13.
    unsafe { os_proc_available_memory() as u64 }
}

struct FilesApp(AppHandle);

pub fn open(app: &AppHandle, data_dir: &Path) -> Result<(Arc<LocalModels>, Arc<StableDiffusion>)> {
    let (shelf, runner) = (Arc::new(FilesApp(app.clone())), Arc::new(Llama::start(left)?));
    let local = LocalModels::new(shelf, runner, data_dir.join("device-models.json"))?;
    Ok((Arc::new(local), Arc::new(StableDiffusion { left })))
}

impl FilesApp {
    fn bridge(&self) -> &Bridge<Wry> {
        self.0.state::<Bridge<Wry>>().inner()
    }
}

impl Shelf for FilesApp {
    fn start(&self, on_event: Box<dyn Fn(Event) + Send + Sync>) -> BoxFuture<'_, Result<Start>> {
        Box::pin(async move {
            let on_event = move |name: String| match serde_json::from_value(name.into()) {
                Ok(event) => on_event(event),
                Err(error) => tracing::warn!(%error, "aviso de iOS desconocido"),
            };
            let start = self.bridge().start_models(on_event).await.map_err(|error| anyhow!(error))?;
            Ok(serde_json::from_value(start)?)
        })
    }

    fn pick(&self, folder: bool) -> BoxFuture<'_, Result<Vec<Picked>>> {
        Box::pin(async move {
            let picked = self.bridge().pick_models(folder).await.map_err(|error| anyhow!(error))?;
            Ok(serde_json::from_value(picked["items"].clone())?)
        })
    }

    fn open(&self, bookmark: String) -> BoxFuture<'_, Result<Picked>> {
        Box::pin(async move {
            let opened = self.bridge().open_models(bookmark).await.map_err(|error| anyhow!(error))?;
            Ok(serde_json::from_value(opened)?)
        })
    }

    fn close(&self, path: String) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Err(error) = self.bridge().close_models(path).await {
                tracing::warn!(%error, "no se pudo cerrar una carpeta");
            }
        })
    }

    fn awake(&self, on: bool) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Err(error) = self.bridge().keep_awake(on).await {
                tracing::warn!(%error, "no se pudo cambiar el apagado de la pantalla");
            }
        })
    }

    fn download(&self, path: String) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { self.bridge().download_model(path).await.map_err(|error| anyhow!(error)) })
    }
}

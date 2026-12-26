//! `ModelEngine`: una sola interfaz para el modelo embebido y las APIs.

use crate::placement::Memory;
use crate::protocol::{EngineState, EngineStatus, ProjectModel};
use crate::secrets::Secrets;
use crate::settings::{CloudProvider, EnginePolicy, EngineSettings, Settings};
use anyhow::{bail, Result};
#[cfg(test)]
use async_trait::async_trait;
use std::sync::{Arc, RwLock};
#[cfg(test)]
use tokio_util::sync::CancellationToken;

pub use crate::engine::{EngineMessage, GenerateRequest, ImageData, Meter, ModelEngine, OutputFormat, TokenSink, CANCELLED};

/// La respuesta no terminaba: ha llegado al tope o se repetía.
pub fn too_long(error: &anyhow::Error) -> bool {
    format!("{error:#}").contains("límite de longitud")
}

/// Lo escrito hasta el tope o hasta empezar a repetirse, por si se puede aprovechar.
#[derive(Debug, thiserror::Error)]
#[error("La respuesta del modelo local ha llegado al límite de longitud.")]
pub struct CutShort(pub String);

/// Si el final de `text` es el mismo fragmento una y otra vez, lo escrito con el
/// fragmento una sola vez. Exige bastante texto para no confundirlo con una tabla o
/// una lista con filas iguales.
pub fn without_loop(text: &str) -> Option<&str> {
    const TAIL: usize = 2_000;
    const MAX_PERIOD: usize = 400;
    let start = text.len().checked_sub(TAIL)?;
    let bytes = text.as_bytes();
    let tail = &bytes[start..];
    let period = (1..=MAX_PERIOD).find(|&period| tail[period..] == tail[..TAIL - period])?;
    let mut end = text.len();
    while end >= 2 * period && bytes[end - period..end] == bytes[end - 2 * period..end - period] {
        end -= period;
    }
    // Todos los cortes caen en el mismo sitio del fragmento, y el último es un límite.
    text.get(..end)
}

/// Elige motor según la política y la tarea.
pub struct EngineRouter {
    local: Arc<dyn LocalModel>,
    settings: Arc<RwLock<Settings>>,
    secrets: Arc<Secrets>,
}

/// Lo que el enrutador necesita saber del modelo embebido.
pub trait LocalModel: ModelEngine {
    fn status(&self) -> EngineStatus;
    fn is_available(&self) -> bool;
    /// Memoria del equipo, o `None` si todavía no se ha medido.
    fn memory(&self) -> Option<Memory>;
    /// Empieza a cargar el modelo elegido, sin esperar a la primera pregunta.
    fn preload(&self) {}
    /// El mismo motor con otro modelo. Comparten la memoria: al cambiar de uno a
    /// otro, el anterior se descarga antes.
    fn with_model(&self, _path: &str, _mmproj: &str) -> Option<Arc<dyn ModelEngine>> {
        None
    }
}

impl EngineRouter {
    pub fn new(local: Arc<dyn LocalModel>, settings: Arc<RwLock<Settings>>, secrets: Arc<Secrets>) -> Self {
        Self { local, settings, secrets }
    }

    fn engine_settings(&self) -> EngineSettings {
        self.settings.read().unwrap().engine.clone()
    }

    fn local(&self) -> Option<Arc<dyn ModelEngine>> {
        self.local.is_available().then(|| Arc::clone(&self.local) as Arc<dyn ModelEngine>)
    }

    fn cloud(&self) -> Result<Option<Arc<dyn ModelEngine>>> {
        self.cloud_of(self.engine_settings().cloud_provider)
    }

    fn cloud_of(&self, provider: CloudProvider) -> Result<Option<Arc<dyn ModelEngine>>> {
        let settings = self.engine_settings();
        let Some(key) = self.cloud_key(&settings, provider)? else { return Ok(None) };
        let model = match provider {
            CloudProvider::Claude => settings.claude_model,
            CloudProvider::Openai => settings.openai_model,
            CloudProvider::Gemini => settings.gemini_model,
        };
        Ok(Some(crate::cloud_engines::build(provider, model, &settings.openai_base_url, key)?))
    }

    /// `true` si ese proveedor se puede usar: tiene clave o no la necesita.
    pub fn cloud_ready(&self, provider: CloudProvider) -> Result<bool> {
        Ok(self.cloud_key(&self.engine_settings(), provider)?.is_some())
    }

    fn cloud_key(&self, settings: &EngineSettings, provider: CloudProvider) -> Result<Option<String>> {
        let (secret, custom) = match provider {
            CloudProvider::Claude => ("claude_api_key", false),
            CloudProvider::Openai => (
                "openai_api_key",
                settings.openai_base_url != EngineSettings::default().openai_base_url,
            ),
            CloudProvider::Gemini => ("gemini_api_key", false),
        };
        let key = self.secrets.get(secret)?.unwrap_or_default();
        // Un servidor propio compatible con OpenAI puede no pedir clave.
        Ok((!key.is_empty() || custom).then_some(key))
    }

    /// Motor para el chat y para los agentes de la raíz.
    pub fn interactive(&self) -> Result<Arc<dyn ModelEngine>> {
        let (local, cloud) = (self.local(), self.cloud()?);
        let chosen = match self.engine_settings().policy {
            EnginePolicy::Local => local,
            EnginePolicy::Hybrid => local.or(cloud),
            EnginePolicy::Cloud => cloud.or(local),
        };
        match chosen {
            Some(engine) => Ok(engine),
            None => bail!(
                "No hay ningún modelo listo. Descarga uno local o añade una clave de API en Ajustes › Modelo."
            ),
        }
    }

    /// El que se ha elegido para un proyecto, o el de Nova.
    pub fn chosen(&self, model: Option<&ProjectModel>) -> Result<Arc<dyn ModelEngine>> {
        let Some(model) = model else { return self.interactive() };
        let engine = if let Some(path) = model.id.strip_prefix("local:") {
            let settings = self.engine_settings();
            if settings.model_path.trim() == path {
                self.local()
            } else if std::path::Path::new(path).is_file() {
                self.local.with_model(path, &model.mmproj)
            } else {
                None
            }
        } else {
            match crate::model_choice::PROVIDERS.iter().find(|(_, id, _)| *id == model.id) {
                Some((provider, ..)) => self.cloud_of(*provider)?,
                None => None,
            }
        };
        match engine {
            Some(engine) => Ok(engine),
            None => bail!("El modelo «{}», elegido para este proyecto, ya no está disponible. Elige otro en el proyecto.", model.name),
        }
    }

    /// Motor de refuerzo cuando el local se atasca. Solo existe en modo híbrido.
    pub fn escalation(&self) -> Result<Option<Arc<dyn ModelEngine>>> {
        match self.engine_settings().policy {
            EnginePolicy::Hybrid if self.local.is_available() => self.cloud(),
            _ => Ok(None),
        }
    }

    /// Motor que entiende imágenes: las del chat y las capturas de pantalla.
    pub fn vision(&self) -> Result<Arc<dyn ModelEngine>> {
        let policy = self.engine_settings().policy;
        let local = self.local().filter(|engine| engine.supports_vision());
        let cloud = if policy == EnginePolicy::Local { None } else { self.cloud()? };
        let chosen = if policy == EnginePolicy::Cloud { cloud.or(local) } else { local.or(cloud) };
        match chosen {
            Some(engine) => Ok(engine),
            None => bail!(
                "El modelo que usa Nova no entiende imágenes. En Ajustes › Modelo, instala uno con visión, añade el \
                 archivo mmproj del que ya tienes o usa una API."
            ),
        }
    }

    /// Motor para leer correo: local salvo permiso expreso.
    pub fn private(&self) -> Result<Arc<dyn ModelEngine>> {
        if let Some(local) = self.local() {
            return Ok(local);
        }
        if self.settings.read().unwrap().watcher.allow_cloud_email {
            if let Some(cloud) = self.cloud()? {
                return Ok(cloud);
            }
        }
        bail!("Hace falta un modelo local para revisar el correo, o permitir la API en Ajustes › Correo.")
    }

    pub async fn embed(&self, text: &str) -> Option<Vec<f32>> {
        match self.local.embed(text).await {
            Ok(vector) => vector,
            Err(error) => {
                tracing::warn!(%error, "sin embeddings: se usa la búsqueda por palabras");
                None
            }
        }
    }

    pub fn memory(&self) -> Option<Memory> {
        self.local.memory()
    }

    pub fn preload_local(&self) {
        if self.local.is_available() {
            self.local.preload();
        }
    }

    pub async fn lend_local(&self) -> Result<std::sync::mpsc::Sender<()>> {
        self.local.lend().await
    }

    pub async fn unload_local(&self) {
        self.local.unload().await;
    }

    pub fn status(&self) -> EngineStatus {
        let local = self.local.status();
        match self.interactive() {
            Ok(engine) if !engine.is_local() => EngineStatus {
                screen: None,
                can_redesign: None,
                state: EngineState::Ready,
                engine: engine.name(),
                vision: engine.supports_vision(),
                detail: None,
                cpu_notice: None,
            },
            // En modo híbrido, las imágenes pueden ir a la API aunque el local no las entienda.
            Ok(_) => EngineStatus { vision: self.vision().is_ok(), ..local },
            Err(error) => EngineStatus {
                screen: None,
                can_redesign: None,
                state: if local.state == EngineState::Error { EngineState::Error } else { EngineState::Unconfigured },
                engine: String::new(),
                vision: false,
                detail: local.detail.or(Some(error.to_string())),
                cpu_notice: None,
            },
        }
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// Motor con respuestas escritas de antemano que guarda lo que recibe.
    #[derive(Default)]
    pub struct ScriptedEngine {
        pub replies: Mutex<VecDeque<String>>,
        pub requests: Mutex<Vec<GenerateRequest>>,
        pub vision: bool,
    }

    /// En el guion, una respuesta que llega al tope sin terminar.
    pub const TOO_LONG: &str = "<sin fin>";
    /// Al final de una respuesta del guion, la deja a medias hasta que se para.
    pub const STILL_WRITING: &str = "<escribiendo>";

    impl ScriptedEngine {
        pub fn new(replies: &[&str]) -> Self {
            Self {
                replies: Mutex::new(replies.iter().map(|reply| reply.to_string()).collect()),
                ..Self::default()
            }
        }
    }

    #[async_trait]
    impl ModelEngine for ScriptedEngine {
        fn name(&self) -> String {
            "guion".into()
        }
        fn is_local(&self) -> bool {
            true
        }
        fn supports_vision(&self) -> bool {
            self.vision
        }
        fn context_window(&self) -> usize {
            16_384
        }
        async fn generate(
            &self,
            request: GenerateRequest,
            sink: Option<TokenSink>,
            cancel: CancellationToken,
        ) -> Result<String> {
            let meter = request.meter.clone();
            self.requests.lock().unwrap().push(request);
            if cancel.is_cancelled() {
                bail!(CANCELLED);
            }
            let Some(reply) = self.replies.lock().unwrap().pop_front() else {
                bail!("el guion se ha acabado");
            };
            if let Some(cut) = reply.strip_prefix(TOO_LONG).filter(|cut| !cut.is_empty()) {
                return Err(CutShort(cut.into()).into());
            }
            if reply == TOO_LONG {
                bail!("La respuesta del modelo local ha llegado al límite de longitud.");
            }
            if let Some(start) = reply.strip_suffix(STILL_WRITING) {
                if let Some(sink) = sink {
                    let _ = sink.send(start.to_string());
                }
                cancel.cancelled().await;
                bail!(CANCELLED);
            }
            if let Some(sink) = sink {
                for piece in reply.split_inclusive(' ') {
                    let _ = sink.send(piece.to_string());
                }
            }
            meter.add(20, std::time::Duration::from_secs(1));
            Ok(reply)
        }
    }

    impl LocalModel for ScriptedEngine {
        fn status(&self) -> EngineStatus {
            EngineStatus {
                screen: None,
                can_redesign: None,
                state: EngineState::Ready,
                engine: self.name(),
                vision: self.vision,
                detail: None,
                cpu_notice: None,
            }
        }
        fn is_available(&self) -> bool {
            true
        }
        fn memory(&self) -> Option<Memory> {
            Some(Memory { gpu_total: 8 << 30, gpu_free: 7 << 30, ram_total: 32 << 30, unified: false })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_is_told_apart_from_long_content() {
        let long: String = (0..400).map(|n| format!("| fila {n} | dato |\\n")).collect();
        assert!(without_loop(&long).is_none());
        assert!(without_loop(&"| | | |\\n".repeat(60)).is_none());
        let looped = format!("{long}{}", "y así sucesivamente, ".repeat(120));
        assert_eq!(without_loop(&looped), Some(format!("{long}y así sucesivamente, ").as_str()));
    }
}

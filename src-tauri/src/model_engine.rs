//! `ModelEngine`: una sola interfaz para el modelo embebido y las APIs.

use crate::placement::Memory;
use crate::protocol::{EngineState, EngineStatus, Role};
use crate::secrets::Secrets;
use crate::settings::{CloudProvider, EnginePolicy, EngineSettings, Settings};
use anyhow::{bail, Result};
use async_trait::async_trait;
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Imagen JPEG codificada en base64.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageData {
    pub jpeg_base64: String,
}

#[derive(Debug, Clone)]
pub struct EngineMessage {
    pub role: Role,
    pub text: String,
    pub images: Vec<ImageData>,
}

impl EngineMessage {
    pub fn new(role: Role, text: impl Into<String>) -> Self {
        Self { role, text: text.into(), images: Vec::new() }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::new(Role::User, text)
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self::new(Role::Assistant, text)
    }
}

/// La respuesta no terminaba: ha llegado al tope o se repetía.
pub fn too_long(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}");
    text.contains("límite de longitud") || text.contains(LOOPING)
}

pub const LOOPING: &str = "El modelo local se repetía sin terminar la respuesta.";

/// El final de `text` es el mismo fragmento una y otra vez. Exige bastante
/// texto para no confundirlo con una tabla o una lista con filas iguales.
pub fn is_looping(text: &str) -> bool {
    const TAIL: usize = 2_000;
    const MAX_PERIOD: usize = 400;
    let Some(start) = text.len().checked_sub(TAIL) else { return false };
    let tail = &text.as_bytes()[start..];
    (1..=MAX_PERIOD).any(|period| tail[period..] == tail[..TAIL - period])
}

/// Formato que se exige a la respuesta.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OutputFormat {
    #[default]
    Text,
    /// Un objeto JSON. El modelo local lo cumple por gramática.
    Json { grammar: String },
}

#[derive(Debug, Clone)]
pub struct GenerateRequest {
    pub system: String,
    pub messages: Vec<EngineMessage>,
    pub max_tokens: u32,
    pub format: OutputFormat,
}

/// Canal por el que salen los fragmentos según se generan.
pub type TokenSink = mpsc::UnboundedSender<String>;

#[async_trait]
pub trait ModelEngine: Send + Sync {
    /// Nombre visible, por ejemplo `local · Qwen3.5-9B` o `claude-opus-5-6`.
    fn name(&self) -> String;
    fn is_local(&self) -> bool;
    fn supports_vision(&self) -> bool;
    /// Tokens que caben entre la petición y la respuesta.
    fn context_window(&self) -> usize;

    /// Genera una respuesta. Los fragmentos se emiten por `sink` y el texto
    /// completo se devuelve al final. Cancelar es un error.
    async fn generate(
        &self,
        request: GenerateRequest,
        sink: Option<TokenSink>,
        cancel: CancellationToken,
    ) -> Result<String>;

    /// Vector normalizado para la memoria semántica, si el motor sabe hacerlo.
    async fn embed(&self, _text: &str) -> Result<Option<Vec<f32>>> {
        Ok(None)
    }

    /// Libera la memoria del modelo.
    async fn unload(&self) {}

    async fn lend(&self) -> Result<std::sync::mpsc::Sender<()>> {
        Ok(std::sync::mpsc::channel().0)
    }
}

pub const CANCELLED: &str = "Cancelado";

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
        let settings = self.engine_settings();
        let Some(key) = self.cloud_key(&settings, settings.cloud_provider)? else { return Ok(None) };
        Ok(Some(crate::cloud_engines::build(&settings, key)?))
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
                can_redesign: None,
                state: EngineState::Ready,
                engine: engine.name(),
                vision: engine.supports_vision(),
                detail: None,
            },
            // En modo híbrido, las imágenes pueden ir a la API aunque el local no las entienda.
            Ok(_) => EngineStatus { vision: self.vision().is_ok(), ..local },
            Err(error) => EngineStatus {
                can_redesign: None,
                state: if local.state == EngineState::Error { EngineState::Error } else { EngineState::Unconfigured },
                engine: String::new(),
                vision: false,
                detail: local.detail.or(Some(error.to_string())),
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
            self.requests.lock().unwrap().push(request);
            if cancel.is_cancelled() {
                bail!(CANCELLED);
            }
            let Some(reply) = self.replies.lock().unwrap().pop_front() else {
                bail!("el guion se ha acabado");
            };
            if reply == TOO_LONG {
                bail!("La respuesta del modelo local ha llegado al límite de longitud.");
            }
            if let Some(sink) = sink {
                for piece in reply.split_inclusive(' ') {
                    let _ = sink.send(piece.to_string());
                }
            }
            Ok(reply)
        }
    }

    impl LocalModel for ScriptedEngine {
        fn status(&self) -> EngineStatus {
            EngineStatus {
                can_redesign: None,
                state: EngineState::Ready,
                engine: self.name(),
                vision: self.vision,
                detail: None,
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
        assert!(!is_looping(&long));
        assert!(!is_looping(&"| | | |\\n".repeat(60)));
        assert!(is_looping(&format!("{long}{}", "y así sucesivamente, ".repeat(120))));
    }
}

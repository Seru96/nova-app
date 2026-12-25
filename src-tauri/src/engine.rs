use crate::protocol::Role;
use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudProvider {
    Claude,
    Openai,
    Gemini,
}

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
    fn screen_destination(&self) -> Option<(CloudProvider, &str)> {
        None
    }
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

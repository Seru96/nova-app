use crate::protocol::Role;
use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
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
    /// Donde el motor apunta lo rápido que ha escrito.
    pub meter: Meter,
}

/// Suma los tokens escritos y el tiempo que han llevado, sin contar la carga del
/// modelo ni la lectura de la petición. Sin datos reales no hay velocidad.
#[derive(Debug, Clone, Default)]
pub struct Meter(Arc<Mutex<(u64, Duration)>>);

impl Meter {
    pub fn add(&self, tokens: u64, time: Duration) {
        if tokens > 0 && !time.is_zero() {
            let mut total = self.0.lock().unwrap();
            total.0 += tokens;
            total.1 += time;
        }
    }

    pub fn tokens_per_second(&self) -> Option<f32> {
        let (tokens, time) = *self.0.lock().unwrap();
        (tokens > 0).then_some((tokens as f64 / time.as_secs_f64()) as f32)
    }
}

/// Tiempo entre el primer y el último fragmento que llega de la nube.
#[derive(Default)]
pub struct Span(Option<(Instant, Instant)>);

impl Span {
    /// Si la respuesta llega casi de golpe, el tiempo no dice nada del modelo.
    const SHORTEST: Duration = Duration::from_millis(200);

    pub fn tick(&mut self) {
        let now = Instant::now();
        self.0.get_or_insert((now, now)).1 = now;
    }

    pub fn record(&self, tokens: u64, meter: &Meter) {
        let time = self.0.map_or(Duration::ZERO, |(first, last)| last - first);
        if time >= Self::SHORTEST {
            meter.add(tokens, time);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_adds_up_every_step_and_needs_real_data() {
        let meter = Meter::default();
        meter.add(0, Duration::from_secs(1));
        meter.add(5, Duration::ZERO);
        assert_eq!(meter.tokens_per_second(), None);
        meter.add(30, Duration::from_secs(1));
        meter.clone().add(30, Duration::from_secs(3));
        assert_eq!(meter.tokens_per_second(), Some(15.0));

        let (span, meter) = (Span(Some((Instant::now(), Instant::now()))), Meter::default());
        span.record(500, &meter);
        assert_eq!(meter.tokens_per_second(), None, "llegó de golpe");
    }
}

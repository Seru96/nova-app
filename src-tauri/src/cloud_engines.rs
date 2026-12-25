//! Motores en la nube: Claude con su SDK oficial, OpenAI (o cualquier servidor
//! compatible) y Gemini por HTTP.

use crate::engine::{
    CloudProvider, EngineMessage, GenerateRequest, Meter, ModelEngine, OutputFormat, Span, TokenSink, CANCELLED,
};
use crate::protocol::Role;
use anthropic::types::beta::messages as claude;
use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Sin recibir nada durante este tiempo se da la respuesta por perdida.
const STALL: Duration = Duration::from_secs(180);

pub fn build(provider: CloudProvider, model: String, base: &str, key: String) -> Result<Arc<dyn ModelEngine>> {
    Ok(match provider {
        CloudProvider::Claude => Arc::new(Claude::new(model, key, None)?),
        CloudProvider::Openai => {
            Arc::new(OpenAi { http: http()?, base: base.trim_end_matches('/').to_string(), model, key })
        }
        CloudProvider::Gemini => Arc::new(Gemini {
            http: http()?,
            base: "https://generativelanguage.googleapis.com/v1beta".into(),
            model,
            key,
        }),
    })
}

fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).read_timeout(STALL).build()?)
}

// ----------------------------------------------------------------- Claude ---

pub struct Claude {
    client: anthropic::Client,
    model: String,
}

impl Claude {
    pub fn new(model: String, key: String, base: Option<String>) -> Result<Self> {
        let mut builder = anthropic::Client::builder().api_key(key).read_timeout(STALL);
        if let Some(base) = base {
            builder = builder.base_url(base);
        }
        Ok(Self { client: builder.build()?, model })
    }

    fn params(&self, request: &GenerateRequest) -> Result<claude::MessageCreateParams> {
        let messages = merge_turns(&request.messages)
            .into_iter()
            .map(|message| {
                let mut blocks: Vec<claude::BetaContentBlockParam> = Vec::new();
                for image in message.images {
                    blocks.push(
                        claude::BetaImageBlockParam::new(claude::BetaImageBlockParamSource::base64(
                            image.jpeg_base64,
                            claude::BetaBase64ImageSourceMediaType::Jpeg,
                        ))
                        .into(),
                    );
                }
                blocks.push(claude::BetaContentBlockParam::text(message.text));
                match message.role {
                    Role::Assistant => claude::BetaMessageParam::assistant(blocks),
                    _ => claude::BetaMessageParam::user(blocks),
                }
            })
            .collect::<Vec<_>>();
        // El razonamiento adaptativo cuenta dentro de `max_tokens`: hay que
        // dejarle sitio o la respuesta saldría cortada.
        let max_tokens = i64::from(request.max_tokens.max(16_000));
        Ok(claude::MessageCreateParams::new(self.model.as_str(), messages, max_tokens)
            .system(request.system.as_str())
            .cache_control(claude::BetaCacheControlEphemeral::new())
            .output_config(claude::BetaOutputConfig::new().effort(claude::BetaEffortLevel::Medium))
            // Si un filtro rechaza la petición, la API la repite con otro modelo.
            .add_beta("server-side-fallback-2026-07-01")
            .fallbacks(claude::BetaFallbacksParam::Default))
    }
}

#[async_trait]
impl ModelEngine for Claude {
    fn screen_destination(&self) -> Option<(CloudProvider, &str)> {
        Some((CloudProvider::Claude, ""))
    }

    fn name(&self) -> String {
        self.model.clone()
    }
    fn is_local(&self) -> bool {
        false
    }
    fn supports_vision(&self) -> bool {
        true
    }
    fn context_window(&self) -> usize {
        200_000
    }

    async fn generate(
        &self,
        request: GenerateRequest,
        sink: Option<TokenSink>,
        cancel: CancellationToken,
    ) -> Result<String> {
        let params = self.params(&request)?;
        let work = async {
            let mut stream = self.client.beta().messages().create_stream(params).accumulate().await?;
            let mut span = Span::default();
            while let Some(event) = stream.try_next().await? {
                // El razonamiento cuenta como salida y también abre un bloque.
                if matches!(
                    event,
                    claude::BetaMessageStreamEvent::ContentBlockStart(_)
                        | claude::BetaMessageStreamEvent::ContentBlockDelta(_)
                ) {
                    span.tick();
                }
                if let (Some(text), Some(sink)) = (event.text_delta(), &sink) {
                    let _ = sink.send(text.to_string());
                }
            }
            let message = stream.final_message().await?;
            span.record(message.usage.output_tokens.max(0) as u64, &request.meter);
            match &message.stop_reason {
                Some(claude::BetaStopReason::Refusal) => bail!("Claude ha rechazado esta petición."),
                Some(claude::BetaStopReason::MaxTokens) => {
                    bail!("La respuesta de Claude ha llegado al límite de longitud.")
                }
                _ => Ok(message.text()),
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => bail!(CANCELLED),
            result = work => result.context("Claude"),
        }
    }
}

/// Une turnos seguidos del mismo autor: las APIs esperan que se alternen.
fn merge_turns(messages: &[EngineMessage]) -> Vec<EngineMessage> {
    let mut merged: Vec<EngineMessage> = Vec::new();
    for message in messages.iter().filter(|m| !m.text.trim().is_empty() || !m.images.is_empty()) {
        match merged.last_mut() {
            Some(last) if last.role == message.role => {
                last.text.push_str("\n\n");
                last.text.push_str(&message.text);
                last.images.extend(message.images.iter().cloned());
            }
            _ => merged.push(message.clone()),
        }
    }
    merged
}

// ----------------------------------------------------------------- OpenAI ---

pub struct OpenAi {
    http: reqwest::Client,
    base: String,
    model: String,
    key: String,
}

impl OpenAi {
    fn body(&self, request: &GenerateRequest) -> Value {
        let mut messages = vec![json!({"role": "system", "content": request.system})];
        for message in merge_turns(&request.messages) {
            let role = if message.role == Role::Assistant { "assistant" } else { "user" };
            let content = if message.images.is_empty() {
                json!(message.text)
            } else {
                let mut parts = vec![json!({"type": "text", "text": message.text})];
                parts.extend(message.images.iter().map(|image| {
                    json!({"type": "image_url", "image_url": {
                        "url": format!("data:image/jpeg;base64,{}", image.jpeg_base64)
                    }})
                }));
                json!(parts)
            };
            messages.push(json!({"role": role, "content": content}));
        }
        let mut body = json!({"model": self.model, "messages": messages, "stream": true,
            "stream_options": {"include_usage": true}});
        if request.format != OutputFormat::Text {
            body["response_format"] = json!({"type": "json_object"});
        }
        body
    }
}

#[async_trait]
impl ModelEngine for OpenAi {
    fn screen_destination(&self) -> Option<(CloudProvider, &str)> {
        Some((CloudProvider::Openai, &self.base))
    }

    fn name(&self) -> String {
        self.model.clone()
    }
    fn is_local(&self) -> bool {
        false
    }
    fn supports_vision(&self) -> bool {
        true
    }
    fn context_window(&self) -> usize {
        128_000
    }

    async fn generate(
        &self,
        request: GenerateRequest,
        sink: Option<TokenSink>,
        cancel: CancellationToken,
    ) -> Result<String> {
        let call = |body: &Value| {
            let call = self.http.post(format!("{}/chat/completions", self.base)).json(body);
            if self.key.is_empty() {
                call
            } else {
                call.bearer_auth(&self.key)
            }
        };
        let parse = |event: &Value| {
            let choice = &event["choices"][0];
            let stop = match choice["finish_reason"].as_str() {
                Some("length") => Some("La respuesta ha llegado al límite de longitud."),
                Some("content_filter") => Some("El filtro de contenido ha cortado la respuesta."),
                _ => None,
            };
            let delta = &choice["delta"];
            let usage = &event["usage"];
            Piece {
                text: delta["content"].as_str().unwrap_or_default().into(),
                stop,
                thinking: ["reasoning_content", "reasoning"]
                    .iter()
                    .any(|name| delta[name].as_str().is_some_and(|text| !text.is_empty())),
                tokens: usage["completion_tokens"].as_u64(),
                hidden: usage["completion_tokens_details"]["reasoning_tokens"].as_u64().unwrap_or_default(),
            }
        };
        let work = async {
            let mut body = self.body(&request);
            match stream_text(call(&body), sink.clone(), &request.meter, parse).await {
                // Algún servidor compatible no conoce la opción que pide los tokens.
                Err(error) if rejects_usage(&error) => {
                    body.as_object_mut().map(|body| body.remove("stream_options"));
                    stream_text(call(&body), sink, &request.meter, parse).await
                }
                result => result,
            }
        };
        tokio::select! {
            _ = cancel.cancelled() => bail!(CANCELLED),
            result = work => result.with_context(|| self.model.clone()),
        }
    }
}

// ----------------------------------------------------------------- Gemini ---

pub struct Gemini {
    http: reqwest::Client,
    base: String,
    model: String,
    key: String,
}

impl Gemini {
    fn body(&self, request: &GenerateRequest) -> Value {
        let contents: Vec<Value> = merge_turns(&request.messages)
            .into_iter()
            .map(|message| {
                let mut parts: Vec<Value> = message
                    .images
                    .iter()
                    .map(|image| json!({"inlineData": {"mimeType": "image/jpeg", "data": image.jpeg_base64}}))
                    .collect();
                parts.push(json!({"text": message.text}));
                let role = if message.role == Role::Assistant { "model" } else { "user" };
                json!({"role": role, "parts": parts})
            })
            .collect();
        let mut body = json!({
            "systemInstruction": {"parts": [{"text": request.system}]},
            "contents": contents,
        });
        if request.format != OutputFormat::Text {
            body["generationConfig"] = json!({"responseMimeType": "application/json"});
        }
        body
    }
}

#[async_trait]
impl ModelEngine for Gemini {
    fn screen_destination(&self) -> Option<(CloudProvider, &str)> {
        Some((CloudProvider::Gemini, ""))
    }

    fn name(&self) -> String {
        self.model.clone()
    }
    fn is_local(&self) -> bool {
        false
    }
    fn supports_vision(&self) -> bool {
        true
    }
    fn context_window(&self) -> usize {
        200_000
    }

    async fn generate(
        &self,
        request: GenerateRequest,
        sink: Option<TokenSink>,
        cancel: CancellationToken,
    ) -> Result<String> {
        let call = self
            .http
            .post(format!("{}/models/{}:streamGenerateContent", self.base, self.model))
            .query(&[("alt", "sse")])
            .header("x-goog-api-key", &self.key)
            .json(&self.body(&request));
        let work = stream_text(call, sink, &request.meter, |event| {
            let candidate = &event["candidates"][0];
            let text = candidate["content"]["parts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|part| part["thought"].as_bool() != Some(true))
                .filter_map(|part| part["text"].as_str())
                .collect();
            let stop = if event["promptFeedback"]["blockReason"].is_string() {
                Some("Gemini ha rechazado esta petición.")
            } else {
                match candidate["finishReason"].as_str() {
                    None | Some("STOP") => None,
                    Some("MAX_TOKENS") => Some("La respuesta ha llegado al límite de longitud."),
                    Some(_) => Some("Gemini ha cortado la respuesta."),
                }
            };
            // No incluye lo que ha gastado en razonar.
            let tokens = event["usageMetadata"]["candidatesTokenCount"].as_u64();
            Piece { text, stop, thinking: false, tokens, hidden: 0 }
        });
        tokio::select! {
            _ = cancel.cancelled() => bail!(CANCELLED),
            result = work => result.with_context(|| self.model.clone()),
        }
    }
}

// ------------------------------------------------------------- Transporte ---

struct Piece {
    text: String,
    /// Motivo por el que la respuesta no vale.
    stop: Option<&'static str>,
    /// Trae razonamiento, que no se enseña.
    thinking: bool,
    /// Tokens de salida que da el proveedor, y cuántos son de razonamiento.
    tokens: Option<u64>,
    hidden: u64,
}

fn rejects_usage(error: &anyhow::Error) -> bool {
    error.downcast_ref::<HttpFailure>().is_some_and(|HttpFailure(status, text)| {
        matches!(status.as_u16(), 400 | 422) && text.contains("stream_options")
    })
}

/// Lee una respuesta SSE y va emitiendo el texto que `parse` saca de cada evento.
async fn stream_text(
    call: reqwest::RequestBuilder,
    sink: Option<TokenSink>,
    meter: &Meter,
    parse: impl Fn(&Value) -> Piece + Send,
) -> Result<String> {
    let response = send_with_retry(call).await?;
    let mut bytes = response.bytes_stream();
    let mut decoder = SseDecoder::default();
    let mut full = String::new();
    let mut finished = false;
    let (mut span, mut thought, mut usage) = (Span::default(), false, None);
    while let Some(chunk) = bytes.next().await {
        for data in decoder.push(&chunk?) {
            if data == "[DONE]" {
                finished = true;
                continue;
            }
            let event: Value = serde_json::from_str(&data).context("respuesta ilegible")?;
            if let Some(message) = event["error"]["message"].as_str() {
                bail!("{message}");
            }
            finished |=
                event["choices"][0]["finish_reason"].is_string() || event["candidates"][0]["finishReason"].is_string();
            let piece = parse(&event);
            thought |= piece.thinking;
            if piece.thinking || !piece.text.is_empty() {
                span.tick();
            }
            if let Some(tokens) = piece.tokens {
                usage = Some((tokens, piece.hidden));
            }
            if !piece.text.is_empty() {
                full.push_str(&piece.text);
                if let Some(sink) = &sink {
                    let _ = sink.send(piece.text);
                }
            }
            if let Some(reason) = piece.stop {
                bail!("{reason}");
            }
        }
    }
    if !finished && cfg!(target_os = "ios") {
        bail!("Se ha cortado la conexión.");
    }
    if full.is_empty() {
        bail!("el modelo ha devuelto una respuesta vacía");
    }
    if let Some((tokens, hidden)) = usage {
        // El razonamiento que no se ha visto pasar queda fuera del tiempo medido.
        span.record(if thought { tokens } else { tokens.saturating_sub(hidden) }, meter);
    }
    Ok(full)
}

#[derive(Debug, thiserror::Error)]
#[error("{0}: {1}")]
pub(crate) struct HttpFailure(pub reqwest::StatusCode, String);

/// Reintenta los fallos pasajeros antes de que llegue el primer fragmento.
async fn send_with_retry(call: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    let mut wait = Duration::from_secs(1);
    for attempt in 0..3 {
        let request = call.try_clone().ok_or_else(|| anyhow!("petición no repetible"))?;
        let response = request.send().await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if attempt < 2 && (status.as_u16() == 429 || status.is_server_error()) {
            let asked = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok()?.parse().ok())
                .map(Duration::from_secs);
            tokio::time::sleep(asked.unwrap_or(wait).min(Duration::from_secs(30))).await;
            wait *= 3;
            continue;
        }
        let body: Value = response.json().await.unwrap_or_default();
        // Gemini devuelve a veces el error dentro de una lista.
        let error = if body.is_array() { &body[0]["error"] } else { &body["error"] };
        let message = error["message"].as_str().or(error.as_str()).unwrap_or("sin detalles");
        return Err(HttpFailure(status, message.to_owned()).into());
    }
    unreachable!("el último intento siempre devuelve")
}

/// Separa los eventos de un flujo SSE que llega en trozos arbitrarios.
#[derive(Default)]
pub(crate) struct SseDecoder {
    buffer: Vec<u8>,
    data: Vec<String>,
}

impl SseDecoder {
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push(std::mem::take(&mut self.data).join("\n"));
                }
            } else if let Some(data) = line.strip_prefix("data:") {
                self.data.push(data.strip_prefix(' ').unwrap_or(data).to_string());
            }
        }
        events
    }
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
    use super::*;
    use crate::engine::ImageData;
    use axum::{extract::State, http::StatusCode, response::IntoResponse, Json, Router};
    use std::sync::Mutex;

    type Seen = Arc<Mutex<Vec<Value>>>;

    /// Servidor que falla `failures` veces y luego responde `body`.
    async fn server(failures: usize, body: &'static str) -> (String, Seen) {
        let seen: Seen = Seen::default();
        let app = Router::new()
            .fallback(move |State(seen): State<Seen>, Json(request): Json<Value>| async move {
                let mut seen = seen.lock().unwrap();
                seen.push(request);
                if seen.len() <= failures {
                    let error = Json(json!({"error": {"message": "espera"}}));
                    return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")], error).into_response();
                }
                ([("content-type", "text/event-stream")], body).into_response()
            })
            .with_state(Arc::clone(&seen));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (base, seen)
    }

    fn request() -> GenerateRequest {
        let mut screen = EngineMessage::user("mira");
        screen.images.push(ImageData { jpeg_base64: "AAAA".into() });
        GenerateRequest {
            system: "sistema".into(),
            messages: vec![EngineMessage::user("hola"), screen],
            max_tokens: 500,
            format: OutputFormat::Json { grammar: String::new() },
            meter: Default::default(),
        }
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[test]
    fn sse_survives_split_characters() {
        let mut decoder = SseDecoder::default();
        let bytes = "data: añ\r\n\r\ndata: b\ndata: c\n\n".as_bytes();
        let events: Vec<String> = bytes.chunks(1).flat_map(|byte| decoder.push(byte)).collect();
        assert_eq!(events, ["añ", "b\nc"]);
    }

    #[tokio::test]
    async fn openai_streams_and_retries() {
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"ho\"}}]}\n\n\
                    data: {\"choices\":[{\"delta\":{\"content\":\"la\"},\"finish_reason\":\"stop\"}]}\n\n\
                    data: [DONE]\n\n";
        let (base, seen) = server(1, body).await;
        let engine = OpenAi { http: client(), base, model: "m".into(), key: "k".into() };
        let (sink, mut pieces) = tokio::sync::mpsc::unbounded_channel();
        let text = engine.generate(request(), Some(sink), CancellationToken::new()).await.unwrap();
        assert_eq!(text, "hola");
        assert_eq!(pieces.recv().await.unwrap(), "ho");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        // Los dos mensajes del usuario viajan como uno solo, con la imagen.
        assert_eq!(seen[1]["messages"].as_array().unwrap().len(), 2);
        assert_eq!(seen[1]["messages"][1]["content"][1]["type"], "image_url");
        assert!(seen[1].get("temperature").is_none());
    }

    /// Servidor que no conoce `stream_options` si `old`, y que tarda entre fragmentos.
    async fn slow_server(old: bool) -> String {
        let app = Router::new().fallback(move |Json(request): Json<Value>| async move {
            if old && request.get("stream_options").is_some() {
                let error = Json(json!({"error": {"message": "Unknown field: stream_options"}}));
                return (StatusCode::BAD_REQUEST, error).into_response();
            }
            let usage = if old {
                "null"
            } else {
                "{\"completion_tokens\":110,\"completion_tokens_details\":{\"reasoning_tokens\":100}}"
            };
            let events = [
                "data: {\"choices\":[{\"delta\":{\"content\":\"ho\"}}]}\n\n".to_string(),
                "data: {\"choices\":[{\"delta\":{\"content\":\"la\"},\"finish_reason\":\"stop\"}]}\n\n".to_string(),
                format!("data: {{\"choices\":[],\"usage\":{usage}}}\n\ndata: [DONE]\n\n"),
            ];
            let stream = futures_util::stream::iter(events).then(|event| async move {
                tokio::time::sleep(Duration::from_millis(400)).await;
                Ok::<_, std::io::Error>(event)
            });
            axum::body::Body::from_stream(stream).into_response()
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    #[tokio::test]
    async fn openai_speed_comes_from_the_provider_or_is_missing() {
        for old in [false, true] {
            let engine = OpenAi { http: client(), base: slow_server(old).await, model: "m".into(), key: String::new() };
            let request = request();
            let meter = request.meter.clone();
            assert_eq!(engine.generate(request, None, CancellationToken::new()).await.unwrap(), "hola");
            // 10 tokens visibles en unos 0,4 s: ni la espera inicial ni el razonamiento cuentan.
            match meter.tokens_per_second() {
                Some(speed) => assert!(!old && (5.0..=30.0).contains(&speed), "{speed}"),
                None => assert!(old),
            }
        }
    }

    #[tokio::test]
    async fn gemini_reports_a_cut_reply() {
        let body =
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"a\"}]},\"finishReason\":\"MAX_TOKENS\"}]}\n\n";
        let (base, _) = server(0, body).await;
        let engine = Gemini { http: client(), base, model: "g".into(), key: "k".into() };
        let error = engine.generate(request(), None, CancellationToken::new()).await.unwrap_err();
        assert!(format!("{error:#}").contains("límite"));
    }

    #[tokio::test]
    async fn claude_sends_a_valid_request() {
        let body = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-opus-5-6\",\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hola\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":2}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        let (base, seen) = server(0, body).await;
        let engine = Claude::new("claude-opus-5-6".into(), "k".into(), Some(base)).unwrap();
        let text = engine.generate(request(), None, CancellationToken::new()).await.unwrap();
        assert_eq!(text, "hola");
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0]["model"], "claude-opus-5-6");
        assert_eq!(seen[0]["fallbacks"], "default");
        assert_eq!(seen[0]["output_config"]["effort"], "medium");
        assert_eq!(seen[0]["messages"][0]["content"][0]["source"]["media_type"], "image/jpeg");
        assert!(seen[0].get("temperature").is_none());
    }
}

//! Cliente de Model Context Protocol por internet (Streamable HTTP).
//!
//! La versión 2026-07-28 no tiene sesión: cada petición dice todo lo que hace
//! falta. Las anteriores empiezan con `initialize` y pueden dar una sesión. Aquí se
//! prueba primero la nueva y, si el servidor no la conoce, la de antes.

use super::{Kind, ToolInfo};
use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, ACCEPT, CONTENT_TYPE, WWW_AUTHENTICATE};
use reqwest::StatusCode;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use url::Url;

const VERSION: &str = "2026-07-28";
const OLD_VERSION: &str = "2025-11-25";
/// Solo los envía un servidor que conoce la versión nueva.
const MODERN_ERRORS: std::ops::RangeInclusive<i64> = -32022..=-32020;
const SHORT: Duration = Duration::from_secs(45);
const CALL: Duration = Duration::from_secs(180);
const MAX_BODY: usize = 10_000_000;
const MAX_TOOLS: usize = 200;

/// El servidor pide iniciar sesión. Lleva su cabecera `WWW-Authenticate`.
#[derive(Debug, thiserror::Error)]
#[error("El permiso ya no vale. Hay que volver a conectarlo en Ajustes › Conectores.")]
pub struct NeedsLogin(pub String);

#[derive(Debug, Clone, PartialEq)]
enum Era {
    Modern,
    Old { version: String, session: Option<String> },
}

enum Reply {
    Result(Value, HeaderMap),
    Error { code: i64, message: String },
    /// No es JSON-RPC: una versión anterior, una sesión olvidada o una avería.
    Status(StatusCode),
}

pub struct Remote {
    http: reqwest::Client,
    url: Url,
    era: tokio::sync::Mutex<Option<Era>>,
    next: AtomicU64,
}

impl Remote {
    /// `http` no debe seguir redirecciones: el permiso solo va a esta dirección.
    pub fn new(http: reqwest::Client, url: Url) -> Self {
        Self { http, url, era: Default::default(), next: AtomicU64::new(1) }
    }

    pub async fn tools(&self, token: Option<&str>) -> Result<Vec<ToolInfo>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        // El límite evita un servidor que devuelva páginas sin fin.
        for _ in 0..20 {
            let params = cursor.map_or(json!({}), |cursor| json!({ "cursor": cursor }));
            let page = self.request(token, "tools/list", params, &[], SHORT).await?;
            tools.extend(page["tools"].as_array().into_iter().flatten().filter_map(read_tool));
            cursor = page["nextCursor"].as_str().map(str::to_string);
            if cursor.is_none() || tools.len() >= MAX_TOOLS {
                break;
            }
        }
        tools.truncate(MAX_TOOLS);
        Ok(tools)
    }

    pub async fn call(&self, token: Option<&str>, tool: &ToolInfo, arguments: &Value) -> Result<String> {
        let mut headers = Vec::new();
        for (path, name) in mirrored(&tool.schema)? {
            let value = path.iter().fold(arguments, |value, key| &value[key.as_str()]);
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Bool(_) | Value::Number(_) => value.to_string(),
                _ => continue,
            };
            headers.push((format!("Mcp-Param-{name}"), header_value(&text)));
        }
        headers.push(("Mcp-Name".into(), header_value(&tool.name)));
        let params = json!({ "name": tool.name, "arguments": arguments });
        let result = self.request(token, "tools/call", params, &headers, CALL).await?;
        if result["resultType"].as_str() == Some("input_required") {
            bail!("Esa acción pide datos que solo se pueden dar en la web del servicio.");
        }
        let text = crate::mcp::content_text(&result);
        if result["isError"].as_bool() == Some(true) {
            bail!("{}", if text.is_empty() { "la herramienta ha fallado" } else { &text });
        }
        Ok(text)
    }

    async fn request(
        &self,
        token: Option<&str>,
        method: &str,
        params: Value,
        headers: &[(String, String)],
        timeout: Duration,
    ) -> Result<Value> {
        let era = self.era(token).await?;
        let mut reply = self.post(token, &era, method, params.clone(), headers, timeout).await?;
        // La sesión ha caducado: la petición no se ha hecho, así que se repite con otra.
        if matches!((&reply, &era), (Reply::Status(StatusCode::NOT_FOUND), Era::Old { session: Some(_), .. })) {
            *self.era.lock().await = None;
            let era = self.era(token).await?;
            reply = self.post(token, &era, method, params, headers, timeout).await?;
        }
        match reply {
            Reply::Result(result, _) => Ok(result),
            Reply::Error { message, .. } => bail!("{message}"),
            Reply::Status(status) => bail!("El servidor ha respondido {status}."),
        }
    }

    async fn era(&self, token: Option<&str>) -> Result<Era> {
        let mut known = self.era.lock().await;
        if let Some(era) = known.as_ref() {
            return Ok(era.clone());
        }
        let era = match self.post(token, &Era::Modern, "server/discover", json!({}), &[], SHORT).await? {
            Reply::Result(result, _) if supports(&result) => Era::Modern,
            Reply::Status(status) if status.is_server_error() => bail!("El servidor ha respondido {status}."),
            // -32022: conoce la forma nueva, pero no esta versión.
            Reply::Error { code, message } if MODERN_ERRORS.contains(&code) && code != -32022 => bail!("{message}"),
            _ => self.initialize(token).await?,
        };
        *known = Some(era.clone());
        Ok(era)
    }

    async fn initialize(&self, token: Option<&str>) -> Result<Era> {
        let params = json!({
            "protocolVersion": OLD_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "nova", "version": env!("CARGO_PKG_VERSION") }
        });
        let start = Era::Old { version: OLD_VERSION.into(), session: None };
        let (result, headers) = match self.post(token, &start, "initialize", params, &[], SHORT).await? {
            Reply::Result(result, headers) => (result, headers),
            Reply::Error { message, .. } => bail!("{message}"),
            Reply::Status(status) => bail!("En esa dirección no responde un servidor MCP ({status})."),
        };
        let era = Era::Old {
            version: result["protocolVersion"].as_str().unwrap_or(OLD_VERSION).to_string(),
            session: headers.get("mcp-session-id").and_then(|id| id.to_str().ok()).map(str::to_string),
        };
        let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        self.start(token, &era, "notifications/initialized", &ready, &[], SHORT).send().await?;
        Ok(era)
    }

    fn start(
        &self,
        token: Option<&str>,
        era: &Era,
        method: &str,
        body: &Value,
        headers: &[(String, String)],
        timeout: Duration,
    ) -> reqwest::RequestBuilder {
        let mut request = self
            .http
            .post(self.url.clone())
            .timeout(timeout)
            .header(ACCEPT, "application/json, text/event-stream")
            .json(body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        match era {
            Era::Modern => {
                request = request.header("MCP-Protocol-Version", VERSION).header("Mcp-Method", method);
                for (name, value) in headers {
                    request = request.header(name, value);
                }
            }
            Era::Old { version, session } => {
                if method != "initialize" {
                    request = request.header("MCP-Protocol-Version", version);
                }
                if let Some(session) = session {
                    request = request.header("Mcp-Session-Id", session);
                }
            }
        }
        request
    }

    async fn post(
        &self,
        token: Option<&str>,
        era: &Era,
        method: &str,
        mut params: Value,
        headers: &[(String, String)],
        timeout: Duration,
    ) -> Result<Reply> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        if *era == Era::Modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": VERSION,
                "io.modelcontextprotocol/clientInfo": { "name": "nova", "version": env!("CARGO_PKG_VERSION") },
                "io.modelcontextprotocol/clientCapabilities": {}
            });
        }
        let body = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let response = self
            .start(token, era, method, &body, headers, timeout)
            .send()
            .await
            .map_err(|error| anyhow::anyhow!("no se pudo conectar con el servidor: {}", error.without_url()))?;
        let (status, headers) = (response.status(), response.headers().clone());
        if status == StatusCode::UNAUTHORIZED {
            let challenge = headers.get(WWW_AUTHENTICATE).and_then(|value| value.to_str().ok()).unwrap_or_default();
            return Err(NeedsLogin(challenge.to_string()).into());
        }
        if status == StatusCode::FORBIDDEN {
            bail!("El servicio no permite hacer eso con el permiso que tiene Nova.");
        }
        let kind = headers.get(CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or_default();
        let message = if kind.starts_with("text/event-stream") {
            read_events(response, id).await?
        } else {
            let bytes = read_body(response).await?;
            serde_json::from_slice::<Value>(&bytes).ok()
        };
        let Some(message) = message else { return Ok(Reply::Status(status)) };
        if let Some(error) = message.get("error").filter(|error| error.is_object()) {
            let text = error["message"].as_str().unwrap_or("error del servidor");
            // Una sesión caducada llega como 404 con o sin explicación.
            let lost = status == StatusCode::NOT_FOUND && matches!(era, Era::Old { session: Some(_), .. });
            return Ok(match error["code"].as_i64() {
                Some(code) if !lost => Reply::Error { code, message: text.to_string() },
                _ => Reply::Status(status),
            });
        }
        match message.get("result") {
            Some(result) if status.is_success() => Ok(Reply::Result(result.clone(), headers)),
            _ => Ok(Reply::Status(status)),
        }
    }
}

fn supports(result: &Value) -> bool {
    let versions = result["supportedVersions"].as_array();
    versions.is_none_or(|versions| versions.iter().any(|version| version == VERSION))
}

async fn read_body(response: reqwest::Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        body.extend_from_slice(&chunk.context("se cortó la respuesta del servidor")?);
        if body.len() > MAX_BODY {
            bail!("La respuesta del servidor es demasiado grande.");
        }
    }
    Ok(body)
}

/// Lee sucesos hasta la respuesta a `id`. Los avisos de en medio no hacen falta.
async fn read_events(response: reqwest::Response, id: u64) -> Result<Option<Value>> {
    let mut stream = response.bytes_stream();
    let (mut pending, mut data, mut total) = (Vec::new(), String::new(), 0);
    loop {
        let chunk = stream.next().await.transpose().context("se cortó la respuesta del servidor")?;
        let ended = chunk.is_none();
        match chunk {
            Some(chunk) => {
                total += chunk.len();
                if total > MAX_BODY {
                    bail!("La respuesta del servidor es demasiado grande.");
                }
                pending.extend_from_slice(&chunk);
            }
            // El último suceso puede llegar sin la línea vacía que lo cierra.
            None => pending.extend_from_slice(b"\n\n"),
        }
        while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(text) = line.strip_prefix("data:") {
                data.push_str(text.strip_prefix(' ').unwrap_or(text));
                data.push('\n');
            } else if line.is_empty() && !data.is_empty() {
                let message: Value = serde_json::from_str(&std::mem::take(&mut data)).unwrap_or_default();
                if message["id"].as_u64() == Some(id) && message.get("method").is_none() {
                    return Ok(Some(message));
                }
            }
        }
        if ended {
            bail!("El servidor ha cerrado la conexión sin responder.");
        }
    }
}

fn read_tool(tool: &Value) -> Option<ToolInfo> {
    let name = tool["name"].as_str().filter(|name| !name.is_empty())?;
    let schema = tool["inputSchema"].clone();
    if let Err(error) = mirrored(&schema) {
        tracing::warn!(name, %error, "se descarta una herramienta mal definida");
        return None;
    }
    let notes = &tool["annotations"];
    let kind = if notes["readOnlyHint"].as_bool() == Some(true) {
        Kind::Read
    } else if notes["destructiveHint"].as_bool() == Some(false) {
        Kind::Write
    } else {
        // Si no lo dice, la norma manda suponer que no se puede deshacer.
        Kind::Danger
    };
    let description: String = tool["description"].as_str().unwrap_or_default().chars().take(1_500).collect();
    let title = tool["title"].as_str().or(notes["title"].as_str()).unwrap_or(name);
    Some(ToolInfo { name: name.into(), title: title.chars().take(80).collect(), description, schema, kind })
}

/// Los argumentos que el servidor quiere también en una cabecera (`x-mcp-header`).
/// Error si la definición no vale: la norma manda descartar esa herramienta.
fn mirrored(schema: &Value) -> Result<Vec<(Vec<String>, String)>> {
    fn count(value: &Value) -> usize {
        match value {
            Value::Object(map) => {
                usize::from(map.get("x-mcp-header").is_some_and(|name| !name.is_object())) + map.values().map(count).sum::<usize>()
            }
            Value::Array(items) => items.iter().map(count).sum(),
            _ => 0,
        }
    }
    fn walk(properties: &Map<String, Value>, path: &[String], found: &mut Vec<(Vec<String>, String)>) -> Result<()> {
        for (key, property) in properties {
            let mut path = path.to_vec();
            path.push(key.clone());
            if let Some(name) = property.get("x-mcp-header") {
                let name = name.as_str().unwrap_or_default();
                let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
                if name.is_empty() || !name.chars().all(token) {
                    bail!("cabecera no válida");
                }
                if !matches!(property["type"].as_str(), Some("string" | "integer" | "boolean")) {
                    bail!("la cabecera «{name}» no es de un tipo sencillo");
                }
                if found.iter().any(|(_, known)| known.eq_ignore_ascii_case(name)) {
                    bail!("la cabecera «{name}» está repetida");
                }
                found.push((path.clone(), name.to_string()));
            }
            if let Some(inner) = property["properties"].as_object() {
                walk(inner, &path, found)?;
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    if let Some(properties) = schema["properties"].as_object() {
        walk(properties, &[], &mut found)?;
    }
    if count(schema) != found.len() {
        bail!("hay una cabecera donde no se puede leer");
    }
    Ok(found)
}

fn header_value(text: &str) -> String {
    let plain = text.chars().all(|c| (' '..='~').contains(&c) || c == '\t')
        && text.trim() == text
        && !(text.starts_with("=?base64?") && text.ends_with("?="));
    if plain {
        text.to_string()
    } else {
        format!("=?base64?{}?=", STANDARD.encode(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_follow_the_standard() {
        assert_eq!(header_value("us-west1"), "us-west1");
        assert_eq!(header_value("Hello, 世界"), "=?base64?SGVsbG8sIOS4lueVjA==?=");
        assert_eq!(header_value(" padded "), "=?base64?IHBhZGRlZCA=?=");
        assert_eq!(header_value("=?base64?literal?="), "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?=");
    }

    #[test]
    fn mirrored_arguments_are_checked() {
        let good = json!({"properties": {"a": {"type": "object", "properties": {"b": {"type": "string", "x-mcp-header": "B"}}}}});
        assert_eq!(mirrored(&good).unwrap(), [(vec!["a".to_string(), "b".to_string()], "B".to_string())]);
        for bad in [
            json!({"properties": {"a": {"type": "string", "x-mcp-header": "dos palabras"}}}),
            json!({"properties": {"a": {"type": "number", "x-mcp-header": "A"}}}),
            json!({"properties": {"a": {"type": "array", "items": {"type": "string", "x-mcp-header": "A"}}}}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": "A"}, "b": {"type": "string", "x-mcp-header": "a"}}}),
        ] {
            assert!(mirrored(&bad).is_err(), "{bad}");
        }
    }
}

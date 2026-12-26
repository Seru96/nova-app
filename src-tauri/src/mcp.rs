//! Cliente de Model Context Protocol por entrada y salida estándar.

use crate::settings::McpServer;
use crate::shell;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const VERSION: &str = "2025-06-18";
/// `npx` puede tener que descargar el servidor la primera vez.
const START_TIMEOUT: Duration = Duration::from_secs(90);
const CALL_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, PartialEq)]
pub struct McpTool {
    /// `mcp_servidor_herramienta`, el nombre que ve el modelo.
    pub name: String,
    pub server: String,
    pub tool: String,
    pub description: String,
    pub arguments: String,
    pub trusted: bool,
}

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>>;

struct Client {
    config: McpServer,
    stdin: tokio::sync::Mutex<ChildStdin>,
    child: tokio::sync::Mutex<Child>,
    waiting: Waiting,
    next: AtomicU64,
    alive: Arc<AtomicBool>,
    tools: Vec<McpTool>,
}

impl Client {
    async fn start(config: &McpServer) -> Result<Self> {
        let program = shell::find_program(config.command.trim())?;
        let mut child = shell::command(&program)
            .args(&config.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("no se pudo arrancar «{}»", config.command))?;
        let stdin = child.stdin.take().context("sin entrada al servidor MCP")?;
        let stdout = child.stdout.take().context("sin salida del servidor MCP")?;
        let stderr = child.stderr.take().context("sin errores del servidor MCP")?;

        let name = config.name.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(server = %name, "{line}");
            }
        });

        let mut client = Self {
            config: config.clone(),
            stdin: tokio::sync::Mutex::new(stdin),
            child: tokio::sync::Mutex::new(child),
            waiting: Waiting::default(),
            next: AtomicU64::new(1),
            alive: Arc::new(AtomicBool::new(true)),
            tools: Vec::new(),
        };
        let (waiting, alive) = (Arc::clone(&client.waiting), Arc::clone(&client.alive));
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                deliver(&waiting, &line);
            }
            alive.store(false, Ordering::SeqCst);
            // Soltar los canales avisa a quien esperaba una respuesta.
            waiting.lock().unwrap().clear();
        });

        client
            .request(
                "initialize",
                json!({
                    "protocolVersion": VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "nova", "version": env!("CARGO_PKG_VERSION") }
                }),
                START_TIMEOUT,
            )
            .await?;
        client.write(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await?;
        client.tools = client.list_tools().await?;
        Ok(client)
    }

    async fn write(&self, message: &Value) -> Result<()> {
        let mut line = message.to_string();
        line.push('\n');
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await.context("el servidor MCP ha cerrado la conexión")
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id, sender);
        let sent = self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await;
        let reply = match sent {
            Ok(()) => tokio::time::timeout(timeout, receiver).await,
            Err(error) => {
                self.waiting.lock().unwrap().remove(&id);
                return Err(error);
            }
        };
        match reply {
            Ok(Ok(reply)) => reply,
            Ok(Err(_)) => bail!("El servidor MCP «{}» se ha cerrado.", self.config.name),
            Err(_) => {
                self.waiting.lock().unwrap().remove(&id);
                bail!("El servidor MCP «{}» no ha respondido a tiempo.", self.config.name)
            }
        }
    }

    async fn list_tools(&self) -> Result<Vec<McpTool>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        // El límite evita un servidor que devuelva páginas sin fin.
        for _ in 0..20 {
            let params = cursor.map_or(json!({}), |cursor| json!({ "cursor": cursor }));
            let page = self.request("tools/list", params, START_TIMEOUT).await?;
            for tool in page["tools"].as_array().into_iter().flatten() {
                let Some(name) = tool["name"].as_str() else { continue };
                let description: String =
                    tool["description"].as_str().unwrap_or_default().chars().take(400).collect();
                tools.push(McpTool {
                    name: visible_name(&self.config.name, name),
                    server: self.config.name.clone(),
                    tool: name.into(),
                    description: description.replace('\n', " "),
                    arguments: describe_schema(&tool["inputSchema"]),
                    trusted: self.config.trusted,
                });
            }
            cursor = page["nextCursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    async fn stop(&self) {
        shell::kill_tree(&mut *self.child.lock().await).await;
    }
}

fn deliver(waiting: &Waiting, line: &str) {
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        tracing::debug!(line, "línea que no es JSON-RPC");
        return;
    };
    // Los avisos y las peticiones del servidor no llevan respuesta esperada.
    let Some(id) = message["id"].as_u64().filter(|_| message.get("method").is_none()) else { return };
    if let Some(sender) = waiting.lock().unwrap().remove(&id) {
        let reply = match message.get("error").filter(|error| !error.is_null()) {
            Some(error) => Err(anyhow!("{}", error["message"].as_str().unwrap_or("error del servidor MCP"))),
            None => Ok(message["result"].clone()),
        };
        // Si nadie espera ya, la respuesta llega tarde y sobra.
        let _ = sender.send(reply);
    }
}

/// Lo que devuelve una herramienta, en texto.
pub(crate) fn content_text(result: &Value) -> String {
    let text = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|part| match part["type"].as_str() {
            Some("text") => part["text"].as_str().unwrap_or_default().to_string(),
            Some("resource") => part["resource"]["text"].as_str().unwrap_or("[recurso]").to_string(),
            Some("resource_link") => format!("[{}]", part["uri"].as_str().unwrap_or("recurso")),
            Some(other) => format!("[{other}]"),
            None => String::new(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    match result.get("structuredContent").filter(|value| !value.is_null()) {
        Some(value) if text.is_empty() => value.to_string(),
        _ => text,
    }
}

fn visible_name(server: &str, tool: &str) -> String {
    format!("mcp_{server}_{tool}")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

/// Resume un esquema JSON en una línea: `ruta: string, limite?: integer`.
pub(crate) fn describe_schema(schema: &Value) -> String {
    let required: Vec<&str> = schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let Some(properties) = schema["properties"].as_object() else { return String::new() };
    properties
        .iter()
        .map(|(name, property)| {
            let mark = if required.contains(&name.as_str()) { "" } else { "?" };
            let kind = match property["enum"].as_array() {
                Some(values) => values.iter().map(Value::to_string).collect::<Vec<_>>().join("|"),
                None => property["type"].as_str().unwrap_or("any").to_string(),
            };
            format!("{name}{mark}: {kind}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Todos los servidores configurados. Se arrancan la primera vez que hacen
/// falta y se reinician si se caen o si cambian sus ajustes.
#[derive(Default)]
pub struct McpHub {
    clients: tokio::sync::Mutex<HashMap<String, Arc<Client>>>,
}

impl McpHub {
    /// Herramientas disponibles y los avisos de los servidores que fallan.
    pub async fn tools(&self, servers: &[McpServer]) -> (Vec<McpTool>, Vec<String>) {
        let mut clients = self.clients.lock().await;
        let wanted: Vec<&McpServer> = servers.iter().filter(|server| server.enabled).collect();
        let stale: Vec<String> = clients
            .iter()
            .filter(|(_, client)| {
                !client.alive.load(Ordering::SeqCst) || !wanted.iter().any(|server| **server == client.config)
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in stale {
            if let Some(client) = clients.remove(&name) {
                client.stop().await;
            }
        }
        let missing = wanted.into_iter().filter(|server| !clients.contains_key(&server.name));
        let started =
            futures_util::future::join_all(missing.map(|server| async move { (server, Client::start(server).await) })).await;
        let mut problems = Vec::new();
        for (server, client) in started {
            match client {
                Ok(client) => {
                    clients.insert(server.name.clone(), Arc::new(client));
                }
                Err(error) => problems.push(format!("MCP «{}»: {error:#}", server.name)),
            }
        }
        let mut tools: Vec<McpTool> = clients.values().flat_map(|client| client.tools.clone()).collect();
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        (tools, problems)
    }

    pub async fn call(&self, tool: &McpTool, arguments: Value, cancel: &CancellationToken) -> Result<String> {
        let client = self
            .clients
            .lock()
            .await
            .get(&tool.server)
            .cloned()
            .with_context(|| format!("El servidor MCP «{}» no está en marcha.", tool.server))?;
        let params = json!({ "name": tool.tool, "arguments": arguments });
        let result = tokio::select! {
            result = client.request("tools/call", params, CALL_TIMEOUT) => result?,
            _ = cancel.cancelled() => bail!(crate::model_engine::CANCELLED),
        };
        let text = content_text(&result);
        if result["isError"].as_bool() == Some(true) {
            bail!("{}", if text.is_empty() { "la herramienta ha fallado" } else { &text });
        }
        Ok(text)
    }

    pub async fn stop_all(&self) {
        for (_, client) in self.clients.lock().await.drain() {
            client.stop().await;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Servidor MCP mínimo escrito en `sh`.
    const SERVER: &str = r#"
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) echo 'ruido que no es JSON'; echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{}}" ;;
    *tools/list*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"tools\":[{\"name\":\"eco-uno\",\"description\":\"Repite\",\"inputSchema\":{\"properties\":{\"texto\":{\"type\":\"string\"},\"n\":{\"type\":\"integer\"}},\"required\":[\"texto\"]}}]}}" ;;
    *malo*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"isError\":true,\"content\":[{\"type\":\"text\",\"text\":\"no\"}]}}" ;;
    *muere*) exit 1 ;;
    *tools/call*) echo "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"hecho\"}]}}" ;;
  esac
done"#;

    #[tokio::test]
    async fn tools_are_listed_called_and_restarted() {
        let server = McpServer {
            name: "demo".into(),
            command: "sh".into(),
            args: vec!["-c".into(), SERVER.into()],
            enabled: true,
            trusted: false,
        };
        let hub = McpHub::default();
        let cancel = CancellationToken::new();
        let (tools, problems) = hub.tools(std::slice::from_ref(&server)).await;
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(tools[0].name, "mcp_demo_eco_uno");
        assert!(tools[0].arguments.contains("texto: string") && tools[0].arguments.contains("n?: integer"));
        assert_eq!(hub.call(&tools[0], json!({"texto": "x"}), &cancel).await.unwrap(), "hecho");
        assert!(hub.call(&tools[0], json!({"texto": "malo"}), &cancel).await.is_err());
        assert!(hub.call(&tools[0], json!({"texto": "muere"}), &cancel).await.is_err());

        let (tools, problems) = hub.tools(std::slice::from_ref(&server)).await;
        assert!(problems.is_empty() && tools.len() == 1, "se vuelve a arrancar solo");
        assert_eq!(hub.call(&tools[0], json!({}), &cancel).await.unwrap(), "hecho");
        assert!(hub.tools(&[]).await.0.is_empty());

        let broken = McpServer { command: "no-existe-xyz".into(), ..server };
        assert_eq!(hub.tools(&[broken]).await.1.len(), 1);
        hub.stop_all().await;
    }
}

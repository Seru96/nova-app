//! Cliente del Nodo Cerebro. Es lo único que se compila en iOS y también lo
//! que usa la ventana de escritorio, que se conecta a su propio nodo por
//! `localhost`.
//!
//! La red vive en Rust y no en el WebView: así el token nunca llega a
//! JavaScript y no hacen falta excepciones de App Transport Security.

use crate::secrets::Secrets;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::CONTENT_TYPE;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

pub const EVENT_CHANNEL: &str = "nova-event";
pub const CONNECTION_CHANNEL: &str = "nova-connection";
const REMOTE_TOKEN: &str = "remote_token";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Bytes por segundo de la conexión más lenta que se espera.
const SLOWEST_UPLOAD: u64 = 100_000;
const PING_EVERY: Duration = Duration::from_secs(20);
/// Sin noticias del servidor durante este tiempo, la conexión se da por rota.
const SILENCE_LIMIT: Duration = Duration::from_secs(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMode {
    Local,
    Remote,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub mode: ConnectionMode,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Connected {
        mode: ConnectionMode,
        url: String,
    },
    Reconnecting {
        error: String,
    },
    /// El token ya no vale: reintentar no sirve de nada.
    Rejected,
}

/// Destino de los eventos. En la app es el WebView; en las pruebas, un canal.
pub trait ClientSink: Send + Sync + 'static {
    fn event(&self, event: Value);
    fn connection(&self, state: ConnectionState);
}

struct Session {
    base: Url,
    token: String,
    outgoing: mpsc::UnboundedSender<Value>,
    cancel: CancellationToken,
}

pub struct RemoteClient {
    http: reqwest::Client,
    secrets: Arc<Secrets>,
    profile_path: PathBuf,
    session: Mutex<Option<Session>>,
    state: Mutex<ConnectionState>,
    wake: Notify,
    /// El ordenador no responde: el socket abierto ya no vale.
    broken: Notify,
    sink: Arc<dyn ClientSink>,
}

impl RemoteClient {
    pub fn new(secrets: Arc<Secrets>, profile_path: PathBuf, sink: Arc<dyn ClientSink>) -> Result<Self> {
        // Un proxy del sistema no sabe llegar a la red privada, y una
        // redirección podría llevarse el token a otro servidor.
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self {
            http,
            secrets,
            profile_path,
            session: Mutex::default(),
            state: Mutex::new(ConnectionState::Disconnected),
            wake: Notify::new(),
            broken: Notify::new(),
            sink,
        })
    }

    pub fn state(&self) -> ConnectionState {
        self.state.lock().unwrap().clone()
    }

    fn set_state(&self, state: ConnectionState) {
        *self.state.lock().unwrap() = state.clone();
        self.sink.connection(state);
    }

    pub fn saved_profile(&self) -> Option<Profile> {
        serde_json::from_slice(&std::fs::read(&self.profile_path).ok()?).ok()
    }

    pub fn saved_remote_token(&self) -> Result<Option<String>> {
        self.secrets.get(REMOTE_TOKEN)
    }

    /// Comprueba la dirección y el token y deja la conexión abierta. Si algo
    /// falla, la conexión y la vinculación anteriores siguen como estaban.
    pub async fn connect(self: &Arc<Self>, mode: ConnectionMode, url: &str, token: &str) -> Result<()> {
        let base = normalize_url(url)?;
        let before = self.state();
        let idle = matches!(before, ConnectionState::Disconnected | ConnectionState::Rejected);
        if idle {
            self.set_state(ConnectionState::Connecting);
        }
        if let Err(error) = self.verify(&base, token).await {
            if idle {
                self.set_state(before);
            }
            return Err(error);
        }

        if mode == ConnectionMode::Remote {
            self.secrets.set(REMOTE_TOKEN, token)?;
        }
        let profile = Profile { mode, url: (mode == ConnectionMode::Remote).then(|| base.to_string()) };
        std::fs::write(&self.profile_path, serde_json::to_vec_pretty(&profile)?)
            .context("no se pudo guardar la conexión")?;

        if self.close().is_some_and(|previous| previous != base) {
            // Es otro ordenador: la interfaz no debe conservar nada del anterior.
            self.set_state(ConnectionState::Disconnected);
        }
        self.set_state(ConnectionState::Connecting);
        self.open(mode, base, token);
        Ok(())
    }

    /// Recupera la conexión guardada sin exigir que el nodo responda ya: si
    /// está apagado, se sigue intentando.
    pub fn resume(self: &Arc<Self>, mode: ConnectionMode, url: &str, token: &str) -> Result<()> {
        let base = normalize_url(url)?;
        self.close();
        self.set_state(ConnectionState::Connecting);
        self.open(mode, base, token);
        Ok(())
    }

    fn open(self: &Arc<Self>, mode: ConnectionMode, base: Url, token: &str) {
        let (outgoing, inbox) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        *self.session.lock().unwrap() =
            Some(Session { base: base.clone(), token: token.into(), outgoing, cancel: cancel.clone() });
        let client = Arc::clone(self);
        let token = token.to_string();
        // El entorno de Tauri: también vale desde fuera de una tarea.
        tauri::async_runtime::spawn(async move { client.keep_connected(mode, base, token, inbox, cancel).await });
    }

    /// Comprueba la conexión ya. Al volver de segundo plano, iOS puede haber
    /// cerrado el socket sin avisar.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Cierra la conexión sin olvidar la vinculación.
    pub fn pause(&self) {
        self.close();
        self.set_state(ConnectionState::Disconnected);
    }

    /// Cierra la conexión y olvida la vinculación.
    pub fn forget(&self) -> Result<()> {
        self.close();
        self.set_state(ConnectionState::Disconnected);
        match std::fs::remove_file(&self.profile_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("no se pudo borrar la conexión guardada"),
        }
        self.secrets.delete(REMOTE_TOKEN)
    }

    /// Devuelve la dirección que tenía la conexión.
    fn close(&self) -> Option<Url> {
        let session = self.session.lock().unwrap().take()?;
        session.cancel.cancel();
        Some(session.base)
    }

    async fn verify(&self, base: &Url, token: &str) -> Result<()> {
        let response = self
            .http
            .get(base.join("api/v1/status")?)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|error| anyhow!("No se pudo llegar a {base}: {}", root_cause(&error)))?;
        match response.status().as_u16() {
            200 => Ok(()),
            401 => bail!("El token no es válido para este Nodo Cerebro."),
            code => bail!("{base} ha respondido {code}. ¿Es la dirección de Nova?"),
        }
    }

    pub async fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let response = self.respond(method, path, body).await?;
        let text = response.text().await?;
        Ok(if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) })
    }

    /// Un archivo, sin pasar por JavaScript.
    pub async fn download(&self, path: &str) -> Result<Vec<u8>> {
        let response = self.respond("GET", path, None).await?;
        let bytes =
            response.bytes().await.map_err(|error| anyhow!("La descarga se ha cortado: {}", root_cause(&error)))?;
        Ok(bytes.to_vec())
    }

    async fn respond(&self, method: &str, path: &str, body: Option<Value>) -> Result<reqwest::Response> {
        let (url, token) = {
            let guard = self.session.lock().unwrap();
            let session = guard.as_ref().context("Sin conexión con el Nodo Cerebro")?;
            (api_url(&session.base, path)?, session.token.clone())
        };
        let method = Method::from_bytes(method.as_bytes()).context("método HTTP no válido")?;
        let mut request = self.http.request(method, url).bearer_auth(token);
        if let Some(body) = body {
            let body = serde_json::to_vec(&body)?;
            // Un archivo grande por datos móviles tarda más que el límite normal.
            let timeout = REQUEST_TIMEOUT + Duration::from_secs(body.len() as u64 / SLOWEST_UPLOAD);
            request = request.timeout(timeout).header(CONTENT_TYPE, "application/json").body(body);
        }
        let response = request.send().await.map_err(|error| {
            let cause = root_cause(&error);
            if error.is_connect() {
                // La petición no ha salido: la interfaz puede usar otro modelo.
                self.broken.notify_waiters();
                anyhow!("Sin conexión con el Nodo Cerebro: {cause}")
            } else {
                anyhow!("El Nodo Cerebro no ha terminado de contestar: {cause}")
            }
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let reply: Value = serde_json::from_str(&response.text().await?).unwrap_or_default();
        let message = reply["error"].as_str().map(str::to_string);
        Err(anyhow!(message.unwrap_or_else(|| format!("El Nodo Cerebro ha respondido {status}"))))
    }

    pub fn send(&self, message: Value) -> Result<()> {
        if !matches!(self.state(), ConnectionState::Connected { .. }) {
            bail!("Sin conexión con el Nodo Cerebro. Se está reintentando.");
        }
        let guard = self.session.lock().unwrap();
        let session = guard.as_ref().context("Sin conexión con el Nodo Cerebro")?;
        session.outgoing.send(message).map_err(|_| anyhow!("La conexión se ha cerrado"))
    }

    async fn keep_connected(
        self: Arc<Self>,
        mode: ConnectionMode,
        base: Url,
        token: String,
        mut inbox: mpsc::UnboundedReceiver<Value>,
        cancel: CancellationToken,
    ) {
        let mut wait = Duration::from_secs(1);
        loop {
            let started = tokio::time::Instant::now();
            let outcome = tokio::select! {
                _ = cancel.cancelled() => return,
                outcome = self.run_socket(mode, &base, &token, &mut inbox) => outcome,
            };
            match outcome {
                Err(SocketError::Unauthorized) => {
                    self.set_state(ConnectionState::Rejected);
                    return;
                }
                Err(SocketError::Lost(error)) => self.set_state(ConnectionState::Reconnecting { error }),
            }
            if started.elapsed() > Duration::from_secs(30) {
                wait = Duration::from_secs(1);
            }
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(wait) => {}
                _ = self.wake.notified() => wait = Duration::from_secs(1),
            }
            wait = (wait * 2).min(Duration::from_secs(20));
        }
    }

    async fn run_socket(
        &self,
        mode: ConnectionMode,
        base: &Url,
        token: &str,
        inbox: &mut mpsc::UnboundedReceiver<Value>,
    ) -> Result<std::convert::Infallible, SocketError> {
        let mut url = base.join("api/v1/ws").map_err(lost)?;
        let scheme = if base.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|_| lost("dirección no válida"))?;
        let mut request = url.as_str().into_client_request().map_err(lost)?;
        let header = format!("Bearer {token}").parse().map_err(lost)?;
        request.headers_mut().insert("Authorization", header);

        let connecting = tokio_tungstenite::connect_async(request);
        let (socket, _) = match tokio::time::timeout(Duration::from_secs(10), connecting).await {
            Err(_) => return Err(lost("el Nodo Cerebro no responde")),
            Ok(Err(tokio_tungstenite::tungstenite::Error::Http(response))) if response.status().as_u16() == 401 => {
                return Err(SocketError::Unauthorized)
            }
            Ok(result) => result.map_err(lost)?,
        };
        let (mut writer, mut reader) = socket.split();
        self.set_state(ConnectionState::Connected { mode, url: base.to_string() });

        let mut ping = tokio::time::interval(PING_EVERY);
        let mut last_seen = tokio::time::Instant::now();
        loop {
            tokio::select! {
                Some(message) = inbox.recv() => {
                    writer.send(Message::text(message.to_string())).await.map_err(lost)?;
                }
                _ = ping.tick() => {
                    if last_seen.elapsed() > SILENCE_LIMIT {
                        return Err(lost("el Nodo Cerebro ha dejado de responder"));
                    }
                    writer.send(Message::text(r#"{"type":"ping"}"#)).await.map_err(lost)?;
                }
                _ = self.broken.notified() => return Err(lost("el Nodo Cerebro no responde")),
                _ = self.wake.notified() => {
                    // Con el socket sano siempre hay noticias cada 20 segundos.
                    if last_seen.elapsed() > PING_EVERY + Duration::from_secs(5) {
                        return Err(lost("reanudando la conexión"));
                    }
                }
                frame = reader.next() => {
                    last_seen = tokio::time::Instant::now();
                    match frame {
                        Some(Ok(Message::Text(text))) => match serde_json::from_str::<Value>(&text) {
                            Ok(event) if event["type"] == "pong" => {}
                            Ok(event) => self.sink.event(event),
                            Err(error) => tracing::warn!(%error, "evento ilegible"),
                        },
                        Some(Ok(Message::Close(_))) | None => return Err(lost("conexión cerrada")),
                        Some(Ok(_)) => {}
                        Some(Err(error)) => return Err(lost(error)),
                    }
                }
            }
        }
    }
}

enum SocketError {
    Unauthorized,
    Lost(String),
}

fn lost(error: impl ToString) -> SocketError {
    SocketError::Lost(error.to_string())
}

fn root_cause(error: &dyn std::error::Error) -> String {
    let mut current = error;
    while let Some(source) = current.source() {
        current = source;
    }
    current.to_string()
}

/// Une una ruta de la API sin dejar que apunte a otro servidor.
fn api_url(base: &Url, path: &str) -> Result<Url> {
    let url = base.join(&format!("api/v1/{}", path.trim_start_matches('/')))?;
    if url.origin() != base.origin() || !url.path().contains("/api/v1/") {
        bail!("ruta de API no válida");
    }
    Ok(url)
}

/// Acepta `100.x.y.z`, `mi-pc:8787` o una URL completa.
///
/// El tráfico sin TLS solo se permite dentro de redes privadas, donde Tailscale
/// ya cifra: en internet abierto el token viajaría a la vista de cualquiera.
pub fn normalize_url(input: &str) -> Result<Url> {
    let input = input.trim().trim_end_matches('/');
    if input.is_empty() {
        bail!("Escribe la dirección del Nodo Cerebro.");
    }
    let explicit_scheme = input.contains("://");
    let text = if explicit_scheme { input.to_string() } else { format!("http://{input}") };
    let mut url = Url::parse(&text).map_err(|_| anyhow!("«{input}» no es una dirección válida."))?;
    if !matches!(url.scheme(), "http" | "https") {
        bail!("La dirección debe empezar por http:// o https://.");
    }
    if !explicit_scheme && url.port().is_none() {
        url.set_port(Some(crate::protocol::DEFAULT_PORT)).map_err(|_| anyhow!("Puerto no válido."))?;
    }
    url.set_query(None);
    url.set_fragment(None);
    let path = format!("{}/", url.path().trim_end_matches('/'));
    url.set_path(&path);

    let private = match url.host() {
        Some(Host::Ipv4(ip)) => is_private(IpAddr::V4(ip)),
        Some(Host::Ipv6(ip)) => is_private(IpAddr::V6(ip)),
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            !name.contains('.') || name.ends_with(".local") || name.ends_with(".ts.net")
        }
        None => bail!("Falta el nombre o la IP del Nodo Cerebro."),
    };
    if url.scheme() == "http" && !private {
        bail!("Fuera de tu red privada hace falta https://. Usa la IP de Tailscale o «tailscale serve».");
    }
    Ok(url)
}

pub fn is_tailscale(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            a == 100 && (64..128).contains(&b)
        }
        IpAddr::V6(ip) => ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

pub fn is_private(ip: IpAddr) -> bool {
    is_tailscale(ip)
        || match ip {
            IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            IpAddr::V6(ip) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_completed() {
        assert_eq!(normalize_url("100.101.2.3").unwrap().as_str(), "http://100.101.2.3:8787/");
        assert_eq!(normalize_url(" mi-pc:9000/ ").unwrap().as_str(), "http://mi-pc:9000/");
        assert_eq!(normalize_url("https://pc.red.ts.net").unwrap().as_str(), "https://pc.red.ts.net/");
        assert_eq!(normalize_url("https://a.com/nova").unwrap().as_str(), "https://a.com/nova/");
    }

    #[test]
    fn plain_http_is_limited_to_private_networks() {
        assert!(normalize_url("http://8.8.8.8:8787").is_err());
        assert!(normalize_url("http://example.com").is_err());
        assert!(normalize_url("http://100.128.0.1").is_err());
        assert!(normalize_url("http://192.168.1.20:8787").is_ok());
        assert!(normalize_url("ftp://mi-pc").is_err());
        assert!(normalize_url("").is_err());
    }

    #[test]
    fn api_paths_stay_on_the_server() {
        let base = normalize_url("mi-pc").unwrap();
        assert_eq!(api_url(&base, "/settings").unwrap().path(), "/api/v1/settings");
        assert!(api_url(&base, "../../otro").is_err());
    }
}

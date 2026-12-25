//! Cliente del Nodo Cerebro. Es lo único que se compila en iOS y también lo
//! que usa la ventana de escritorio, que se conecta a su propio nodo por
//! `localhost`.
//!
//! La red vive en Rust y no en el WebView: así el token nunca llega a
//! JavaScript y no hacen falta excepciones de App Transport Security.

use crate::computers::{Computer, Profile};
use crate::pairing::Invitation;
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
const CHANGED: &str = "Has cambiado de equipo.";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Bytes por segundo de la conexión más lenta que se espera.
const SLOWEST_UPLOAD: u64 = 100_000;
/// Lo que se insiste en llegar al ordenador recién escaneado.
const PAIRING_PATIENCE: Duration = Duration::from_secs(15);
const PING_EVERY: Duration = Duration::from_secs(20);
/// Sin noticias del servidor durante este tiempo, la conexión se da por rota.
const SILENCE_LIMIT: Duration = Duration::from_secs(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMode {
    Local,
    Remote,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConnectionState {
    Disconnected,
    Connecting {
        computer: Option<String>,
    },
    Connected {
        computer: Option<String>,
        mode: ConnectionMode,
        url: String,
    },
    Reconnecting {
        computer: Option<String>,
        error: String,
    },
    /// El token ya no vale: reintentar no sirve de nada.
    Rejected {
        computer: Option<String>,
    },
}

/// Destino de los eventos. En la app es el WebView; en las pruebas, un canal.
pub trait ClientSink: Send + Sync + 'static {
    fn event(&self, event: Value);
    fn connection(&self, state: ConnectionState);
}

struct Session {
    computer: Option<String>,
    broken: Notify,
    base: Url,
    token: String,
    outgoing: mpsc::UnboundedSender<Value>,
    cancel: CancellationToken,
}

pub struct RemoteClient {
    http: reqwest::Client,
    secrets: Arc<Secrets>,
    profile_path: PathBuf,
    session: Mutex<Option<Arc<Session>>>,
    state: Mutex<ConnectionState>,
    wake: Notify,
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
        Profile::read(&self.profile_path).ok()
    }

    pub fn profile(&self) -> Result<Profile> {
        Profile::read(&self.profile_path)
    }

    pub async fn add(self: &Arc<Self>, url: &str, token: &str, id: Option<&str>) -> Result<()> {
        let base = normalize_url(url)?;
        // Sin token, el guardado: es el mismo equipo con otra dirección.
        let saved = match (token, id) {
            ("", Some(id)) => self.secrets.get(&format!("{id}_token"))?,
            _ => None,
        };
        let token = saved.as_deref().unwrap_or(token);
        if token.is_empty() {
            bail!("Escribe el token de acceso.");
        }
        let name = self.verify(&base, token).await?;
        let mut guard = self.session.lock().unwrap();
        let mut profile = self.profile()?;
        let mut matched = None;
        for c in &profile.computers {
            let same = id == Some(c.id.as_str())
                || c.url == base.as_str()
                || self.secrets.get(&format!("{}_token", c.id))?.as_deref() == Some(token);
            if same && matched.replace(c.id.clone()).is_some() {
                bail!("La dirección y el token corresponden a equipos distintos.");
            }
        }
        if id.is_some() && id != matched.as_deref() {
            bail!("Ese equipo ya no está guardado.");
        }
        let id = matched.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let computer = Computer { id: id.clone(), name, url: base.to_string() };
        if let Some(old) = profile.computers.iter_mut().find(|c| c.id == id) {
            *old = computer;
        } else {
            profile.computers.push(computer);
        }
        profile.mode = ConnectionMode::Remote;
        profile.selected = Some(id.clone());
        let key = format!("{id}_token");
        let previous = self.secrets.get(&key)?;
        let save = || profile.save(&self.profile_path);
        if previous.as_deref() == Some(token) {
            save()?;
        } else if let Err(error) = self.secrets.set(&key, token).and_then(|()| save()) {
            match previous {
                Some(old) => self.secrets.set(&key, &old)?,
                None => self.secrets.delete(&key)?,
            }
            return Err(error);
        }
        self.open(&mut guard, Some(id), base, token);
        Ok(())
    }

    pub fn choose(self: &Arc<Self>, id: &str) -> Result<()> {
        let mut guard = self.session.lock().unwrap();
        let mut profile = self.profile()?;
        let base = normalize_url(&profile.find(id).context("No se encuentra el equipo.")?.url)?;
        let token = self.secrets.get(&format!("{id}_token"))?.context("Falta el token del equipo.")?;
        profile.mode = ConnectionMode::Remote;
        profile.selected = Some(id.into());
        profile.save(&self.profile_path)?;
        self.open(&mut guard, Some(id.into()), base, &token);
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let mut guard = self.session.lock().unwrap();
        let mut profile = self.profile()?;
        profile.find(id).context("No se encuentra el equipo.")?;
        let selected = profile.selected.as_deref() == Some(id);
        profile.computers.retain(|c| c.id != id);
        if selected {
            profile.selected = None;
        }
        profile.save(&self.profile_path)?;
        if selected {
            self.close(&mut guard);
        }
        self.secrets.delete(&format!("{id}_token"))
    }

    pub async fn probe(&self) -> Result<std::collections::HashMap<String, bool>> {
        let connected = self.connected_id().ok();
        let pending = futures_util::stream::FuturesUnordered::new();
        for c in self.profile()?.computers {
            let skip = connected.as_ref() == Some(&c.id);
            pending.push(async move {
                let online = skip || matches!(normalize_url(&c.url), Ok(url) if self.answers(&url).await);
                (c.id, online)
            });
        }
        Ok(pending.collect().await)
    }

    /// Hay una Nova en esa dirección. Se pregunta sin token.
    async fn answers(&self, base: &Url) -> bool {
        let check = async {
            let reply = self.http.get(base.join("api/v1/status")?).send().await?;
            Ok::<_, anyhow::Error>(
                reply.status().as_u16() == 401
                    && reply.json::<Value>().await? == serde_json::json!({"error":"Token no válido."}),
            )
        };
        matches!(tokio::time::timeout(Duration::from_secs(4), check).await, Ok(Ok(true)))
    }

    /// Vincula el ordenador que ha enseñado el código QR.
    pub async fn pair(self: &Arc<Self>, link: &str) -> Result<()> {
        let invitation = Invitation::parse(link)?;
        let urls = invitation.urls()?;
        let started = tokio::time::Instant::now();
        let base = loop {
            // A la vez, pero gana la primera de la lista que conteste.
            let mut checks: futures_util::stream::FuturesOrdered<_> =
                urls.iter().map(|url| async move { self.answers(url).await.then_some(url) }).collect();
            let mut found = None;
            while let Some(answer) = checks.next().await {
                if answer.is_some() {
                    found = answer;
                    break;
                }
            }
            if let Some(url) = found {
                break url;
            }
            // La primera vez, iOS corta la red local hasta que el usuario acepta el aviso.
            if started.elapsed() > PAIRING_PATIENCE {
                bail!(
                    "No se pudo llegar a «{}». Conecta los dos equipos a la misma Wi-Fi, o a Tailscale, y permite a \
                     Nova usar la red local.",
                    invitation.name
                );
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        let reply = self
            .http
            .post(base.join("api/v1/pair")?)
            .json(&serde_json::json!({ "code": invitation.code }))
            .send()
            .await
            .map_err(|error| anyhow!("Se ha cortado la conexión con «{}»: {}", invitation.name, root_cause(&error)))?;
        let status = reply.status();
        let reply: Value = reply.json().await.unwrap_or_default();
        if !status.is_success() {
            let error = reply["error"].as_str().unwrap_or("El ordenador no ha aceptado el código QR.");
            bail!("{error} Crea otro en el ordenador.");
        }
        let token = reply["token"].as_str().context("El ordenador no ha dado acceso.")?;
        let known = self.known(token, &urls)?;
        self.add(base.as_str(), token, known.as_deref()).await
    }

    /// El equipo guardado que es ese mismo ordenador, aunque ahora use otra dirección.
    fn known(&self, token: &str, urls: &[Url]) -> Result<Option<String>> {
        let computers = self.profile()?.computers;
        for computer in &computers {
            if self.secrets.get(&format!("{}_token", computer.id))?.as_deref() == Some(token) {
                return Ok(Some(computer.id.clone()));
            }
        }
        Ok(computers.into_iter().find(|c| urls.iter().any(|url| url.as_str() == c.url)).map(|c| c.id))
    }

    pub async fn connect(self: &Arc<Self>, mode: ConnectionMode, url: &str, token: &str) -> Result<()> {
        if mode == ConnectionMode::Remote {
            return self.add(url, token, None).await;
        }
        let base = normalize_url(url)?;
        self.verify(&base, token).await?;
        let mut guard = self.session.lock().unwrap();
        let mut profile = self.profile()?;
        profile.mode = mode;
        profile.selected = None;
        profile.save(&self.profile_path)?;
        self.open(&mut guard, None, base, token);
        Ok(())
    }

    fn open(self: &Arc<Self>, slot: &mut Option<Arc<Session>>, computer: Option<String>, base: Url, token: &str) {
        let (outgoing, inbox) = mpsc::unbounded_channel();
        let session = Arc::new(Session {
            computer: computer.clone(),
            base,
            token: token.into(),
            outgoing,
            cancel: CancellationToken::new(),
            broken: Notify::new(),
        });
        if let Some(old) = slot.replace(session.clone()) {
            old.cancel.cancel();
        }
        self.set_state(ConnectionState::Connecting { computer });
        let client = Arc::clone(self);
        tauri::async_runtime::spawn(async move { client.keep_connected(session, inbox).await });
    }

    /// Comprueba la conexión ya. Al volver de segundo plano, iOS puede haber
    /// cerrado el socket sin avisar.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Cierra la conexión sin olvidar la vinculación.
    pub fn pause(&self) {
        self.close(&mut self.session.lock().unwrap());
    }

    fn close(&self, slot: &mut Option<Arc<Session>>) {
        if let Some(session) = slot.take() {
            session.cancel.cancel();
        }
        self.set_state(ConnectionState::Disconnected);
    }

    async fn verify(&self, base: &Url, token: &str) -> Result<String> {
        let response = self
            .http
            .get(base.join("api/v1/status")?)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|error| anyhow!("No se pudo llegar a {base}: {}", root_cause(&error)))?;
        match response.status().as_u16() {
            200 => Ok(response.json::<Value>().await?["name"].as_str().context("Falta el nombre del equipo.")?.into()),
            401 => bail!("El token no es válido para este Nodo Cerebro."),
            code => bail!("{base} ha respondido {code}. ¿Es la dirección de Nova?"),
        }
    }

    pub async fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        self.request_for(None, method, path, body).await
    }

    pub fn connected_id(&self) -> Result<String> {
        match self.state() {
            ConnectionState::Connected { computer: Some(id), .. } => Ok(id),
            _ => bail!("Sin conexión con el Nodo Cerebro."),
        }
    }

    pub async fn request_to(&self, id: &str, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        self.request_for(Some(id), method, path, body).await
    }

    async fn request_for(&self, id: Option<&str>, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let session = self.current(id)?;
        let result = async {
            let text = self.respond(&session, method, path, body).await?.text().await?;
            Ok(if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) })
        }
        .await;
        self.checked(&session, result)
    }

    fn current(&self, id: Option<&str>) -> Result<Arc<Session>> {
        let guard = self.session.lock().unwrap();
        if id.is_some() && self.connected_id().ok().as_deref() != id {
            bail!(CHANGED);
        }
        guard.clone().context("Sin conexión con el Nodo Cerebro")
    }

    fn checked<T>(&self, session: &Session, result: Result<T>) -> Result<T> {
        let _guard = self.session.lock().unwrap();
        if session.cancel.is_cancelled() {
            bail!(CHANGED);
        }
        result
    }

    pub async fn download(&self, path: &str) -> Result<Vec<u8>> {
        let session = self.current(None)?;
        let result = async {
            let response = self.respond(&session, "GET", path, None).await?;
            let bytes =
                response.bytes().await.map_err(|error| anyhow!("La descarga se ha cortado: {}", root_cause(&error)))?;
            Ok(bytes.to_vec())
        }
        .await;
        self.checked(&session, result)
    }

    async fn respond(
        &self,
        session: &Session,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<reqwest::Response> {
        let url = api_url(&session.base, path)?;
        let token = &session.token;
        let method = Method::from_bytes(method.as_bytes()).context("método HTTP no válido")?;
        let mut request = self.http.request(method, url).bearer_auth(token);
        #[cfg(not(target_os = "ios"))]
        if session.computer.is_none()
            && path == "messages"
            && body.as_ref().is_some_and(|m| m["type"] == "send_chat" && m["screen"] == true)
        {
            request = request.header("x-nova-screen", crate::server::LOCAL_SCREEN.as_str());
        }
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
                session.broken.notify_waiters();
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
        let guard = self.session.lock().unwrap();
        if !matches!(self.state(), ConnectionState::Connected { .. }) {
            bail!("Sin conexión con el Nodo Cerebro. Se está reintentando.");
        }
        let session = guard.as_ref().context("Sin conexión con el Nodo Cerebro")?;
        session.outgoing.send(message).map_err(|_| anyhow!("La conexión se ha cerrado"))
    }

    fn publish(&self, session: &Session, state: ConnectionState) {
        let _guard = self.session.lock().unwrap();
        if !session.cancel.is_cancelled() {
            self.set_state(state);
        }
    }

    fn receive(&self, session: &Session, event: Value) {
        let _guard = self.session.lock().unwrap();
        if session.cancel.is_cancelled() {
            return;
        }
        if event["type"] == "snapshot" {
            if let (Some(id), Some(name), Ok(mut profile)) =
                (&session.computer, event["snapshot"]["node_name"].as_str(), self.profile())
            {
                if let Some(c) = profile.computers.iter_mut().find(|c| &c.id == id && c.name != name) {
                    c.name = name.into();
                    if let Err(error) = profile.save(&self.profile_path) {
                        tracing::warn!(%error, "no se pudo guardar el nombre");
                    }
                }
            }
        }
        self.sink.event(event);
    }

    async fn keep_connected(self: Arc<Self>, session: Arc<Session>, mut inbox: mpsc::UnboundedReceiver<Value>) {
        let cancel = &session.cancel;
        let mut wait = Duration::from_secs(1);
        loop {
            let started = tokio::time::Instant::now();
            let outcome = tokio::select! {
                _ = cancel.cancelled() => return,
                outcome = self.run_socket(&session, &mut inbox) => outcome,
            };
            match outcome {
                Err(SocketError::Unauthorized) => {
                    self.publish(&session, ConnectionState::Rejected { computer: session.computer.clone() });
                    return;
                }
                Err(SocketError::Lost(error)) => {
                    self.publish(&session, ConnectionState::Reconnecting { computer: session.computer.clone(), error })
                }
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
        session: &Session,
        inbox: &mut mpsc::UnboundedReceiver<Value>,
    ) -> Result<std::convert::Infallible, SocketError> {
        let base = &session.base;
        let token = &session.token;
        let mut url = base.join("api/v1/ws?protocol=7").map_err(lost)?;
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
        let computer = session.computer.clone();
        let mode = if computer.is_some() { ConnectionMode::Remote } else { ConnectionMode::Local };
        self.publish(session, ConnectionState::Connected { computer, mode, url: base.to_string() });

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
                _ = session.broken.notified() => return Err(lost("el Nodo Cerebro no responde")),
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
                            Ok(event) => self.receive(session, event),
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
    let path = match path.trim_start_matches('/') {
        "events" => "events?protocol=7",
        other => other,
    };
    let url = base.join(&format!("api/v1/{path}"))?;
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
    if !url.username().is_empty() || url.password().is_some() {
        bail!("Escribe la dirección sin credenciales.");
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

#[cfg(all(test, not(target_os = "ios")))]
#[path = "computer_tests.rs"]
pub(crate) mod computer_tests;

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
        assert_eq!(api_url(&base, "/events").unwrap().query(), Some("protocol=7"));
        assert!(api_url(&base, "../../otro").is_err());
    }
}

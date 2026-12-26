//! Servidor del Nodo Cerebro: REST, WebSocket y SSE con token.
//!
//! Escucha siempre en `localhost` y, si se permite, en la IP de Tailscale o en
//! la red local.

use crate::attachments::Attachments;
use crate::brain::Brain;
use crate::client::is_tailscale;
use crate::launcher::{self, Launch, Target};
use crate::mobile_bridge::Bridge;
use crate::model_choice;
use crate::own_models;
use crate::model_search::{Range, Sort};
use crate::models::Models;
use crate::office::Format;
use crate::pairing::{Invitation, PairingCodes};
use crate::skills::{self, Skill};
use crate::protocol::*;
use crate::secrets::Secrets;
use crate::settings::{ServerSettings, Settings};
use anyhow::{bail, Context, Result};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Holgado para el máximo de imágenes y archivos por mensaje.
const MAX_MESSAGE_BYTES: usize = 40_000_000;
// Solo la sesión de escritorio de este proceso puede pedir que se oculte Nova.
pub(crate) static LOCAL_SCREEN: std::sync::LazyLock<String> = std::sync::LazyLock::new(new_token);
const SERVER_TOKEN: &str = "server_token";
/// Tailscale puede conectarse después que Nova, o cambiar de red.
const RECHECK: Duration = Duration::from_secs(20);

/// Claves que se pueden escribir desde Ajustes. Ninguna se puede leer.
pub const WRITABLE_SECRETS: &[&str] = &[
    "claude_api_key", "openai_api_key", "gemini_api_key", "google_client_secret", "telegram_bot_token", "ntfy_token",
];

/// Compara sin revelar por el tiempo cuánto coincide.
pub fn same_secret(expected: &str, given: &str) -> bool {
    let (expected, given) = (Sha256::digest(expected.as_bytes()), Sha256::digest(given.as_bytes()));
    expected.iter().zip(given.iter()).fold(0_u8, |difference, (a, b)| difference | (a ^ b)) == 0
}

pub(crate) fn new_token() -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

pub struct Server {
    pub brain: Arc<Brain>,
    pub bridge: Arc<Bridge>,
    pub models: Arc<Models>,
    pub pairing: PairingCodes,
    token: watch::Sender<String>,
    /// Direcciones en las que se está escuchando.
    listening: watch::Sender<Vec<SocketAddr>>,
}

impl Server {
    pub fn new(brain: Arc<Brain>, bridge: Arc<Bridge>, models: Arc<Models>) -> Result<Arc<Self>> {
        let token = load_token(&brain.secrets)?;
        Ok(Arc::new(Self {
            brain,
            bridge,
            models,
            pairing: PairingCodes::default(),
            token: watch::Sender::new(token),
            listening: watch::Sender::new(Vec::new()),
        }))
    }

    pub fn token(&self) -> String {
        self.token.borrow().clone()
    }

    /// Cambia el token y expulsa a los clientes que usaban el anterior.
    pub fn rotate_token(&self) -> Result<String> {
        let token = new_token();
        self.brain.secrets.set(SERVER_TOKEN, &token)?;
        self.token.send_replace(token.clone());
        Ok(token)
    }

    pub fn addresses(&self) -> Vec<SocketAddr> {
        self.listening.borrow().clone()
    }

    /// Lo que va en el código QR, con una clave nueva. Tailscale va primero: sirve
    /// también fuera de casa.
    pub async fn invite(&self) -> Result<Invitation> {
        let mut listening = self.listening.subscribe();
        // Recién activada la red local, tarda un instante en abrirse.
        let ready = listening.wait_for(|known| !reachable(known).is_empty());
        let addresses = match tokio::time::timeout(Duration::from_secs(3), ready).await {
            Ok(Ok(known)) => reachable(&known),
            _ => bail!("Nova no está abierta a otros dispositivos. Comprueba que este ordenador tiene red."),
        };
        let name = crate::brain::node_name(&self.brain.settings());
        Ok(Invitation { name, code: self.pairing.issue(), addresses })
    }

    /// Mantiene abiertas las direcciones que piden los ajustes.
    pub async fn run(self: Arc<Self>, stop: CancellationToken) {
        let app = router(Arc::clone(&self));
        let mut config = self.brain.config_version.subscribe();
        let mut open: HashMap<SocketAddr, CancellationToken> = HashMap::new();
        let mut complained = false;
        loop {
            config.mark_unchanged();
            let wanted = wanted_addresses(&self.brain.settings().server);
            open.retain(|address, listener| {
                let keep = wanted.contains(address) && !listener.is_cancelled();
                if !keep {
                    listener.cancel();
                }
                keep
            });
            for address in wanted {
                if open.contains_key(&address) {
                    continue;
                }
                match tokio::net::TcpListener::bind(address).await {
                    Ok(listener) => {
                        let closed = stop.child_token();
                        open.insert(address, closed.clone());
                        let app = app.clone();
                        tokio::spawn(async move {
                            let until = closed.clone();
                            let served =
                                axum::serve(listener, app).with_graceful_shutdown(until.cancelled_owned()).await;
                            if let Err(error) = served {
                                tracing::error!(%error, %address, "el servidor se ha detenido");
                            }
                            closed.cancel();
                        });
                        tracing::info!(%address, "escuchando");
                    }
                    Err(error) => {
                        tracing::warn!(%error, %address, "no se puede escuchar");
                        if address.ip().is_loopback() && !complained {
                            complained = true;
                            self.brain.notice(
                                NoticeLevel::Error,
                                format!("El puerto {} está ocupado. Elige otro en Ajustes › Conexión.", address.port()),
                            );
                        }
                    }
                }
            }
            let mut current: Vec<SocketAddr> = open.keys().copied().collect();
            current.sort();
            self.listening.send_if_modified(|known| {
                let changed = *known != current;
                *known = current;
                changed
            });
            tokio::select! {
                _ = tokio::time::sleep(RECHECK) => {}
                _ = config.changed() => {}
                _ = stop.cancelled() => return,
            }
        }
    }

    /// Espera a que el servidor local acepte conexiones.
    pub async fn wait_ready(&self) -> Result<SocketAddr> {
        let mut listening = self.listening.subscribe();
        let ready = async {
            loop {
                if let Some(address) = listening.borrow_and_update().iter().find(|a| a.ip().is_loopback()) {
                    return anyhow::Ok(*address);
                }
                listening.changed().await?;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), ready).await.context("El Nodo Cerebro no ha arrancado.")?
    }
}

fn load_token(secrets: &Secrets) -> Result<String> {
    if let Some(token) = secrets.get(SERVER_TOKEN)?.filter(|token| token.len() >= 32) {
        return Ok(token);
    }
    let token = new_token();
    secrets.set(SERVER_TOKEN, &token)?;
    Ok(token)
}

fn local_addresses() -> Vec<IpAddr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|interface| !interface.is_loopback())
        .map(|interface| interface.ip())
        .collect()
}

pub fn tailscale_address() -> Option<IpAddr> {
    let mut addresses: Vec<IpAddr> = local_addresses().into_iter().filter(|ip| is_tailscale(*ip)).collect();
    addresses.sort();
    addresses.into_iter().next()
}

fn wanted_addresses(settings: &ServerSettings) -> Vec<SocketAddr> {
    let mut addresses = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    for ip in local_addresses() {
        let private_v4 = matches!(ip, IpAddr::V4(v4) if v4.is_private());
        if (settings.expose_tailscale && is_tailscale(ip)) || (settings.expose_lan && private_v4) {
            addresses.push(ip);
        }
    }
    addresses.into_iter().map(|ip| SocketAddr::new(ip, settings.port)).collect()
}

fn reachable(listening: &[SocketAddr]) -> Vec<SocketAddr> {
    let mut found: Vec<_> = listening.iter().copied().filter(|a| a.is_ipv4() && !a.ip().is_loopback()).collect();
    found.sort_by_key(|address| !is_tailscale(address.ip()));
    found
}

/// Dirección que puede abrir el móvil, si la hay.
pub fn public_url(settings: &ServerSettings) -> Option<String> {
    let tailscale = tailscale_address().filter(|_| settings.expose_tailscale);
    let lan = || local_addresses().into_iter().find(|ip| matches!(ip, IpAddr::V4(v4) if v4.is_private()));
    let ip = tailscale.or_else(|| if settings.expose_lan { lan() } else { None })?;
    Some(format!("http://{}", SocketAddr::new(ip, settings.port)))
}

// ------------------------------------------------------------------- Rutas ---

struct ApiError(StatusCode, String);

impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        Self(StatusCode::BAD_REQUEST, format!("{error:#}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

type Api<T> = std::result::Result<T, ApiError>;
type App = State<Arc<Server>>;

pub fn router(server: Arc<Server>) -> Router {
    let api = Router::new().merge(project_api::routes()).merge(text_api::routes()).merge(connector_api::routes())
        .route("/status", get(status))
        .route("/snapshot", get(snapshot))
        .route("/ws", get(websocket))
        .route("/events", get(events))
        // Las fotos ocupan más que cualquier otra petición.
        .route("/messages", post(message).layer(DefaultBodyLimit::max(MAX_MESSAGE_BYTES)))
        .route("/images", get(image_status))
        .route("/images/local", post(install_images).delete(pause_images))
        .route("/images/local/files", delete(delete_images))
        .route("/images/{id}", get(image))
        .route("/conversations/{id}", get(conversation).delete(delete_conversation))
        .route("/artifacts/{id}/file", get(artifact_file).put(update_word).layer(DefaultBodyLimit::max(WORD_BODY)))
        .route("/artifacts/{id}/open", post(open_artifact))
        .route("/conversations/{id}/import", post(import_conversation).layer(DefaultBodyLimit::max(MAX_MESSAGE_BYTES)))
        .route("/settings", get(read_settings).put(write_settings))
        .route("/secrets/{name}", put(write_secret))
        .route("/accounts/{id}", delete(delete_account))
        .route("/accounts/{provider}/connect", post(connect_account))
        .route("/models", get(list_models).post(install_found_model))
        .route("/models/choices", get(list_choices).post(choose_model))
        .route("/models/search", get(search_models))
        .route("/models/details", get(model_details))
        .route("/models/{id}", post(install_model).delete(cancel_model))
        .route("/models/forget", post(forget_model))
        .route("/models/folders", get(list_own_models).post(add_model_folder))
        .route("/models/folders/remove", post(remove_model_folder))
        .route("/models/file", post(add_model_file))
        .route("/models/{id}/files", delete(delete_model))
        .route("/memories", get(list_memories).post(add_memory))
        .route("/memories/{id}", delete(delete_memory))
        .route("/skills", get(list_skills))
        .route("/skills/{name}", put(save_skill).delete(delete_skill))
        .route("/telegram/pair", post(pair_telegram))
        .route("/notifications/test", post(test_notifications))
        .route("/watcher/run", post(run_watcher))
        .route("/computer/preview", post(preview_screen))
        .route_layer(axum::middleware::from_fn_with_state(Arc::clone(&server), authorize))
        // Sin token: es donde el móvil lo consigue con la clave del código QR.
        .route("/pair", post(pair))
        .layer(DefaultBodyLimit::max(2_000_000));
    Router::new()
        .nest("/api/v1", api)
        .route("/open/{id}", get(open_in_app))
        .fallback(|| async { ApiError(StatusCode::NOT_FOUND, "No existe esa ruta.".into()) })
        .with_state(server)
}

async fn authorize(State(server): App, headers: HeaderMap, request: Request, next: Next) -> Response {
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let expected = server.token();
    if given.is_some_and(|given| same_secret(&expected, given)) {
        return next.run(request).await;
    }
    // Frena los intentos de adivinar el token.
    tokio::time::sleep(Duration::from_millis(400)).await;
    ApiError(StatusCode::UNAUTHORIZED, "Token no válido.".into()).into_response()
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
}

async fn pair(State(server): App, Json(request): Json<PairRequest>) -> Api<Json<Value>> {
    if !server.pairing.redeem(&request.code) {
        tokio::time::sleep(Duration::from_millis(400)).await;
        return Err(ApiError(StatusCode::FORBIDDEN, "Ese código QR ha caducado o ya se ha usado.".into()));
    }
    Ok(Json(json!({ "token": server.token() })))
}

async fn status(State(server): App) -> Json<Value> {
    let settings = server.brain.settings();
    Json(json!({
        "name": crate::brain::node_name(&settings),
        "version": env!("CARGO_PKG_VERSION"),
        "protocol_version": PROTOCOL_VERSION,
        "platform": std::env::consts::OS,
        "engine": server.brain.engine_status(),
    }))
}

async fn snapshot(State(server): App) -> Api<Json<Snapshot>> {
    Ok(Json(server.brain.snapshot()?))
}

/// La misma mensajería del WebSocket, para quien solo pueda hacer peticiones.
async fn message(State(server): App, headers: HeaderMap, Json(message): Json<ClientMessage>) -> Api<Json<Value>> {
    if let ClientMessage::SendChat { conversation_id, project_id, text, mode, screen, images, files } = message {
        let attachments = Attachments::read(images, files).await?;
        let local = headers.get("x-nova-screen").and_then(|v| v.to_str().ok())
            .is_some_and(|value| same_secret(&LOCAL_SCREEN, value));
        let origin = if screen && local {
            crate::brain::ScreenRequest::Local
        } else {
            crate::brain::ScreenRequest::remote(screen)
        };
        let id = server.brain.submit(conversation_id, project_id, &text, mode, attachments, origin)?;
        let run = server.brain.active_run(&id);
        return Ok(Json(json!({ "conversation_id": id, "run_id": run })));
    }
    server.brain.handle(message).await?;
    Ok(Json(json!({})))
}

async fn conversation(State(server): App, Path(id): Path<String>) -> Api<Json<Value>> {
    let store = &server.brain.store;
    let Some(conversation) = store.conversation(&id)? else {
        return Err(ApiError(StatusCode::NOT_FOUND, "Esa conversación ya no existe.".into()));
    };
    Ok(Json(json!({
        "conversation": conversation,
        "messages": store.messages(&id)?,
        "artifacts": store.shown_artifacts(&id)?,
        "nodes": store.nodes_of_conversation(&id)?,
    })))
}

async fn image(State(server): App, Path(id): Path<String>) -> Api<Json<Value>> {
    let Some(jpeg) = server.brain.store.image(&id)? else {
        return Err(ApiError(StatusCode::NOT_FOUND, "Esa imagen ya no existe.".into()));
    };
    Ok(Json(json!({ "jpeg_base64": base64::engine::general_purpose::STANDARD.encode(jpeg) })))
}

async fn delete_conversation(State(server): App, Path(id): Path<String>) -> Api<Json<Value>> {
    server.brain.handle(ClientMessage::DeleteConversation { conversation_id: id }).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Wanted {
    format: Option<String>,
}

/// El archivo de un artefacto, o su texto convertido a Word, PDF o Excel.
async fn artifact_file(
    State(server): App,
    Path(id): Path<String>,
    Query(wanted): Query<Wanted>,
) -> Api<impl IntoResponse> {
    let store = &server.brain.store;
    let gone = || ApiError(StatusCode::NOT_FOUND, "Ese documento ya no existe.".into());
    let artifact = store.artifact(&id)?.ok_or_else(gone)?;
    let bytes = match wanted.format {
        None => match (store.file(&id)?, &artifact.path) {
            (Some((_, bytes)), _) => bytes,
            // De los archivos del usuario no se guarda copia.
            (None, Some(path)) => tokio::fs::read(path).await.map_err(|_| gone())?,
            (None, None) => return Err(gone()),
        },
        Some(format) => {
            use ArtifactKind::{Document, Email, Pdf, Word};
            let format = Format::parse(&format)
                .filter(|_| matches!(artifact.kind, Document | Email | Pdf | Word))
                .context("No se puede guardar en ese formato.")?;
            let title = match artifact.title.rsplit_once('.') {
                Some((stem, _)) if artifact.kind.is_file() => stem.to_string(),
                _ => artifact.title,
            };
            let made = tokio::task::spawn_blocking(move || format.render(&artifact.content, &title, false)).await;
            made.map_err(|_| anyhow::anyhow!("No se ha podido convertir el documento."))??.bytes
        }
    };
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}

const WORD_BODY: usize = (crate::documents::MAX_DOCUMENT_BYTES as usize).div_ceil(3) * 4 + 1024;

#[derive(Deserialize)]
struct WordUpdate {
    base64: String,
    base: String,
    #[serde(default)]
    copy: bool,
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Dos dispositivos pueden intentar guardar a partir de la misma versión.
static SAVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn update_word(State(server): App, Path(id): Path<String>, Json(edit): Json<WordUpdate>) -> Api<Json<Artifact>> {
    use crate::documents::{replace_file, MAX_DOCUMENT_BYTES};
    use base64::engine::general_purpose::STANDARD;

    let invalid = || ApiError(StatusCode::BAD_REQUEST, "No es un documento de Word válido.".into());
    let gone = || ApiError(StatusCode::NOT_FOUND, "Ese documento ya no existe.".into());
    let changed =
        || ApiError(StatusCode::CONFLICT, "El documento ha cambiado en el ordenador desde que lo abriste.".into());
    let bytes = STANDARD.decode(edit.base64).map_err(|_| invalid())?;
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, "El documento es demasiado grande.".into()));
    }
    let content = crate::office::word::read(&bytes).map_err(|_| invalid())?;

    let _guard = SAVING.lock().await;
    let brain = &server.brain;
    let store = &brain.store;
    let mut artifact = store.artifact(&id)?.ok_or_else(gone)?;
    let path = match artifact.kind {
        ArtifactKind::Word => {
            let path = PathBuf::from(store.file_path(&id)?.or(artifact.path.take()).ok_or_else(gone)?);
            if edit.copy {
                artifact.id = new_id();
                let folder = path.parent().ok_or_else(gone)?;
                let stem = path.file_stem().ok_or_else(gone)?.to_string_lossy();
                crate::write_numbered(folder, &stem, "docx", &bytes, 2)?
            } else {
                match tokio::fs::read(&path).await {
                    Ok(current) if digest(&current) != edit.base => return Err(changed()),
                    Ok(current) => store.keep_file(&id, artifact.updated_at, &current)?,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        let (_, saved) = store.file(&id)?.filter(|(_, saved)| digest(saved) == edit.base).ok_or_else(gone)?;
                        store.keep_file(&id, artifact.updated_at, &saved)?;
                    }
                    Err(error) => return Err(anyhow::Error::from(error).into()),
                }
                replace_file(&path, &bytes).await?;
                path
            }
        }
        ArtifactKind::Document if artifact.path.is_none() => {
            if !edit.copy && digest(artifact.content.as_bytes()) != edit.base {
                return Err(changed());
            }
            if edit.copy {
                artifact.id = new_id();
            } else {
                store.keep_version(&artifact)?;
            }
            let folder = brain.settings().workspace(&brain.data_dir);
            let title = artifact.title.trim().trim_end_matches(".docx").trim_matches('.');
            let name: String = title.chars().take(100).collect();
            crate::write_new(
                &folder,
                &format!("{}.docx", if name.is_empty() { "Documento" } else { name.as_str() }),
                &bytes,
            )?
        }
        _ => return Err(invalid()),
    };
    artifact.title = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    artifact.path = Some(path.to_string_lossy().into_owned());
    artifact.external = true;
    artifact.content = content;
    artifact.kind = ArtifactKind::Word;
    artifact.preview = None;
    artifact.language = None;
    artifact.updated_at = chrono::Utc::now();
    store.save_artifact(&artifact)?;
    store.forget_file(&artifact.id)?;
    brain.emit(ServerEvent::ArtifactCompleted { artifact: artifact.clone() });
    Ok(Json(artifact))
}

/// Abre el archivo en la pantalla del Nodo Cerebro, con su programa habitual.
async fn open_artifact(State(server): App, Path(id): Path<String>) -> Api<Json<Value>> {
    let store = &server.brain.store;
    let artifact = store.artifact(&id)?.context("Ese documento ya no existe.")?;
    let path = match store.file_path(&id)?.or(artifact.path) {
        Some(path) => PathBuf::from(path),
        None => return Err(ApiError(StatusCode::NOT_FOUND, "Ese documento ya no existe.".into())),
    };
    // Abrir un programa lo ejecutaría.
    if !artifact.kind.is_file() && !launcher::only_shows(&path) && !matches!(artifact.kind, ArtifactKind::Html | ArtifactKind::Diagram) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "Este archivo podría ejecutarse al abrirlo. Míralo aquí o guárdalo.".into()));
    }
    if !path.is_file() {
        return Err(ApiError(StatusCode::NOT_FOUND, format!("El archivo ya no está en {}.", path.display())));
    }
    server.brain.launcher.launch(&Launch { app: None, target: Some(Target::File(path)) }).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Imported {
    conversation: Conversation,
    messages: Vec<ChatMessage>,
    /// Imágenes creadas en el móvil.
    #[serde(default)]
    artifacts: Vec<Artifact>,
}

async fn import_conversation(
    State(server): App,
    Path(id): Path<String>,
    Json(imported): Json<Imported>,
) -> Api<Json<Value>> {
    if imported.conversation.id != id {
        return Err(ApiError(StatusCode::BAD_REQUEST, "La conversación no coincide.".into()));
    }
    server.brain.import_conversation(imported.conversation, &imported.messages, &imported.artifacts)?;
    // El móvil no borra sus imágenes hasta que se le dice cuántas han llegado.
    Ok(Json(json!({ "artifacts": imported.artifacts.len() })))
}

async fn read_settings(State(server): App) -> Api<Json<Value>> {
    let secrets: HashMap<&str, bool> = WRITABLE_SECRETS
        .iter()
        .map(|name| Ok((*name, server.brain.secrets.get(name)?.is_some_and(|value| !value.is_empty()))))
        .collect::<Result<_>>()?;
    let settings = server.brain.settings();
    Ok(Json(json!({
        "settings": settings,
        "secrets": secrets,
        "workspace": settings.workspace(&server.brain.data_dir),
        "platform": std::env::consts::OS,
        "public_url": public_url(&settings.server),
        "local_engine": cfg!(feature = "local-llm"),
    })))
}

async fn write_settings(State(server): App, Json(settings): Json<Settings>) -> Api<Json<Value>> {
    server.brain.save_settings(settings)?;
    read_settings(State(server)).await
}

#[derive(Deserialize)]
struct SecretValue {
    value: String,
}

async fn write_secret(
    State(server): App,
    Path(name): Path<String>,
    Json(secret): Json<SecretValue>,
) -> Api<Json<Value>> {
    if !WRITABLE_SECRETS.contains(&name.as_str()) {
        return Err(ApiError(StatusCode::NOT_FOUND, "Esa clave no existe.".into()));
    }
    let value = secret.value.trim();
    if value.is_empty() {
        server.brain.secrets.delete(&name)?;
    } else {
        server.brain.secrets.set(&name, value)?;
    }
    server.brain.config_changed();
    Ok(Json(json!({ "saved": !value.is_empty() })))
}

async fn connect_account(State(server): App, Path(provider): Path<String>) -> Api<Json<Value>> {
    let kind = match provider.as_str() {
        "gmail" => EmailProviderKind::Gmail,
        "outlook" => EmailProviderKind::Outlook,
        _ => return Err(ApiError(StatusCode::NOT_FOUND, "Proveedor desconocido.".into())),
    };
    let url = server.brain.connect_account(kind).await?;
    // La vuelta del inicio de sesión llega a `localhost`, así que tiene que
    // abrirse en este equipo aunque lo pida el móvil.
    tauri_plugin_opener::open_url(url.as_str(), None::<&str>)
        .map_err(|error| anyhow::anyhow!("no se pudo abrir el navegador: {error}"))?;
    Ok(Json(json!({})))
}

async fn delete_account(State(server): App, Path(id): Path<String>) -> Api<Json<Value>> {
    server.brain.remove_account(&id)?;
    Ok(Json(json!({})))
}

async fn image_status(State(server): App) -> Json<Value> {
    Json(crate::images::status(&server.brain))
}

async fn install_images(State(server): App) -> Api<Json<Value>> {
    crate::images::start(&server.brain)?;
    Ok(Json(json!({})))
}

async fn pause_images(State(server): App) -> Json<Value> {
    server.brain.images.pause();
    Json(json!({}))
}

async fn delete_images(State(server): App) -> Api<Json<Value>> {
    crate::images::delete(&server.brain)?;
    Ok(Json(json!({})))
}

async fn list_models(State(server): App) -> Api<impl IntoResponse> {
    Ok(Json(server.models.list()?))
}

async fn list_choices(State(server): App) -> Api<impl IntoResponse> {
    let models = Arc::clone(&server.models);
    // Mira en las carpetas del usuario, que pueden estar en un disco lento.
    Ok(Json(tokio::task::spawn_blocking(move || model_choice::list(&models)).await.map_err(anyhow::Error::from)??))
}

async fn list_own_models(State(server): App) -> Api<impl IntoResponse> {
    let models = Arc::clone(&server.models);
    Ok(Json(tokio::task::spawn_blocking(move || own_models::folders(&models)).await.map_err(anyhow::Error::from)?))
}

async fn add_model_folder(State(server): App, Json(folder): Json<ExternalModel>) -> Api<Json<Value>> {
    own_models::add_folder(&server.brain, &folder.path)?;
    Ok(Json(json!({})))
}

async fn remove_model_folder(State(server): App, Json(folder): Json<ExternalModel>) -> Api<Json<Value>> {
    own_models::remove_folder(&server.brain, &folder.path)?;
    Ok(Json(json!({})))
}

async fn add_model_file(State(server): App, Json(model): Json<ExternalModel>) -> Api<Json<Value>> {
    own_models::add_file(&server.models, &model.path)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Chosen {
    id: String,
}

async fn choose_model(State(server): App, Json(chosen): Json<Chosen>) -> Api<impl IntoResponse> {
    model_choice::choose(&server.models, &chosen.id)?;
    list_choices(State(server)).await
}

#[derive(Deserialize)]
struct ModelQuery {
    #[serde(default)]
    text: String,
    #[serde(default)]
    sort: Sort,
    min: Option<u64>,
    max: Option<u64>,
}

async fn search_models(State(server): App, Query(query): Query<ModelQuery>) -> Api<impl IntoResponse> {
    Ok(Json(server.models.search(&query.text, query.sort, Range { min: query.min, max: query.max }).await?))
}

#[derive(Deserialize)]
struct RepoQuery {
    repo: String,
}

async fn model_details(State(server): App, Query(query): Query<RepoQuery>) -> Api<impl IntoResponse> {
    Ok(Json(server.models.details(&query.repo).await?))
}

#[derive(Deserialize)]
struct FoundModel {
    repo: String,
    variant: String,
}

async fn install_found_model(State(server): App, Json(model): Json<FoundModel>) -> Api<Json<Value>> {
    let id = server.models.install_found(&model.repo, &model.variant).await?;
    Ok(Json(json!({ "id": id })))
}

async fn install_model(State(server): App, Path(id): Path<String>) -> Api<Json<Value>> {
    server.models.install(&id)?;
    Ok(Json(json!({})))
}

async fn cancel_model(State(server): App, Path(id): Path<String>) -> Json<Value> {
    server.models.cancel(&id);
    Json(json!({}))
}

#[derive(Deserialize)]
struct ExternalModel {
    path: String,
}

async fn forget_model(State(server): App, Json(model): Json<ExternalModel>) -> Api<Json<Value>> {
    model_choice::forget(&server.models, &model.path).await?;
    Ok(Json(json!({})))
}

async fn delete_model(State(server): App, Path(id): Path<String>) -> Api<Json<Value>> {
    server.models.delete(&id).await?;
    Ok(Json(json!({})))
}

async fn list_skills(State(server): App) -> Api<Json<Vec<Skill>>> {
    Ok(Json(skills::all(&server.brain.data_dir)))
}

#[derive(Deserialize)]
struct SkillText {
    description: String,
    content: String,
}

async fn save_skill(State(server): App, Path(name): Path<String>, Json(skill): Json<SkillText>) -> Api<Json<Skill>> {
    Ok(Json(skills::save(&server.brain.data_dir, &name, &skill.description, &skill.content)?))
}

async fn delete_skill(State(server): App, Path(name): Path<String>) -> Api<Json<Value>> {
    skills::remove(&server.brain.data_dir, &name)?;
    Ok(Json(json!({})))
}

async fn list_memories(State(server): App) -> Api<impl IntoResponse> {
    Ok(Json(server.brain.store.memories()?))
}

#[derive(Deserialize)]
struct NewMemory {
    text: String,
}

async fn add_memory(State(server): App, Json(memory): Json<NewMemory>) -> Api<Json<Value>> {
    server.brain.remember(&memory.text).await?;
    Ok(Json(json!({})))
}

async fn delete_memory(State(server): App, Path(id): Path<i64>) -> Api<Json<Value>> {
    server.brain.store.delete_memory(id)?;
    Ok(Json(json!({})))
}

async fn pair_telegram(State(server): App) -> Api<impl IntoResponse> {
    Ok(Json(server.bridge.start_pairing().await?))
}

async fn test_notifications(State(server): App) -> Api<Json<Value>> {
    server.bridge.test().await?;
    Ok(Json(json!({})))
}

async fn run_watcher(State(server): App) -> Api<Json<Value>> {
    if !server.brain.settings().watcher.enabled {
        return Err(ApiError(StatusCode::BAD_REQUEST, "La vigilancia está desactivada en Ajustes › Correo.".into()));
    }
    server.brain.check_mail.notify_one();
    Ok(Json(json!({})))
}

async fn preview_screen(State(server): App) -> Api<Json<Value>> {
    let settings = server.brain.settings().computer;
    let image = server.brain.computer.preview(&settings).await?;
    Ok(Json(json!({ "jpeg_base64": image })))
}

/// Telegram solo admite enlaces http: esta página salta a la app.
async fn open_in_app(Path(id): Path<String>) -> Response {
    // Solo identificadores propios: el valor acaba dentro del HTML.
    let Ok(id) = id.parse::<uuid::Uuid>() else {
        return ApiError(StatusCode::NOT_FOUND, "Enlace no válido.".into()).into_response();
    };
    let page = format!(
        "<!doctype html><html lang=es><meta charset=utf-8><meta name=viewport content='width=device-width'>\
         <title>Nova</title><meta http-equiv=refresh content='0;url=nova://alert/{id}'>\
         <body style='font:18px system-ui;display:grid;place-items:center;height:90vh'>\
         <a href='nova://alert/{id}'>Abrir en Nova</a>"
    );
    ([(header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'")], Html(page)).into_response()
}

// ----------------------------------------------------------------- Eventos ---

fn full_state(brain: &Brain) -> ServerEvent {
    match brain.snapshot() {
        Ok(snapshot) => ServerEvent::Snapshot { snapshot: Box::new(snapshot) },
        Err(error) => ServerEvent::Notice {
            level: NoticeLevel::Error,
            message: format!("No se pudo leer el estado: {error:#}"),
        },
    }
}

mod connector_api;
mod project_api;
mod text_api;

#[derive(Deserialize)]
struct Subscription {
    protocol: Option<u32>,
}

impl Subscription {
    fn accepts(&self, event: &ServerEvent) -> bool {
        self.protocol.is_some_and(|version| version >= 6)
            || !matches!(event, ServerEvent::ProjectUpserted { .. } | ServerEvent::ProjectDeleted { .. })
    }
}

async fn events(State(server): App, Query(sub): Query<Subscription>) -> Sse<impl futures_util::Stream<Item = Result<Event, axum::Error>>> {
    let mut token = server.token.subscribe();
    let stream = async_stream::stream! {
        // Primero la suscripción y luego el estado: así no se pierde nada.
        let mut events = server.brain.subscribe();
        yield Event::default().json_data(full_state(&server.brain));
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Ok(event) if !sub.accepts(&event) => continue,
                    Ok(event) => yield Event::default().json_data(event),
                    Err(RecvError::Lagged(_)) => yield Event::default().json_data(full_state(&server.brain)),
                    Err(RecvError::Closed) => break,
                },
                _ = token.changed() => break,
            }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn websocket(State(server): App, Query(sub): Query<Subscription>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.max_message_size(2_000_000).on_upgrade(move |socket| serve_socket(server, socket, sub))
}

async fn send(socket: &mut WebSocket, event: &ServerEvent) -> Result<()> {
    // Un móvil sin cobertura no debe retener la conexión para siempre.
    tokio::time::timeout(Duration::from_secs(20), socket.send(Message::text(serde_json::to_string(event)?)))
        .await
        .context("el cliente no recibe")??;
    Ok(())
}

async fn serve_socket(server: Arc<Server>, mut socket: WebSocket, sub: Subscription) {
    if let Err(error) = socket_loop(&server, &mut socket, sub).await {
        tracing::debug!(%error, "cliente desconectado");
    }
}

async fn socket_loop(server: &Arc<Server>, socket: &mut WebSocket, sub: Subscription) -> Result<()> {
    let mut token = server.token.subscribe();
    let mut events = server.brain.subscribe();
    send(socket, &full_state(&server.brain)).await?;
    // Las respuestas que solo interesan a este cliente.
    let (own, mut replies) = tokio::sync::mpsc::unbounded_channel();
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(event) if !sub.accepts(&event) => continue,
                Ok(event) => send(socket, &event).await?,
                Err(RecvError::Lagged(_)) => send(socket, &full_state(&server.brain)).await?,
                Err(RecvError::Closed) => return Ok(()),
            },
            Some(reply) = replies.recv() => send(socket, &reply).await?,
            _ = token.changed() => {
                socket.send(Message::Close(None)).await?;
                return Ok(());
            }
            incoming = tokio::time::timeout(Duration::from_secs(90), socket.recv()) => {
                let text = match incoming.context("cliente sin actividad")? {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Close(_))) | None => return Ok(()),
                    Some(Ok(_)) => continue,
                    Some(Err(error)) => return Err(error.into()),
                };
                match serde_json::from_str(&text) {
                    Ok(ClientMessage::Ping) => send(socket, &ServerEvent::Pong).await?,
                    Ok(ClientMessage::Sync) => send(socket, &full_state(&server.brain)).await?,
                    Ok(message) => {
                        let (brain, own) = (Arc::clone(&server.brain), own.clone());
                        tokio::spawn(async move {
                            if let Err(error) = brain.handle(message).await {
                                // Si ya se ha ido, no hay a quién contárselo.
                                let _ = own.send(ServerEvent::Notice {
                                    level: NoticeLevel::Error,
                                    message: format!("{error:#}"),
                                });
                            }
                        });
                    }
                    Err(error) => {
                        send(socket, &ServerEvent::Notice {
                            level: NoticeLevel::Error,
                            message: format!("Mensaje no reconocido: {error}"),
                        })
                        .await?;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::TestBrain;
    use crate::client::{ClientSink, ConnectionMode, ConnectionState, RemoteClient};
    use tokio::sync::mpsc;

    struct Channel {
        events: mpsc::UnboundedSender<Value>,
        states: mpsc::UnboundedSender<ConnectionState>,
    }

    impl ClientSink for Channel {
        fn event(&self, event: Value) {
            self.events.send(event).unwrap();
        }
        fn connection(&self, state: ConnectionState) {
            self.states.send(state).unwrap();
        }
    }

    pub(super) async fn start(test: &TestBrain) -> (Arc<Server>, String) {
        let brain = &test.brain;
        let server =
            Server::new(Arc::clone(brain), Bridge::new(Arc::clone(brain)), Models::new(Arc::clone(brain))).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = router(Arc::clone(&server));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (server, url)
    }

    async fn next(events: &mut mpsc::UnboundedReceiver<Value>, kind: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = events.recv().await.unwrap();
                if event["type"] == kind {
                    return event;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no ha llegado {kind}"))
    }

    #[tokio::test]
    async fn saves_word_without_overwriting_other_edits() {
        let test = TestBrain::new(&[]);
        let (server, url) = start(&test).await;
        let store = &test.brain.store;
        let conversation = Conversation { project_id: None, task: None, main: false, id: "c".into(), title: "t".into(), updated_at: chrono::Utc::now() };
        store.save_conversation(&conversation).unwrap();
        let artifact = Artifact {
            id: "a".into(),
            conversation_id: "c".into(),
            title: "informe.docx".into(),
            kind: ArtifactKind::Word,
            language: None,
            preview: None,
            path: None,
            external: false,
            created_in: None,
            from_photo: false,
            image_sources: Vec::new(),
            content: "# Informe\n\n| Mes | Total |\n|---|---|\n| Enero | 5 |".into(),
            updated_at: chrono::Utc::now(),
        };
        store.save_artifact(&artifact).unwrap();
        let path = test.folder.path().join("informe.docx");
        store.save_file("a", &path, b"original").unwrap();
        store.save_artifact(&Artifact { id: "b".into(), kind: ArtifactKind::Document, ..artifact }).unwrap();

        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let data = crate::office::compose::create("Nuevo texto", "t", false).unwrap();
        let put = |id: &str, base: &[u8], bytes: &[u8], copy: bool| {
            http.put(format!("{url}/api/v1/artifacts/{id}/file")).json(&json!({
                "base": digest(base), "base64": base64::engine::general_purpose::STANDARD.encode(bytes), "copy": copy
            }))
        };
        let save = |id: &str, base: &[u8], bytes: &[u8], copy: bool| {
            put(id, base, bytes, copy).bearer_auth(server.token()).send()
        };
        assert_eq!(put("a", b"original", &data, false).send().await.unwrap().status(), 401);
        assert_eq!(save("a", b"otra", &data, false).await.unwrap().status(), 404);
        assert_eq!(save("a", b"original", b"roto", false).await.unwrap().status(), 400);
        assert!(!path.exists());
        assert_eq!(save("a", b"original", &data, false).await.unwrap().status(), 200);
        assert_eq!(std::fs::read(&path).unwrap(), data);
        assert!(store.file("a").unwrap().is_none());
        std::fs::write(&path, b"externo").unwrap();
        assert_eq!(save("a", &data, &data, false).await.unwrap().status(), 409);
        let copy = save("a", b"original", &data, true).await.unwrap().json::<Artifact>().await.unwrap();
        assert_ne!(copy.id, "a");
        assert_eq!(copy.title, "informe (2).docx");
        let another = save("a", &data, &data, true).await.unwrap().json::<Artifact>().await.unwrap();
        assert_eq!(another.title, "informe (3).docx");
        assert_eq!(std::fs::read(&path).unwrap(), b"externo");
        assert_eq!(save("a", b"externo", &data, false).await.unwrap().status(), 200);
        assert_eq!(std::fs::read(&path).unwrap(), data);
        // Cada guardado deja lo que había, también lo escrito desde fuera de Nova.
        let kept = |id: &str| {
            let list = store.versions(id).unwrap();
            list.iter().map(|v| store.version(id, v.id).unwrap().unwrap()).collect::<Vec<_>>()
        };
        assert_eq!(kept("a"), [(String::new(), Some(b"externo".to_vec())), (String::new(), Some(b"original".to_vec()))]);
        assert!(!store.wrote_file(&path, &data).unwrap());
        assert!(store.file("a").unwrap().is_none());
        let saved = store.artifact("a").unwrap().unwrap();
        assert!(saved.external && saved.content.contains("Nuevo texto"));
        let text = store.artifact("b").unwrap().unwrap().content;
        assert_eq!(save("b", b"anterior", &data, false).await.unwrap().status(), 409);
        assert_eq!(save("b", text.as_bytes(), &data, false).await.unwrap().status(), 200);
        let converted = store.artifact("b").unwrap().unwrap();
        assert!(converted.external && converted.kind == ArtifactKind::Word);
        let made = PathBuf::from(converted.path.unwrap());
        assert_eq!(std::fs::read(&made).unwrap(), data);
        assert_eq!(kept("b"), [(text, None)]);

        // Recuperar el texto del que salió lo vuelve a pasar a Word, y lo de ahora queda guardado.
        let restore = |id: &str, version: i64| {
            http.post(format!("{url}/api/v1/artifacts/{id}/versions/{version}")).bearer_auth(server.token()).send()
        };
        let first = store.versions("b").unwrap()[0].id;
        assert_eq!(restore("a", first).await.unwrap().status(), 404);
        let back = restore("b", first).await.unwrap().json::<Artifact>().await.unwrap();
        assert!(back.content.contains("Enero") && back.kind == ArtifactKind::Word && back.external);
        assert_ne!(std::fs::read(&made).unwrap(), data);
        assert_eq!(kept("b")[0].1.as_deref(), Some(&data[..]));
        let edited = store.versions("b").unwrap()[0].id;
        assert_eq!(restore("b", edited).await.unwrap().status(), 200);
        assert_eq!(std::fs::read(&made).unwrap(), data);
    }

    #[tokio::test]
    async fn documents_are_downloaded_converted_and_opened() {
        let test = TestBrain::new(&[]);
        let (server, url) = start(&test).await;
        let store = &test.brain.store;
        let conversation = Conversation { project_id: None, task: None, main: false, id: "c".into(), title: "t".into(), updated_at: chrono::Utc::now() };
        store.save_conversation(&conversation).unwrap();
        let artifact = Artifact {
            id: "a".into(),
            conversation_id: "c".into(),
            title: "informe.docx".into(),
            kind: ArtifactKind::Word,
            language: None,
            preview: None,
            path: None,
            image_sources: Vec::new(),
            from_photo: false,
            external: false,
            created_in: None,
            content: "# Informe\n\n| Mes | Total |\n|---|---|\n| Enero | 5 |".into(),
            updated_at: chrono::Utc::now(),
        };
        store.save_artifact(&artifact).unwrap();
        let path = test.folder.path().join("informe.docx");
        store.save_file("a", &path, b"original").unwrap();
        store.save_artifact(&Artifact { id: "b".into(), kind: ArtifactKind::Document, ..artifact }).unwrap();

        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let fetch = |path: &str| http.get(format!("{url}/api/v1/artifacts/{path}")).bearer_auth(server.token()).send();
        assert_eq!(http.get(format!("{url}/api/v1/artifacts/a/file")).send().await.unwrap().status(), 401);
        assert_eq!(fetch("a/file").await.unwrap().bytes().await.unwrap().as_ref(), b"original");
        assert!(fetch("a/file?format=pdf").await.unwrap().bytes().await.unwrap().starts_with(b"%PDF"));
        for format in ["docx", "xlsx"] {
            let bytes = fetch(&format!("b/file?format={format}")).await.unwrap().bytes().await.unwrap().to_vec();
            let text = crate::documents::read_bytes(&format!("x.{format}"), bytes).await.unwrap().unwrap();
            assert!(text.contains("Enero"), "{text}");
        }
        for wrong in ["b/file", "x/file", "b/file?format=exe"] {
            assert!(fetch(wrong).await.unwrap().status().is_client_error(), "{wrong}");
        }

        let open = || http.post(format!("{url}/api/v1/artifacts/a/open")).bearer_auth(server.token()).send();
        assert_eq!(open().await.unwrap().status(), 404, "ya no está en su sitio");
        std::fs::write(&path, b"original").unwrap();
        assert_eq!(open().await.unwrap().status(), 200);
        assert_eq!(test.launcher.log.lock().unwrap()[0].target, Some(Target::File(path)));

        // Un archivo del usuario: se descarga como está en el disco, y un programa no se abre.
        let script = test.folder.path().join("tarea.py");
        std::fs::write(&script, b"print()").unwrap();
        let mut shown = store.artifact("b").unwrap().unwrap();
        (shown.kind, shown.path) = (ArtifactKind::Code, Some(script.display().to_string()));
        store.save_artifact(&shown).unwrap();
        assert_eq!(fetch("b/file").await.unwrap().bytes().await.unwrap().as_ref(), b"print()");
        let open = http.post(format!("{url}/api/v1/artifacts/b/open")).bearer_auth(server.token()).send();
        assert_eq!(open.await.unwrap().status(), 400);
        assert_eq!(test.launcher.log.lock().unwrap().len(), 1);

        store.delete_conversation("c").unwrap();
        assert!(store.file("a").unwrap().is_none());
    }

    #[tokio::test]
    async fn everything_but_the_link_page_needs_the_token() {
        let test = TestBrain::new(&[]);
        let (server, url) = start(&test).await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        for path in ["status", "snapshot", "settings", "ws", "events", "models", "models/choices", "images"] {
            let response = http.get(format!("{url}/api/v1/{path}")).bearer_auth("otro").send().await.unwrap();
            assert_eq!(response.status(), 401, "{path}");
        }
        let good = http.get(format!("{url}/api/v1/status")).bearer_auth(server.token()).send().await.unwrap();
        assert_eq!(good.status(), 200);
        let page = http.get(format!("{url}/open/<script>")).send().await.unwrap();
        assert_eq!(page.status(), 404);
        let page = http.get(format!("{url}/open/{}", new_id())).send().await.unwrap().text().await.unwrap();
        assert!(page.contains("nova://alert/"));
    }

    #[tokio::test]
    async fn a_phone_pairs_once_with_the_code() {
        let test = TestBrain::new(&[]);
        let (server, url) = start(&test).await;
        let invitation = Invitation {
            name: "Mac".into(),
            code: server.pairing.issue(),
            // La primera no contesta: tiene que usar la otra.
            addresses: vec!["127.0.0.1:9".parse().unwrap(), url.trim_start_matches("http://").parse().unwrap()],
        };
        let phone = crate::client::computer_tests::fixture();
        phone.client.pair(&invitation.link()).await.unwrap();
        let id = crate::client::computer_tests::connected(&phone.client).await;
        let profile = phone.client.profile().unwrap();
        assert_eq!(profile.computers.len(), 1);
        assert_eq!(profile.find(&id).unwrap().url, format!("{url}/"));

        let error = phone.client.pair(&invitation.link()).await.unwrap_err().to_string();
        assert!(error.contains("ya se ha usado"), "{error}");
        assert_eq!(phone.client.connected_id().unwrap(), id, "la conexión que había sigue");

        // Con el token cambiado, escanear otra vez arregla el mismo equipo.
        server.rotate_token().unwrap();
        let again = Invitation { code: server.pairing.issue(), ..invitation };
        phone.client.pair(&again.link()).await.unwrap();
        let profile = phone.client.profile().unwrap();
        assert_eq!(profile.computers.len(), 1);
        assert_eq!(profile.selected.as_deref(), Some(id.as_str()));
    }

    #[test]
    fn the_code_offers_tailscale_first_and_never_localhost() {
        let known = ["127.0.0.1:1", "192.168.1.2:1", "100.90.1.2:1", "[fd7a:115c:a1e0::1]:1"];
        let known: Vec<SocketAddr> = known.iter().map(|address| address.parse().unwrap()).collect();
        assert_eq!(reachable(&known), [known[2], known[1]]);
    }

    #[tokio::test]
    async fn secrets_are_written_but_never_read() {
        let test = TestBrain::new(&[]);
        let (server, url) = start(&test).await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let write = |name: &str| {
            http.put(format!("{url}/api/v1/secrets/{name}"))
                .bearer_auth(server.token())
                .json(&json!({ "value": "clave-secreta" }))
                .send()
        };
        assert_eq!(write("claude_api_key").await.unwrap().status(), 200);
        assert_eq!(write("server_token").await.unwrap().status(), 404);
        let settings =
            http.get(format!("{url}/api/v1/settings")).bearer_auth(server.token()).send().await.unwrap();
        let text = settings.text().await.unwrap();
        assert!(text.contains("\"claude_api_key\":true") && !text.contains("clave-secreta"));

        // Con su clave, ya se puede elegir desde el chat.
        let choices = format!("{url}/api/v1/models/choices");
        let list: Value =
            http.get(&choices).bearer_auth(server.token()).send().await.unwrap().json().await.unwrap();
        let mut claude = json!([{
            "id": "cloud:claude", "name": "claude-opus-5-6", "place": "cloud", "provider": "Claude", "active": false
        }]);
        assert_eq!(list, claude);
        let choose = http.post(&choices).bearer_auth(server.token()).json(&json!({ "id": "cloud:claude" }));
        claude[0]["active"] = true.into();
        assert_eq!(choose.send().await.unwrap().json::<Value>().await.unwrap(), claude);
    }

    #[tokio::test]
    async fn chats_held_on_the_phone_are_added_once_to_the_original() {
        let test = TestBrain::new(&[]);
        let (server, url) = start(&test).await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let conversation = Conversation { project_id: None, task: None, main: false, id: "c".into(), title: "Original".into(), updated_at: chrono::Utc::now() };
        test.brain.store.save_conversation(&conversation).unwrap();
        let import = |path: &str, run_id: &str| {
            let message = json!({
                "id": "m", "conversation_id": "c", "role": "user", "content": "hola", "run_id": run_id, "error": null,
                "created_at": "2026-12-24T10:00:00Z",
            });
            http.post(format!("{url}/api/v1/conversations/{path}/import"))
                .bearer_auth(server.token())
                .json(&json!({
                    "conversation": { "id": "c", "title": "Otro", "updated_at": "2026-12-24T10:00:00Z", "on_device": true },
                    "messages": [message],
                }))
                .send()
        };
        assert_eq!(import("c", "device-iphone-1").await.unwrap().status(), 200);
        assert_eq!(import("c", "device-iphone-1").await.unwrap().status(), 200);
        assert_eq!(import("c", "otra").await.unwrap().status(), 400);
        assert_eq!(import("d", "device-iphone-1").await.unwrap().status(), 400);
        assert_eq!(test.brain.store.messages("c").unwrap().len(), 1);
        assert_eq!(test.brain.store.conversation("c").unwrap().unwrap().title, "Original");

        // Con una imagen hecha en el móvil.
        use base64::Engine;
        let png = crate::pictures::testing::png(1_024, 1_024, [1, 2, 3, 255]);
        let picture = uuid::Uuid::new_v4().to_string();
        let send = |id: &str, run_id: &str| {
            let content = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png));
            http.post(format!("{url}/api/v1/conversations/c/import")).bearer_auth(server.token()).json(&json!({
                "conversation": { "id": "c", "title": "Otro", "updated_at": "2026-12-24T10:00:00Z" },
                "messages": [],
                "artifacts": [{
                    "id": id, "conversation_id": "c", "title": "Gato", "kind": "image", "language": null,
                    "content": content, "created_in": run_id, "updated_at": "2026-12-24T10:00:00Z",
                }],
            })).send()
        };
        assert_eq!(send("../../fuera", "device-iphone-images-1").await.unwrap().status(), 400);
        assert_eq!(send(&picture, "otra").await.unwrap().status(), 400);
        for _ in 0..2 {
            let reply: Value = send(&picture, "device-iphone-images-1").await.unwrap().json().await.unwrap();
            assert_eq!(reply["artifacts"], 1);
        }
        let saved = test.brain.store.artifacts("c").unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(std::fs::read(saved[0].path.as_ref().unwrap()).unwrap(), png);
    }

    #[tokio::test]
    async fn the_real_client_chats_end_to_end() {
        let test = TestBrain::new(&["Hola, Ana.", r#"{"thought":"","action":"finish","args":{"result":"Listo"}}"#]);
        let (server, url) = start(&test).await;
        let (events, mut received) = mpsc::unbounded_channel();
        let (states, mut changes) = mpsc::unbounded_channel();
        let client = Arc::new(
            RemoteClient::new(
                Arc::new(Secrets::in_memory()),
                test.folder.path().join("conexion.json"),
                Arc::new(Channel { events, states }),
            )
            .unwrap(),
        );
        assert!(client.connect(ConnectionMode::Remote, &url, "mal").await.is_err());
        client.connect(ConnectionMode::Remote, &url, &server.token()).await.unwrap();
        next(&mut received, "snapshot").await;

        client.send(json!({ "type": "send_chat", "text": "hola", "mode": "chat" })).unwrap();
        let mut streamed = String::new();
        let run = loop {
            let event = received.recv().await.unwrap();
            match event["type"].as_str().unwrap() {
                "token_delta" => streamed.push_str(event["delta"].as_str().unwrap()),
                "run_finished" => break event,
                _ => {}
            }
        };
        assert_eq!(streamed, "Hola, Ana.");
        assert_eq!(run["status"], "succeeded");

        client.send(json!({ "type": "resolve_alert", "alert_id": "x", "action": "ignore" })).unwrap();
        assert!(next(&mut received, "notice").await["message"].as_str().unwrap().contains("resuelto"));

        let conversations = client.request("GET", "snapshot", None).await.unwrap()["conversations"].clone();
        let id = conversations[0]["id"].as_str().unwrap();
        let detail = client.request("GET", &format!("conversations/{id}"), None).await.unwrap();
        assert_eq!(detail["messages"][1]["content"], "Hola, Ana.");
        assert!(client.request("GET", "../../open/x", None).await.is_err());

        // Al cambiar el token, el cliente queda fuera y lo sabe.
        server.rotate_token().unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !matches!(changes.recv().await.unwrap(), ConnectionState::Rejected { .. }) {}
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn photos_travel_through_the_api() {
        let test = TestBrain::with_vision(&["Ruido."], true);
        let (server, url) = start(&test).await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        // Ruido, para que no se comprima: varios megas, como una foto.
        let noise = image::RgbImage::from_fn(1400, 1000, |_, _| image::Rgb(rand::random()));
        let mut bytes = std::io::Cursor::new(Vec::new());
        noise.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let photo = base64::engine::general_purpose::STANDARD.encode(bytes.into_inner());
        assert!(photo.len() > 4_000_000);
        let sent = http
            .post(format!("{url}/api/v1/messages"))
            .bearer_auth(server.token())
            .json(&json!({ "type": "send_chat", "text": "¿Qué ves?", "mode": "chat", "images": [photo] }))
            .send()
            .await
            .unwrap();
        assert_eq!(sent.status(), 200);
        let id = sent.json::<Value>().await.unwrap()["conversation_id"].as_str().unwrap().to_string();
        let image = test.brain.store.messages(&id).unwrap()[0].images[0].id.clone();
        let path = format!("{url}/api/v1/images/{image}");
        assert_eq!(http.get(&path).send().await.unwrap().status(), 401);
        let reply: Value = http.get(&path).bearer_auth(server.token()).send().await.unwrap().json().await.unwrap();
        let jpeg = base64::engine::general_purpose::STANDARD.decode(reply["jpeg_base64"].as_str().unwrap()).unwrap();
        assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 1400);
    }

    #[test]
    fn only_local_addresses_are_open_by_default() {
        let closed = ServerSettings { expose_tailscale: false, ..ServerSettings::default() };
        assert_eq!(wanted_addresses(&closed), ["127.0.0.1:8787".parse().unwrap()]);
        assert!(public_url(&closed).is_none());
        assert!(same_secret("abc", "abc") && !same_secret("abc", "abd") && !same_secret("abc", ""));
    }
}

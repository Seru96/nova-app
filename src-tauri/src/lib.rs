//! Nova: Nodo Cerebro en Windows y macOS, cliente ligero en iOS.

#[cfg(target_os = "ios")]
mod apple_model;
pub mod chat_template;
pub mod chatgpt;
pub mod client;
pub mod cloud_engines;
pub mod computers;
pub mod device_chat;
pub mod device_cloud;
mod device_downloads;
#[cfg(target_os = "ios")]
mod device_files;
pub mod device_images;
#[cfg(any(target_os = "ios", all(test, feature = "local-llm")))]
mod device_llama;
pub mod device_local;
pub mod downloads;
pub mod engine;
pub mod gguf;
pub mod intent;
#[cfg(all(not(target_os = "ios"), feature = "local-llm"))]
mod kept_context;
pub mod llama_support;
#[cfg(any(target_os = "ios", feature = "local-llm"))]
mod llama_text;
pub mod model_files;
pub mod model_search;
pub mod pairing;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod photos;
pub mod placement;
pub mod protocol;
pub mod secrets;

/// Módulos del Nodo Cerebro. En iOS no se compila ninguno.
macro_rules! desktop_modules {
    ($($name:ident),+ $(,)?) => { $(#[cfg(not(target_os = "ios"))] pub mod $name;)+ };
}

desktop_modules!(
    agent_loop,
    attachments,
    autonomy,
    brain,
    builder,
    chat,
    computer,
    connectors,
    desktop,
    documents,
    email,
    images,
    launcher,
    local_paths,
    local_engine,
    mcp,
    mobile_bridge,
    model_choice,
    model_engine,
    models,
    own_models,
    oauth,
    office,
    overlay,
    page_window,
    pictures,
    previews,
    proactive_watcher,
    projects,
    requested_files,
    server,
    settings,
    shell,
    skills,
    store,
    stream_parser,
    telegram,
    tools,
);

use client::{ClientSink, ConnectionMode, ConnectionState, RemoteClient, CONNECTION_CHANNEL, EVENT_CHANNEL};
use device_chat::{AnswerMode, DeviceChat, DeviceState, Seed};
use device_cloud::{CloudState, DeviceModels, Engine};
use secrets::Secrets;
use serde::Serialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_notification::NotificationExt;

/// Los comandos devuelven los errores como texto para enseñarlos tal cual.
type CommandResult<T> = Result<T, String>;

fn shown(error: impl Into<anyhow::Error>) -> String {
    format!("{:#}", error.into())
}

/// Lleva al WebView lo que llega del Nodo Cerebro y muestra las notificaciones.
struct WebViewSink {
    app: AppHandle,
}

impl WebViewSink {
    fn window_focused(&self) -> bool {
        self.app
            .get_webview_window("main")
            .is_some_and(|window| window.is_visible().unwrap_or(true) && window.is_focused().unwrap_or(false))
    }

    fn notify(&self, event: &Value) {
        let (title, body) = match event["type"].as_str() {
            Some("alert_upserted") if event["alert"]["status"] == "pending" && event["alert"]["error"].is_null() => {
                (event["alert"]["title"].as_str(), event["alert"]["summary"].as_str())
            }
            Some("intervention_requested") => (Some("Nova te necesita"), event["intervention"]["question"].as_str()),
            _ => return,
        };
        if self.window_focused() {
            return;
        }
        let shown =
            self.app.notification().builder().title(title.unwrap_or("Nova")).body(body.unwrap_or_default()).show();
        if let Err(error) = shown {
            tracing::warn!(%error, "no se pudo mostrar la notificación");
        }
    }
}

impl ClientSink for WebViewSink {
    fn event(&self, event: Value) {
        self.notify(&event);
        if let Err(error) = self.app.emit_to("main", EVENT_CHANNEL, event) {
            tracing::warn!(%error, "el WebView no recibe eventos");
        }
    }

    fn connection(&self, state: ConnectionState) {
        if let Err(error) = self.app.emit_to("main", CONNECTION_CHANNEL, state) {
            tracing::warn!(%error, "el WebView no recibe eventos");
        }
    }
}

/// Enlace `nova://` recibido antes de que la interfaz estuviera lista.
#[derive(Default)]
struct PendingLink(Mutex<Option<String>>);

#[derive(Serialize)]
struct AppInfo {
    platform: &'static str,
    /// Este equipo puede ser Nodo Cerebro.
    can_host: bool,
    /// Última dirección remota usada.
    remote_url: Option<String>,
    version: &'static str,
}

#[tauri::command]
fn app_info(client: State<'_, Arc<RemoteClient>>) -> AppInfo {
    AppInfo {
        platform: std::env::consts::OS,
        can_host: cfg!(not(target_os = "ios")),
        remote_url: client.saved_profile().and_then(|p| Some(p.find(p.selected.as_deref()?)?.url.clone())),
        version: env!("CARGO_PKG_VERSION"),
    }
}

#[tauri::command]
fn connection_state(client: State<'_, Arc<RemoteClient>>) -> ConnectionState {
    client.state()
}

#[tauri::command]
async fn connect_local(app: AppHandle, client: State<'_, Arc<RemoteClient>>) -> CommandResult<()> {
    #[cfg(not(target_os = "ios"))]
    return app.state::<desktop::Desktop>().connect(&client).await.map_err(shown);
    #[cfg(target_os = "ios")]
    {
        let _ = (app, client);
        Err("Este dispositivo solo puede conectarse a un Nodo Cerebro remoto.".into())
    }
}

#[tauri::command]
async fn add_computer(
    id: Option<String>,
    app: AppHandle,
    client: State<'_, Arc<RemoteClient>>,
    url: String,
    token: String,
) -> CommandResult<()> {
    client.add(&url, token.trim(), id.as_deref()).await.map_err(shown)?;
    computer_added(&app)
}

/// Lo que sigue a vincular un ordenador, por cualquier vía.
fn computer_added(app: &AppHandle) -> CommandResult<()> {
    app.state::<Arc<DeviceChat>>().use_computer().map_err(shown)?;
    // Sin permiso todo funciona igual, solo que sin avisos del sistema.
    if let Err(error) = app.notification().request_permission() {
        tracing::warn!(%error, "no se pudo pedir permiso para notificar");
    }
    Ok(())
}

/// Vincula el ordenador de un enlace `nova://pair`, abierto desde la cámara del sistema.
#[tauri::command]
async fn pair_computer(app: AppHandle, client: State<'_, Arc<RemoteClient>>, link: String) -> CommandResult<()> {
    client.pair(&link).await.map_err(shown)?;
    computer_added(&app)
}

/// Lee el código QR con la cámara. Lo leído no pasa por JavaScript. Devuelve
/// `false` si el usuario la cierra.
#[tauri::command]
async fn scan_computer(app: AppHandle, client: State<'_, Arc<RemoteClient>>) -> CommandResult<bool> {
    #[cfg(target_os = "ios")]
    {
        let scanner = app.state::<tauri_plugin_device_model::DeviceModel<tauri::Wry>>();
        let Some(link) = scanner.scan_code().await? else { return Ok(false) };
        client.pair(&link).await.map_err(shown)?;
        computer_added(&app)?;
        Ok(true)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (app, client);
        Err("El código QR se escanea desde el iPhone o el iPad.".into())
    }
}

#[tauri::command]
fn computers(client: State<'_, Arc<RemoteClient>>) -> CommandResult<computers::Profile> {
    client.profile().map_err(shown)
}

#[tauri::command]
async fn probe_computers(
    client: State<'_, Arc<RemoteClient>>,
    device: State<'_, Arc<DeviceChat>>,
) -> CommandResult<std::collections::HashMap<String, bool>> {
    if device.mode() == AnswerMode::Device {
        return Ok(Default::default());
    }
    client.probe().await.map_err(shown)
}

#[tauri::command]
fn choose_computer(
    client: State<'_, Arc<RemoteClient>>,
    device: State<'_, Arc<DeviceChat>>,
    id: String,
) -> CommandResult<()> {
    client.choose(&id).map_err(shown)?;
    device.use_computer().map_err(shown)
}

#[tauri::command]
fn remove_computer(
    client: State<'_, Arc<RemoteClient>>,
    device: State<'_, Arc<DeviceChat>>,
    id: String,
) -> CommandResult<()> {
    client.remove(&id).map_err(shown)?;
    device.detach(&id).map_err(shown)
}

#[tauri::command]
fn wake_connection(client: State<'_, Arc<RemoteClient>>) {
    client.wake();
}

#[tauri::command]
async fn brain_request(
    client: State<'_, Arc<RemoteClient>>,
    method: String,
    path: String,
    body: Option<Value>,
) -> CommandResult<Value> {
    client.request(&method, &path, body).await.map_err(shown)
}

#[tauri::command]
fn screen_shortcut_error(app: AppHandle) -> Option<String> {
    #[cfg(not(target_os = "ios"))]
    {
        desktop::shortcut_error(&app)
    }
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        None
    }
}

#[tauri::command]
async fn brain_send(client: State<'_, Arc<RemoteClient>>, message: Value) -> CommandResult<()> {
    if message["type"] == "send_chat" && message["screen"] == true {
        return client.request("POST", "messages", Some(message)).await.map(|_| ()).map_err(shown);
    }
    client.send(message).map_err(shown)
}

// Conversación con el modelo del propio iPhone o iPad.

#[tauri::command]
async fn device_cloud_state(device: State<'_, Arc<DeviceChat>>) -> CommandResult<CloudState> {
    device.model.state().await.map_err(shown)
}

#[tauri::command]
async fn device_cloud_set_key(device: State<'_, Arc<DeviceChat>>, provider: Engine, key: String) -> CommandResult<()> {
    device.model.set_key(provider, &key).await.map_err(shown)
}

#[tauri::command]
async fn device_cloud_set_model(
    device: State<'_, Arc<DeviceChat>>,
    engine: Engine,
    model: String,
) -> CommandResult<()> {
    if engine == Engine::Local {
        device.model.local().map_err(shown)?.accept(&model).await.map_err(shown)?;
    }
    device.select(engine, Some(model)).map_err(shown)
}

#[tauri::command]
fn device_cloud_choose(device: State<'_, Arc<DeviceChat>>, engine: Engine) -> CommandResult<()> {
    device.select(engine, None).map_err(shown)
}

/// Deja elegir una carpeta o un archivo de la app Archivos.
#[tauri::command]
async fn device_local_pick(device: State<'_, Arc<DeviceChat>>, folder: bool) -> CommandResult<Option<String>> {
    device.model.local().map_err(shown)?.pick(folder).await.map_err(shown)
}

#[tauri::command]
async fn device_local_remove(device: State<'_, Arc<DeviceChat>>, id: String) -> CommandResult<()> {
    device.model.local().map_err(shown)?.remove(&id).await.map_err(shown)
}

#[tauri::command]
async fn device_local_download(device: State<'_, Arc<DeviceChat>>, id: String) -> CommandResult<()> {
    device.model.local().map_err(shown)?.download(&id).await.map_err(shown)
}

#[tauri::command]
fn device_images_install(device: State<'_, Arc<DeviceChat>>) -> CommandResult<()> {
    device.images().and_then(|images| images.install()).map_err(shown)
}

#[tauri::command]
fn device_images_pause(device: State<'_, Arc<DeviceChat>>) -> CommandResult<()> {
    device.images().map(|images| images.pause()).map_err(shown)
}

#[tauri::command]
fn device_images_delete(device: State<'_, Arc<DeviceChat>>) -> CommandResult<()> {
    device.images().and_then(|images| images.delete()).map_err(shown)
}

#[tauri::command]
async fn device_models_search(
    device: State<'_, Arc<DeviceChat>>,
    text: String,
    sort: model_search::Sort,
    range: model_search::Range,
) -> CommandResult<model_search::SearchReply> {
    device.model.local().map_err(shown)?.search(&text, sort, range).await.map_err(shown)
}

#[tauri::command]
async fn device_models_details(
    device: State<'_, Arc<DeviceChat>>,
    repo: String,
) -> CommandResult<model_search::Details> {
    device.model.local().map_err(shown)?.details(&repo).await.map_err(shown)
}

#[tauri::command]
async fn device_models_install(device: State<'_, Arc<DeviceChat>>, repo: String, variant: String) -> CommandResult<()> {
    device.model.local().map_err(shown)?.install(&repo, &variant, device.on_event()).await.map_err(shown)
}

#[tauri::command]
async fn device_models_resume(device: State<'_, Arc<DeviceChat>>, id: String) -> CommandResult<()> {
    device.model.local().map_err(shown)?.resume(&id, device.on_event()).await.map_err(shown)
}

#[tauri::command]
fn device_models_pause(device: State<'_, Arc<DeviceChat>>, id: String) -> CommandResult<()> {
    device.model.local().map_err(shown)?.pause(&id);
    Ok(())
}

/// Borra un modelo descargado por Nova. Los del usuario no se tocan.
#[tauri::command]
async fn device_models_delete(device: State<'_, Arc<DeviceChat>>, id: String) -> CommandResult<()> {
    device.model.local().map_err(shown)?.delete(&id).await.map_err(shown)
}

#[tauri::command]
async fn chatgpt_login(app: AppHandle, device: State<'_, Arc<DeviceChat>>) -> CommandResult<()> {
    #[cfg(target_os = "ios")]
    {
        let bridge = app.state::<tauri_plugin_device_model::DeviceModel<tauri::Wry>>();
        let chat = device.model.chatgpt.clone();
        let cancel = chat.clone();
        let browser = bridge.inner();
        let result = chat
            .login(|url| async move {
                browser
                    .open_login(url, move || cancel.cancel())
                    .await
                    .map_err(|_| anyhow::anyhow!("No se pudo abrir el inicio de sesión."))
            })
            .await;
        let _ = bridge.close_login().await;
        result.map_err(shown)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (app, device);
        Err("Inicia sesión desde tu iPhone o iPad.".into())
    }
}

#[tauri::command]
fn chatgpt_cancel_login(device: State<'_, Arc<DeviceChat>>) {
    device.model.chatgpt.cancel();
}

#[tauri::command]
async fn chatgpt_logout(device: State<'_, Arc<DeviceChat>>) -> CommandResult<()> {
    device.model.chatgpt.logout().await.map_err(shown)
}

#[tauri::command]
async fn chatgpt_models(device: State<'_, Arc<DeviceChat>>) -> CommandResult<Vec<chatgpt::Model>> {
    device.model.chatgpt.models().await.map_err(shown)
}

#[tauri::command]
async fn device_state(device: State<'_, Arc<DeviceChat>>) -> CommandResult<DeviceState> {
    device.describe().await.map_err(shown)
}

#[tauri::command]
async fn set_answer_mode(
    app: AppHandle,
    client: State<'_, Arc<RemoteClient>>,
    device: State<'_, Arc<DeviceChat>>,
    mode: AnswerMode,
) -> CommandResult<()> {
    let before = device.mode();
    device.set_mode(mode).map_err(shown)?;
    if mode == AnswerMode::Device {
        client.pause();
    } else if before == AnswerMode::Device {
        resume_connection(app).await;
    }
    Ok(())
}

#[tauri::command]
async fn device_send(
    client: State<'_, Arc<RemoteClient>>,
    device: State<'_, Arc<DeviceChat>>,
    conversation_id: Option<String>,
    seed: Option<Seed>,
    text: String,
) -> CommandResult<String> {
    device.send(client.profile().map_err(shown)?.selected, conversation_id, seed, &text).await.map_err(shown)
}

#[tauri::command]
fn device_conversation(device: State<'_, Arc<DeviceChat>>, id: String) -> CommandResult<Value> {
    device.conversation(&id).map_err(shown)
}

#[tauri::command]
fn device_cancel(device: State<'_, Arc<DeviceChat>>) {
    device.cancel();
}

#[tauri::command]
fn device_delete(device: State<'_, Arc<DeviceChat>>, id: String) -> CommandResult<()> {
    device.delete(&id).map_err(shown)
}

/// Pasa al ordenador lo hablado aquí. Sin `id`, todo lo que no sea privado.
#[tauri::command]
async fn device_sync(
    client: State<'_, Arc<RemoteClient>>,
    device: State<'_, Arc<DeviceChat>>,
    id: Option<String>,
) -> CommandResult<()> {
    let client = Arc::clone(&client);
    let computer = client.connected_id().map_err(shown)?;
    let profile = client.profile().map_err(shown)?;
    let post = |path: String, body: Value| {
        let target = computer.clone();
        let client = Arc::clone(&client);
        async move { client.request_to(&target, "POST", &path, Some(body)).await }
    };
    device.sync(id.as_deref(), &computer, &profile.computers, post).await.map_err(|error| {
        let error = shown(error);
        if error.contains("No existe esa ruta") {
            "Tu ordenador tiene una Nova anterior y no puede recibir lo hablado en este dispositivo. Actualízala allí."
                .into()
        } else {
            error
        }
    })
}

#[tauri::command]
fn take_link(link: State<'_, PendingLink>) -> Option<String> {
    link.0.lock().unwrap().take()
}

/// Datos para vincular un móvil. Solo los conoce la ventana de este equipo.
#[derive(Serialize)]
struct PairingInfo {
    token: String,
    urls: Vec<String>,
    tailscale: bool,
    autostart: bool,
}

#[tauri::command]
fn pairing_info(app: AppHandle) -> CommandResult<PairingInfo> {
    #[cfg(not(target_os = "ios"))]
    {
        use tauri_plugin_autostart::ManagerExt;
        let server = &app.state::<desktop::Desktop>().server;
        Ok(PairingInfo {
            token: server.token(),
            urls: server
                .addresses()
                .into_iter()
                .filter(|address| !address.ip().is_loopback())
                .map(|address| format!("http://{address}"))
                .collect(),
            tailscale: server::tailscale_address().is_some(),
            autostart: app.autolaunch().is_enabled().unwrap_or(false),
        })
    }
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        Err("Los datos de vinculación están en el Nodo Cerebro.".into())
    }
}

/// Un código QR nuevo para vincular un móvil. El anterior deja de valer.
#[cfg(not(target_os = "ios"))]
#[tauri::command]
async fn start_pairing(desktop: State<'_, desktop::Desktop>) -> CommandResult<pairing::QrImage> {
    let invitation = desktop.server.invite().await.map_err(shown)?;
    pairing::qr_image(&invitation.link()).map_err(shown)
}

#[cfg(not(target_os = "ios"))]
#[tauri::command]
fn pairing_status(desktop: State<'_, desktop::Desktop>) -> pairing::PairingStatus {
    desktop.server.pairing.status()
}

#[cfg(not(target_os = "ios"))]
#[tauri::command]
fn stop_pairing(desktop: State<'_, desktop::Desktop>) {
    desktop.server.pairing.cancel();
}

#[tauri::command]
async fn rotate_token(app: AppHandle, client: State<'_, Arc<RemoteClient>>) -> CommandResult<()> {
    #[cfg(not(target_os = "ios"))]
    {
        let desktop = app.state::<desktop::Desktop>();
        desktop.server.rotate_token().map_err(shown)?;
        // La propia ventana usaba el token anterior.
        if matches!(client.saved_profile(), Some(profile) if profile.mode == ConnectionMode::Local) {
            desktop.connect(&client).await.map_err(shown)?;
        }
        Ok(())
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (app, client);
        Err("El token se cambia en el Nodo Cerebro.".into())
    }
}

#[tauri::command]
fn set_autostart(app: AppHandle, enabled: bool) -> CommandResult<()> {
    #[cfg(not(target_os = "ios"))]
    {
        use tauri_plugin_autostart::ManagerExt;
        let manager = app.autolaunch();
        let changed = if enabled { manager.enable() } else { manager.disable() };
        changed.map_err(shown)
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (app, enabled);
        Err("No disponible en este dispositivo.".into())
    }
}

/// Tema de lo que dibuja el sistema: título, menús, barra de estado y teclado.
/// Sin tema, sigue al del sistema.
#[tauri::command]
fn set_theme(app: AppHandle, theme: Option<tauri::Theme>) -> CommandResult<()> {
    #[cfg(not(target_os = "ios"))]
    {
        app.set_theme(theme);
        Ok(())
    }
    // En iOS, `App::set_theme` no hace nada.
    #[cfg(target_os = "ios")]
    {
        let Some(window) = app.get_webview_window("main") else { return Ok(()) };
        window
            .with_webview(move |webview| {
                use objc2_ui_kit::{UIUserInterfaceStyle, UIView};
                let style = match theme {
                    Some(tauri::Theme::Light) => UIUserInterfaceStyle::Light,
                    Some(tauri::Theme::Dark) => UIUserInterfaceStyle::Dark,
                    _ => UIUserInterfaceStyle::Unspecified,
                };
                // SAFETY: es el WKWebView de la ventana, vivo mientras dura esta
                // llamada, que Tauri hace en el hilo principal.
                let view = unsafe { &*webview.inner().cast::<UIView>() };
                match view.window() {
                    Some(window) => window.setOverrideUserInterfaceStyle(style),
                    None => view.setOverrideUserInterfaceStyle(style),
                }
            })
            .map_err(shown)
    }
}

/// Páginas generadas que se están enseñando. Se sirven en un origen aparte
/// porque un marco incrustado heredaría la CSP de Nova y no ejecutaría sus scripts.
#[derive(Default)]
struct Previews(Mutex<VecDeque<(String, String)>>);

const MAX_PREVIEWS: usize = 4;
/// La página puede ejecutar código, pero no usar la red ni tocar Nova.
const PREVIEW_POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
     img-src data: blob:; font-src data:; media-src data: blob:; sandbox allow-scripts";

/// Prepara una página para verla y devuelve su identificador.
#[tauri::command]
fn preview_page(previews: State<'_, Previews>, html: String) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    let mut pages = previews.0.lock().unwrap();
    pages.push_back((id.clone(), html));
    if pages.len() > MAX_PREVIEWS {
        pages.pop_front();
    }
    id
}

/// Los archivos de una app mientras Nova la prueba, solo para esa ventana.
#[cfg(not(target_os = "ios"))]
fn serve_test_page(path: &str) -> tauri::http::Response<Vec<u8>> {
    let page = builder::page::serve(path);
    let status = if page.is_some() { 200 } else { 404 };
    let (kind, body) = page.unwrap_or(("text/plain", Vec::new()));
    tauri::http::Response::builder()
        .status(status)
        .header("content-type", kind)
        .header("content-security-policy", builder::page::POLICY)
        .header("cache-control", "no-store")
        .body(body)
        .expect("respuesta fija")
}

/// Las órdenes de Nova son solo para su ventana: las de prueba llevan código recién escrito.
fn only_main(
    handler: impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static,
) -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    move |invoke| {
        if invoke.message.webview_ref().label() != "main" {
            invoke.resolver.reject("No permitido.");
            return true;
        }
        handler(invoke)
    }
}

fn serve_preview(app: &AppHandle, path: &str) -> tauri::http::Response<Vec<u8>> {
    let id = path.trim_start_matches('/');
    let pages = app.state::<Previews>();
    let page = pages.0.lock().unwrap().iter().find(|(known, _)| known == id).map(|(_, html)| html.clone());
    tauri::http::Response::builder()
        .status(if page.is_some() { 200 } else { 404 })
        .header("content-type", "text/html; charset=utf-8")
        .header("content-security-policy", PREVIEW_POLICY)
        .body(page.unwrap_or_default().into_bytes())
        .expect("respuesta fija")
}

/// Abre un enlace del chat fuera de Nova.
#[tauri::command]
fn open_external(app: AppHandle, url: String) -> CommandResult<()> {
    use tauri_plugin_opener::OpenerExt;
    if !is_external(&url) {
        return Err("Nova no abre este tipo de enlace.".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(shown)
}

fn is_external(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https" | "mailto"))
}

/// macOS no aplica a una app abierta los permisos que se le acaban de dar.
#[tauri::command]
fn reopen_app(app: AppHandle) -> CommandResult<()> {
    #[cfg(not(target_os = "ios"))]
    return desktop::reopen(&app).map_err(shown);
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        Err("Este dispositivo no puede reabrir Nova.".into())
    }
}

/// Deja elegir archivos o carpetas de este equipo y devuelve sus rutas.
#[tauri::command]
async fn pick_paths(app: AppHandle, folders: bool, models: Option<bool>) -> CommandResult<Vec<String>> {
    #[cfg(not(target_os = "ios"))]
    {
        use tauri_plugin_dialog::DialogExt;
        let (send, chosen) = tokio::sync::oneshot::channel();
        let answer = move |paths: Option<Vec<tauri_plugin_dialog::FilePath>>| {
            // Si la ventana ya no espera, no hay a quién dárselas.
            let _ = send.send(paths.unwrap_or_default());
        };
        let mut dialog = app.dialog().file();
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        if models == Some(true) {
            dialog.set_title("Elige un modelo").add_filter("Modelos GGUF", &["gguf"]).pick_files(answer);
        } else if folders {
            dialog.set_title("Elige las carpetas para Nova").pick_folders(answer);
        } else {
            dialog.set_title("Elige los archivos para Nova").pick_files(answer);
        }
        let paths = chosen.await.map_err(shown)?;
        paths.into_iter().map(|path| Ok(path.into_path().map_err(shown)?.display().to_string())).collect()
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (app, folders, models);
        Err("Los archivos se eligen en el Nodo Cerebro.".into())
    }
}

/// Guarda un artefacto en Descargas o, en iOS, en la carpeta de Nova de la app Archivos.
#[tauri::command]
fn save_artifact(app: AppHandle, name: String, content: String) -> CommandResult<String> {
    save_download(&app, &name, &artifact_bytes(&content).map_err(shown)?)
}

/// Los bytes de un documento, para enseñarlo dentro de Nova.
#[tauri::command]
async fn read_document(
    client: State<'_, Arc<RemoteClient>>,
    id: String,
    format: Option<String>,
) -> CommandResult<tauri::ipc::Response> {
    let query = format.map(|format| format!("?format={format}")).unwrap_or_default();
    client.download(&format!("artifacts/{id}/file{query}")).await.map(tauri::ipc::Response::new).map_err(shown)
}

/// Hay un Word abierto para editar: cerrar la ventana pregunta antes.
pub static EDITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[tauri::command]
fn set_editing(editing: bool) {
    EDITING.store(editing, std::sync::atomic::Ordering::Relaxed);
}

/// Descarga un documento del Nodo Cerebro. Con `format`, convertido antes a Word, PDF o Excel.
#[tauri::command]
async fn save_document(
    app: AppHandle,
    client: State<'_, Arc<RemoteClient>>,
    id: String,
    format: Option<String>,
    name: String,
) -> CommandResult<String> {
    let query = format.map(|format| format!("?format={format}")).unwrap_or_default();
    let bytes = client.download(&format!("artifacts/{id}/file{query}")).await.map_err(shown)?;
    save_download(&app, &name, &bytes)
}

/// Añade a la app Fotos una imagen creada aquí o en el Nodo Cerebro.
#[tauri::command]
async fn save_photo(
    client: State<'_, Arc<RemoteClient>>,
    device: State<'_, Arc<DeviceChat>>,
    id: String,
    name: String,
) -> CommandResult<()> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let bytes = match device.picture(&id).map_err(shown)? {
            Some(bytes) => bytes,
            None => client.download(&format!("artifacts/{id}/file")).await.map_err(shown)?,
        };
        // Puede quedarse esperando a que se conteste al permiso.
        tokio::task::spawn_blocking(move || photos::save(&name, &bytes)).await.map_err(shown)?.map_err(shown)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = (client, device, id, name);
        Err("Este dispositivo no tiene la app Fotos.".into())
    }
}

fn save_download(app: &AppHandle, name: &str, bytes: &[u8]) -> CommandResult<String> {
    #[cfg(target_os = "ios")]
    let folder = app.path().document_dir();
    #[cfg(not(target_os = "ios"))]
    let folder = app.path().download_dir().or_else(|_| app.path().home_dir().map(|home| home.join("Downloads")));
    let path = write_new(&folder.map_err(shown)?, name, bytes).map_err(shown)?;
    Ok(path.file_name().unwrap_or_default().to_string_lossy().into_owned())
}

/// Las imágenes viajan como dirección `data:`; lo demás es el propio texto.
fn artifact_bytes(content: &str) -> anyhow::Result<Vec<u8>> {
    use base64::Engine;
    match content.strip_prefix("data:image/").and_then(|rest| rest.split_once(";base64,")) {
        Some((_, data)) => Ok(base64::engine::general_purpose::STANDARD.decode(data)?),
        None => Ok(content.as_bytes().to_vec()),
    }
}

/// Nunca pisa un archivo: si el nombre existe, añade un número.
fn write_new(folder: &std::path::Path, name: &str, content: &[u8]) -> anyhow::Result<std::path::PathBuf> {
    let name: String = name
        .chars()
        .map(|character| if character.is_control() || r#"\/:*?"<>|"#.contains(character) { '-' } else { character })
        .take(120)
        .collect();
    let name = std::path::Path::new(name.trim().trim_matches('.'));
    let stem = name.file_stem().and_then(|stem| stem.to_str()).unwrap_or("nova");
    let extension = name.extension().and_then(|extension| extension.to_str()).unwrap_or("txt");
    write_numbered(folder, stem, extension, content, 0)
}

fn write_numbered(
    folder: &std::path::Path,
    stem: &str,
    extension: &str,
    content: &[u8],
    first: usize,
) -> anyhow::Result<std::path::PathBuf> {
    use std::io::Write;
    std::fs::create_dir_all(folder)?;
    for number in first..1000 {
        let suffix = if number == 0 { String::new() } else { format!(" ({number})") };
        let path = folder.join(format!("{stem}{suffix}.{extension}"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(content)?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::bail!("Hay demasiados archivos con ese nombre.")
}

fn open_link(app: &AppHandle, link: &str) {
    if !link.starts_with("nova://") {
        return;
    }
    *app.state::<PendingLink>().0.lock().unwrap() = Some(link.into());
    #[cfg(not(target_os = "ios"))]
    desktop::show_window(app);
    if let Err(error) = app.emit_to("main", "nova-link", ()) {
        tracing::warn!(%error, "no se pudo abrir el enlace");
    }
}

/// Vuelve a la última conexión sin molestar.
async fn resume_connection(app: AppHandle) {
    let client = Arc::clone(&app.state::<Arc<RemoteClient>>());
    let Some(profile) = client.saved_profile() else { return };
    let resumed = match (profile.mode, profile.selected) {
        (ConnectionMode::Remote, Some(id)) => client.choose(&id),
        #[cfg(not(target_os = "ios"))]
        (ConnectionMode::Local, _) => app.state::<desktop::Desktop>().connect(&client).await,
        _ => Ok(()),
    };
    if let Err(error) = resumed {
        tracing::warn!(%error, "no se pudo recuperar la conexión");
    }
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let data_dir = app.path().app_data_dir()?;
    std::fs::create_dir_all(&data_dir)?;
    let secrets = Arc::new(Secrets::system());
    let sink = Arc::new(WebViewSink { app: handle.clone() });
    #[cfg(target_os = "ios")]
    let model = Arc::new(apple_model::AppleModel(handle.clone()));
    #[cfg(not(target_os = "ios"))]
    let model = Arc::new(device_chat::NoModel);
    let models = DeviceModels::new(model, secrets.clone())?;
    #[cfg(target_os = "ios")]
    let (models, images) = {
        let (local, painter) = device_files::open(&handle, &data_dir)?;
        let folder = data_dir.join("device-image-model");
        let images = device_images::DeviceImages::new(folder, local.clone(), painter, sink.clone())?;
        (models.with_local(local), images)
    };
    let device = DeviceChat::with_models(models, sink.clone(), data_dir.join("device-chats.json"))?;
    #[cfg(target_os = "ios")]
    let device = device.with_images(images);
    let device = Arc::new(device);
    let alone = device.mode() == AnswerMode::Device;
    app.manage(device);
    app.manage(Arc::new(RemoteClient::new(Arc::clone(&secrets), data_dir.join("connection.json"), sink)?));
    app.manage(PendingLink::default());

    #[cfg(not(target_os = "ios"))]
    {
        app.manage(desktop::start(&handle, secrets)?);
        desktop::build_tray(&handle)?;
        // Arrancada con el sistema, se queda en la bandeja.
        if std::env::args().any(|argument| argument == "--hidden") {
            if let Some(window) = app.get_webview_window("main") {
                window.hide()?;
            }
        }
        // El instalador registra `nova://`; en desarrollo no hay instalador.
        #[cfg(all(debug_assertions, not(target_os = "macos")))]
        if let Err(error) = app.deep_link().register_all() {
            tracing::warn!(%error, "no se pudo registrar nova://");
        }
    }

    if let Some(link) = app.deep_link().get_current()?.and_then(|links| links.into_iter().next()) {
        open_link(&handle, link.as_str());
    }
    let opener = handle.clone();
    app.deep_link().on_open_url(move |event| {
        if let Some(link) = event.urls().first() {
            open_link(&opener, link.as_str());
        }
    });
    // En «Solo este dispositivo» no se busca el ordenador.
    if !alone {
        tauri::async_runtime::spawn(resume_connection(handle));
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,nova_lib=info")),
        )
        .init();

    let builder = tauri::Builder::default();
    #[cfg(not(target_os = "ios"))]
    let builder = builder
        // Tiene que ser el primero: una segunda copia solo enseña la primera.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| desktop::show_window(app)))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol(builder::page::SCHEME, |_, request| serve_test_page(request.uri().path()))
        .on_window_event(desktop::on_window_event);

    #[cfg(target_os = "ios")]
    let builder = builder.plugin(tauri_plugin_device_model::init());

    let app = builder
        .manage(Previews::default())
        .register_uri_scheme_protocol("artifact", |context, request| {
            serve_preview(context.app_handle(), request.uri().path())
        })
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(only_main(tauri::generate_handler![
            app_info,
            connection_state,
            connect_local,
            computers,
            add_computer,
            choose_computer,
            remove_computer,
            probe_computers,
            wake_connection,
            brain_request,
            brain_send,
            screen_shortcut_error,
            device_state,
            device_cloud_state,
            device_cloud_set_key,
            device_cloud_set_model,
            device_cloud_choose,
            device_local_pick,
            device_local_remove,
            device_local_download,
            device_images_install,
            device_images_pause,
            device_images_delete,
            device_models_search,
            device_models_details,
            device_models_install,
            device_models_resume,
            device_models_pause,
            device_models_delete,
            chatgpt_login,
            chatgpt_cancel_login,
            chatgpt_logout,
            chatgpt_models,
            set_answer_mode,
            device_send,
            device_conversation,
            device_cancel,
            device_delete,
            device_sync,
            take_link,
            pairing_info,
            pair_computer,
            scan_computer,
            #[cfg(not(target_os = "ios"))]
            start_pairing,
            #[cfg(not(target_os = "ios"))]
            pairing_status,
            #[cfg(not(target_os = "ios"))]
            stop_pairing,
            rotate_token,
            set_autostart,
            set_theme,
            open_external,
            pick_paths,
            reopen_app,
            preview_page,
            save_artifact,
            read_document,
            set_editing,
            save_document,
            save_photo,
        ]))
        .setup(setup)
        .build(tauri::generate_context!())
        .expect("Nova no ha podido arrancar");

    app.run(|_app, _event| {
        #[cfg(not(target_os = "ios"))]
        if let tauri::RunEvent::Exit = _event {
            desktop::on_exit(_app);
        }
        // En macOS, pulsar el icono del Dock vuelve a enseñar la ventana.
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen { .. } = _event {
            desktop::show_window(_app);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_and_mail_links_leave_the_app() {
        assert!(is_external("https://example.com/a?b=c"));
        assert!(is_external("mailto:ana@example.com"));
        for url in ["file:///etc/passwd", "javascript:alert(1)", "nova://alert/1", "ms-settings:", "C:\\Windows"] {
            assert!(!is_external(url), "{url}");
        }
    }

    #[test]
    fn pictures_are_saved_as_pictures() {
        assert_eq!(artifact_bytes("data:image/png;base64,aG9sYQ==").unwrap(), b"hola");
        assert_eq!(artifact_bytes("data: 3 de mayo").unwrap(), b"data: 3 de mayo");
    }

    #[test]
    fn saved_files_stay_in_their_folder_and_never_overwrite() {
        let folder = std::env::temp_dir().join(format!("nova-save-{}", uuid::Uuid::new_v4()));
        let first = write_new(&folder, "../../informe.md", b"uno").unwrap();
        let second = write_new(&folder, "../../informe.md", b"dos").unwrap();
        assert_eq!(first.parent(), Some(folder.as_path()));
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"uno");
        std::fs::remove_dir_all(folder).unwrap();
    }
}

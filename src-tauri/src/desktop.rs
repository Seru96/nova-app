//! Lo que solo existe en Windows y macOS: arranque del Nodo Cerebro, bandeja
//! del sistema y vida en segundo plano.

use crate::brain::{Brain, BrainParts};
use crate::client::{ConnectionMode, RemoteClient};
use crate::computer::capture::Screen;
use crate::computer::input::{MainThread, SystemInput};
use crate::computer::{ComputerControl, NoOverlay, Overlay};
use crate::launcher::SystemLauncher;
use crate::local_engine::LocalEngine;
use crate::mobile_bridge::Bridge;
use crate::models::Models;
use crate::overlay::TauriOverlay;
use crate::protocol::ServerEvent;
use crate::secrets::Secrets;
use crate::server::Server;
use crate::settings::Settings;
use crate::store::Store;
#[cfg(not(target_os = "macos"))]
use anyhow::Context;
use anyhow::Result;
use std::sync::{Arc, OnceLock, RwLock, Weak};
use std::time::Duration;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use tokio_util::sync::CancellationToken;

mod shortcut;
pub use shortcut::shortcut_error;

pub struct Desktop {
    pub server: Arc<Server>,
    stop: CancellationToken,
}

fn main_thread(app: &AppHandle) -> MainThread {
    if cfg!(target_os = "macos") {
        let app = app.clone();
        Box::new(move |work| Ok(app.run_on_main_thread(work)?))
    } else {
        Box::new(|work| {
            work();
            Ok(())
        })
    }
}

/// Crea el Nodo Cerebro y deja en marcha servidor, vigilante y avisos.
pub fn start(app: &AppHandle, secrets: Arc<Secrets>) -> Result<Desktop> {
    let data_dir = app.path().app_data_dir()?;
    let settings = Settings::load(&data_dir.join("settings.json"))?;
    let settings = Arc::new(RwLock::new(settings));

    // El motor avisa de su estado al nodo, que todavía no existe.
    let slot: Arc<OnceLock<Weak<Brain>>> = Arc::default();
    let listener = Arc::clone(&slot);
    let local = LocalEngine::start(
        Arc::clone(&settings),
        Arc::new(move || {
            if let Some(brain) = listener.get().and_then(Weak::upgrade) {
                brain.emit(ServerEvent::EngineStatus { status: brain.engine_status() });
            }
        }),
    )?;
    let overlay: Arc<dyn Overlay> =
        if cfg!(not(target_os = "linux")) { Arc::new(TauriOverlay::new(app.clone())) } else { Arc::new(NoOverlay) };
    let brain = Brain::new(BrainParts {
        store: Store::open(&data_dir.join("nova.db"))?,
        settings,
        secrets,
        local: Arc::new(local),
        computer: ComputerControl::new(Arc::new(Screen), Arc::new(SystemInput::new(main_thread(app))), overlay)
            .desktop(app.clone()),
        launcher: Arc::new(SystemLauncher),
        pages: Arc::new(crate::page_window::WindowPages::new(app.clone())),
        data_dir,
    })?;
    // Solo se rellena aquí, así que no puede estar ocupado.
    let _ = slot.set(Arc::downgrade(&brain));

    let bridge = Bridge::new(Arc::clone(&brain));
    let server = Server::new(Arc::clone(&brain), Arc::clone(&bridge), Models::new(Arc::clone(&brain)))?;
    let stop = CancellationToken::new();
    tauri::async_runtime::spawn(Arc::clone(&server).run(stop.clone()));
    tauri::async_runtime::spawn(bridge.run(stop.clone()));
    tauri::async_runtime::spawn(crate::proactive_watcher::run(brain, stop.clone()));
    Ok(Desktop { server, stop })
}

impl Desktop {
    /// Conecta la ventana con el nodo de este mismo equipo.
    pub async fn connect(&self, client: &Arc<RemoteClient>) -> Result<()> {
        let address = self.server.wait_ready().await?;
        client.connect(ConnectionMode::Local, &format!("http://{address}"), &self.server.token()).await
    }

    async fn shut_down(&self) {
        self.server.brain.images.shutdown();
        self.server.brain.cancel_all();
        self.server.brain.mcp.stop_all().await;
        self.server.brain.engines.unload_local().await;
        self.stop.cancel();
    }
}

/// Último paso de cualquier salida. En macOS, ⌘Q o cerrar la sesión no pasan por
/// `quit`, y llama.cpp aborta el proceso si termina con un modelo en la GPU.
pub fn on_exit(app: &AppHandle) {
    let Some(desktop) = app.try_state::<Desktop>() else { return };
    let finished = tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), desktop.shut_down()).await
    });
    if finished.is_err() {
        tracing::warn!("Nova se cierra sin haber podido parar todo");
    }
}

pub fn show_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else { return };
    for outcome in [window.unminimize(), window.show(), window.set_focus()] {
        if let Err(error) = outcome {
            tracing::warn!(%error, "no se pudo mostrar la ventana");
        }
    }
}

/// Cierra de verdad: la X de la ventana solo la esconde.
fn quit(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        app.state::<Desktop>().shut_down().await;
        app.exit(0);
    });
}

/// Cierra Nova y la vuelve a abrir. En macOS la abre el sistema, no este proceso:
/// si fuera hija suya, los permisos se los atribuiría a la que se está cerrando.
pub fn reopen(app: &AppHandle) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let program = std::env::current_exe()?;
        if let Some(bundle) = program.ancestors().find(|folder| folder.extension().is_some_and(|kind| kind == "app")) {
            std::process::Command::new("/bin/sh")
                .args(["-c", "while /bin/kill -0 \"$1\" 2>/dev/null; do /bin/sleep 0.2; done; exec /usr/bin/open \"$2\"", "sh"])
                .arg(std::process::id().to_string())
                .arg(bundle)
                .spawn()?;
            quit(app);
            return Ok(());
        }
    }
    app.request_restart();
    Ok(())
}

pub fn build_tray(app: &AppHandle) -> Result<()> {
    let brain = Arc::clone(&app.state::<Desktop>().server.brain);
    let open = MenuItem::with_id(app, "open", "Abrir Nova", true, None::<&str>)?;
    let screen = MenuItem::with_id(app, "screen", "Pedir algo en la pantalla", true, None::<&str>)?;
    let watch =
        CheckMenuItem::with_id(app, "watch", "Vigilar el correo", true, brain.settings().watcher.enabled, None::<&str>)?;
    let halt = MenuItem::with_id(app, "halt", "Parar todo lo que esté en marcha", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, "quit", "Salir de Nova", true, None::<&str>)?;
    let line = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &screen, &watch, &halt, &line, &exit])?;

    let tray = TrayIconBuilder::with_id("nova");
    // En la barra de menús de macOS va una silueta que el sistema tiñe de claro u oscuro.
    #[cfg(target_os = "macos")]
    let tray = tray.icon_templated(tauri::include_image!("icons/tray-macos.png"));
    #[cfg(not(target_os = "macos"))]
    let tray = tray.icon(app.default_window_icon().context("falta el icono de la app")?.clone());

    tray
        .tooltip("Nova")
        .menu(&menu)
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| {
            let brain = &app.state::<Desktop>().server.brain;
            match event.id.as_ref() {
                "open" => show_window(app),
                "screen" => shortcut::open(app, true),
                "watch" => {
                    let mut settings = brain.settings();
                    settings.watcher.enabled = !settings.watcher.enabled;
                    if let Err(error) = brain.save_settings(settings) {
                        tracing::error!(%error, "no se pudo cambiar la vigilancia");
                    }
                }
                "halt" => brain.cancel_all(),
                "quit" => quit(app),
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button_state: MouseButtonState::Down, .. } = &event {
                tray.app_handle().state::<Desktop>().server.brain.computer.tray_pressed();
            }
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                if !cfg!(target_os = "macos") {
                    show_window(tray.app_handle());
                }
            }
        })
        .build(app)?;

    // La marca del menú sigue a los ajustes, se cambien donde se cambien.
    let mut config = brain.config_version.subscribe();
    let app = app.clone();
    shortcut::configure(&app, &brain);
    tauri::async_runtime::spawn(async move {
        while config.changed().await.is_ok() {
            shortcut::configure(&app, &brain);
            if let Err(error) = watch.set_checked(brain.settings().watcher.enabled) {
                tracing::warn!(%error, "no se pudo actualizar el menú");
            }
        }
    });
    Ok(())
}

pub fn on_window_event(window: &tauri::Window, event: &WindowEvent) {
    if window.label() != "main" {
        return;
    }
    if let WindowEvent::CloseRequested { api, .. } = event {
        // Nova sigue trabajando desde la bandeja.
        api.prevent_close();
        let editing = crate::EDITING.load(std::sync::atomic::Ordering::Relaxed);
        let done = if editing { window.emit("nova-close", ()) } else { window.hide() };
        if let Err(error) = done {
            tracing::warn!(%error, "no se pudo esconder la ventana");
        }
    }
}

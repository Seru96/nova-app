//! Indicador en pantalla: una ventana transparente que deja pasar los clics y
//! pinta la flecha de Nova.

use crate::computer::capture::Area;
use crate::computer::pointer::{Cue, Overlay};
use anyhow::Result;
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewUrl};
use tauri::{WebviewWindow, WebviewWindowBuilder};

const LABEL: &str = "overlay";
const EVENT: &str = "nova-overlay";

pub struct TauriOverlay {
    app: AppHandle,
}

impl TauriOverlay {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }

    fn window(&self, first: Option<&Cue>) -> Result<WebviewWindow> {
        if let Some(window) = self.app.get_webview_window(LABEL) {
            return Ok(window);
        }
        // La página puede tardar más en cargar que en llegar el primer evento.
        let script = format!("window.__NOVA_CUE__ = {};", serde_json::to_string(&first)?);
        let window = WebviewWindowBuilder::new(&self.app, LABEL, WebviewUrl::App("overlay.html".into()))
            .title("Nova")
            .transparent(true)
            .decorations(false)
            .shadow(false)
            .resizable(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .visible_on_all_workspaces(true)
            .focused(false)
            .focusable(false)
            .content_protected(true)
            .visible(false)
            .initialization_script(script)
            .build()?;
        window.set_ignore_cursor_events(true)?;
        Ok(window)
    }

    fn try_show(&self, area: Area, cue: &Cue) -> Result<()> {
        let window = self.window(Some(cue))?;
        // macOS mide las pantallas en puntos y los demás sistemas en píxeles.
        if cfg!(target_os = "macos") {
            window.set_position(LogicalPosition::new(area.x, area.y))?;
            window.set_size(LogicalSize::new(area.width, area.height))?;
        } else {
            window.set_position(PhysicalPosition::new(area.x, area.y))?;
            window.set_size(PhysicalSize::new(area.width, area.height))?;
        }
        window.show()?;
        self.app.emit_to(LABEL, EVENT, cue)?;
        Ok(())
    }
}

// La flecha es una ayuda: si falla, el agente sigue.
impl Overlay for TauriOverlay {
    fn prepare(&self) {
        if let Err(error) = self.window(None) {
            tracing::warn!(%error, "no se pudo preparar el indicador");
        }
    }

    fn show(&self, area: Area, cue: Cue) {
        if let Err(error) = self.try_show(area, &cue) {
            tracing::warn!(%error, "no se pudo mostrar el indicador");
        }
    }

    fn play(&self, cue: Cue) {
        if let Err(error) = self.app.emit_to(LABEL, EVENT, cue) {
            tracing::warn!(%error, "no se pudo actualizar el indicador");
        }
    }

    fn close(&self) {
        if let Some(window) = self.app.get_webview_window(LABEL) {
            if let Err(error) = window.destroy() {
                tracing::warn!(%error, "no se pudo cerrar el indicador");
            }
        }
    }
}

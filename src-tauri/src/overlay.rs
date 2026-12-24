//! Indicador en pantalla: una ventana transparente que deja pasar los clics y
//! señala dónde va a actuar el agente.

use crate::computer::capture::Area;
use crate::computer::Overlay;
use anyhow::Result;
use serde::Serialize;
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize, WebviewUrl};
use tauri::{WebviewWindow, WebviewWindowBuilder};

const LABEL: &str = "overlay";
const EVENT: &str = "nova-overlay";

#[derive(Debug, Clone, Serialize)]
struct Mark {
    point: Option<(i32, i32)>,
    label: String,
    dry_run: bool,
}

pub struct TauriOverlay {
    app: AppHandle,
}

impl TauriOverlay {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }

    fn window(&self, mark: &Mark) -> Result<WebviewWindow> {
        if let Some(window) = self.app.get_webview_window(LABEL) {
            return Ok(window);
        }
        // La página puede tardar más en cargar que en llegar el primer evento.
        let script = format!("window.__NOVA_MARK__ = {};", serde_json::to_string(mark)?);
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

    fn try_show(&self, area: Area, mark: &Mark) -> Result<()> {
        let window = self.window(mark)?;
        // macOS mide las pantallas en puntos y los demás sistemas en píxeles.
        if cfg!(target_os = "macos") {
            window.set_position(LogicalPosition::new(area.x, area.y))?;
            window.set_size(LogicalSize::new(area.width, area.height))?;
        } else {
            window.set_position(PhysicalPosition::new(area.x, area.y))?;
            window.set_size(PhysicalSize::new(area.width, area.height))?;
        }
        window.show()?;
        self.app.emit_to(LABEL, EVENT, mark)?;
        Ok(())
    }
}

impl Overlay for TauriOverlay {
    fn show(&self, area: Area, point: Option<(i32, i32)>, label: &str, dry_run: bool) {
        // El indicador es una ayuda: si falla, el agente sigue.
        if let Err(error) = self.try_show(area, &Mark { point, label: label.into(), dry_run }) {
            tracing::warn!(%error, "no se pudo mostrar el indicador");
        }
    }

    fn clear(&self) {
        if let Err(error) = self.app.emit_to(LABEL, EVENT, None::<Mark>) {
            tracing::warn!(%error, "no se pudo ocultar el indicador");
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

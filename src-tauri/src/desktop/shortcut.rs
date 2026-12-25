use super::*;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

const KEYS: &str = "Ctrl+Shift+Space";
const BUSY: &str = "No he podido registrar el atajo de pantalla. Puede que lo use otro programa.";

pub(super) fn open(app: &AppHandle, tray: bool) {
    if !crate::EDITING.load(std::sync::atomic::Ordering::Relaxed) {
        app.state::<Desktop>().server.brain.computer.remember_window(tray);
        show_window(app);
        if !crate::EDITING.load(std::sync::atomic::Ordering::Relaxed) {
            if let Err(error) = app.emit_to("main", "nova-screen", ()) {
                tracing::warn!(%error, "no se pudo abrir la petición de pantalla");
            }
        }
    } else {
        show_window(app);
    }
}

pub fn shortcut_error(app: &AppHandle) -> Option<String> {
    let enabled = app.state::<Desktop>().server.brain.settings().computer.shortcut;
    let registered = app.global_shortcut().is_registered(KEYS);
    let message = if enabled { BUSY } else { "No he podido quitar el atajo." };
    (enabled != registered).then(|| message.to_owned())
}

pub(super) fn configure(app: &AppHandle, brain: &Brain) {
    let shortcuts = app.global_shortcut();
    let enabled = brain.settings().computer.shortcut;
    if enabled == shortcuts.is_registered(KEYS) {
        return;
    }
    let result = if enabled {
        shortcuts.on_shortcut(KEYS, |app, _, event| {
            if event.state == ShortcutState::Pressed && app.state::<Desktop>().server.brain.settings().computer.shortcut
            {
                open(app, false);
            }
        })
    } else {
        shortcuts.unregister(KEYS)
    };
    if let Err(error) = result {
        tracing::warn!(%error, "no se pudo cambiar el atajo");
        if let Some(message) = shortcut_error(app) {
            brain.notice(crate::protocol::NoticeLevel::Error, message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

    #[test]
    fn shortcut_parses_without_registering_it() {
        let keys = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Space);
        assert_eq!(KEYS.parse::<Shortcut>().unwrap(), keys);
    }
}

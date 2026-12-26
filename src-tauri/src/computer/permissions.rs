//! Permisos de macOS para ver la pantalla y controlar el equipo. En los demás
//! sistemas no hacen falta.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Permissions {
    pub screen: bool,
    pub input: bool,
}

const SCREEN_PANE: &str = "«Grabación de pantalla y del audio del sistema»";
/// Apple le cambió el nombre en macOS 27 y lo recupera en la versión 27.3.
const INPUT_PANE: &str = "«Accesibilidad» (en algunas versiones, «Control de dispositivos y acceso a datos»)";

/// Falta un permiso de macOS. Ninguna otra acción lo arregla, así que el
/// objetivo termina aquí en vez de volver a intentarlo.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Missing(String);

impl Permissions {
    /// Error con lo que hay que activar, si falta algo de lo que se necesita.
    pub fn require(self, input: bool) -> Result<(), Missing> {
        let needed = [(self.screen, SCREEN_PANE), (!input || self.input, INPUT_PANE)];
        let missing: Vec<&str> = needed.iter().filter(|(granted, _)| !granted).map(|(_, pane)| *pane).collect();
        if missing.is_empty() {
            return Ok(());
        }
        let granted = [(self.screen, SCREEN_PANE), (self.input, INPUT_PANE)]
            .iter()
            .filter(|(granted, _)| *granted)
            .map(|(_, pane)| format!(" El de {pane} ya está concedido."))
            .collect::<String>();
        let app = running_app();
        Err(Missing(format!(
            "A Nova le falta permiso en macOS para: {}.{granted} En Ajustes del Sistema › Privacidad y seguridad, \
             activa ahí esta copia de Nova ({app}) y después pulsa «Reabrir Nova»: hasta que no se reabre, macOS no \
             le aplica el cambio. Si ya salía activada y la has reabierto, el permiso es de otra copia o de una \
             versión anterior: quítala con el botón «−» y añádela otra vez.",
            missing.join(" y ")
        )))
    }
}

/// Ruta de la aplicación abierta: puede haber varias copias y cada una tiene
/// sus propios permisos.
fn running_app() -> String {
    let Ok(program) = std::env::current_exe() else { return "Nova".into() };
    let bundle = program.ancestors().find(|folder| folder.extension().is_some_and(|extension| extension == "app"));
    bundle.unwrap_or(&program).display().to_string()
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod macos {
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
        static kAXTrustedCheckOptionPrompt: *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            count: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> *const c_void;
        fn CFRelease(object: *const c_void);
    }

    pub fn screen(prompt: bool) -> bool {
        // SEGURIDAD: funciones de C sin argumentos.
        unsafe { CGPreflightScreenCaptureAccess() || (prompt && CGRequestScreenCaptureAccess()) }
    }

    /// Abre un apartado de Privacidad y seguridad, se llame como se llame.
    pub fn open_settings(pane: &str) {
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
        if let Err(error) = std::process::Command::new("/usr/bin/open").arg(url).status() {
            tracing::warn!(%error, "no se pudieron abrir los Ajustes del Sistema");
        }
    }

    pub fn input(prompt: bool) -> bool {
        // SEGURIDAD: el diccionario se crea con las constantes del sistema, se
        // usa en la llamada y se libera después. Un puntero nulo es válido.
        unsafe {
            if !prompt {
                return AXIsProcessTrustedWithOptions(std::ptr::null()) != 0;
            }
            let options = CFDictionaryCreate(
                std::ptr::null(),
                &raw const kAXTrustedCheckOptionPrompt,
                &raw const kCFBooleanTrue,
                1,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            );
            let trusted = AXIsProcessTrustedWithOptions(options) != 0;
            CFRelease(options);
            trusted
        }
    }
}

/// Sin Accesibilidad no se puede leer ningún control, y macOS no dice por qué.
#[cfg(target_os = "macos")]
pub fn accessible() -> Result<(), Missing> {
    Permissions { screen: true, input: macos::input(false) }.require(true)
}

/// Comprueba los permisos; `input` indica si también hacen falta ratón y
/// teclado. macOS muestra su propia petición la primera vez que falta cada uno;
/// si ya se pidió, se abre el apartado de Ajustes, una sola vez hasta que Nova
/// se reabra: hacerlo en cada tarea parecía una petición sin fin. Las pruebas usan una pantalla
/// simulada y no dependen de los permisos del equipo.
pub fn request(input: bool) -> Result<(), Missing> {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static ASKED_SCREEN: AtomicBool = AtomicBool::new(false);
        static ASKED_INPUT: AtomicBool = AtomicBool::new(false);
        static SETTINGS_SHOWN: AtomicBool = AtomicBool::new(false);
        let now = || Permissions { screen: macos::screen(false), input: macos::input(false) };
        let state = now();
        let mut asked = false;
        if !state.screen && !ASKED_SCREEN.swap(true, Ordering::Relaxed) {
            macos::screen(true);
            asked = true;
        }
        if input && !state.input && !ASKED_INPUT.swap(true, Ordering::Relaxed) {
            macos::input(true);
            asked = true;
        }
        let state = now();
        let outcome = state.require(input);
        if outcome.is_err() && !asked && !SETTINGS_SHOWN.swap(true, Ordering::Relaxed) {
            macos::open_settings(if state.screen { "Privacy_Accessibility" } else { "Privacy_ScreenCapture" });
        }
        outcome
    }
    #[cfg(any(not(target_os = "macos"), test))]
    Permissions { screen: true, input: true }.require(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_needed_is_reported_as_missing() {
        assert!(Permissions { screen: true, input: false }.require(false).is_ok());
        let missing = Permissions { screen: true, input: false }.require(true).unwrap_err().to_string();
        assert!(missing.contains(&format!("para: {INPUT_PANE}. El de {SCREEN_PANE} ya está concedido.")), "{missing}");
        let both = Permissions { screen: false, input: false }.require(true).unwrap_err().to_string();
        assert!(both.contains(&format!("{SCREEN_PANE} y {INPUT_PANE}")), "{both}");
        assert!(!both.contains("ya está concedido"), "{both}");
    }

    #[test]
    fn what_is_already_granted_is_told_apart() {
        let screen = Permissions { screen: false, input: true }.require(true).unwrap_err().to_string();
        assert!(screen.contains(&format!("para: {SCREEN_PANE}. El de {INPUT_PANE} ya está concedido.")), "{screen}");
        // La interfaz busca este texto para ofrecer el botón.
        assert!(screen.contains("«Reabrir Nova»"), "{screen}");
    }
}

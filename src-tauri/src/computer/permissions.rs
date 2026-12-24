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
        let panes: Vec<&str> = [(!self.screen, SCREEN_PANE), (input && !self.input, INPUT_PANE)]
            .into_iter()
            .filter_map(|(missing, pane)| missing.then_some(pane))
            .collect();
        if panes.is_empty() {
            return Ok(());
        }
        let app = running_app();
        Err(Missing(format!(
            "macOS no deja a Nova controlar la pantalla. En Ajustes del Sistema › Privacidad y seguridad, activa esta \
             copia de Nova ({app}) en: {}. Si ya sale activada, el permiso es de otra copia o de una versión anterior: \
             quítala con el botón «−» y añádela otra vez. Después elige «Salir de Nova» en la barra de menús y vuelve \
             a abrirla.",
            panes.join(" y ")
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

#[cfg(all(target_os = "macos", not(test)))]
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

/// Comprueba los permisos; `input` indica si también hacen falta ratón y
/// teclado. macOS muestra su propia petición la primera vez que falta cada uno;
/// si ya se pidió, se abre el apartado de Ajustes. Las pruebas usan una pantalla
/// simulada y no dependen de los permisos del equipo.
pub fn request(input: bool) -> Result<(), Missing> {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static ASKED_SCREEN: AtomicBool = AtomicBool::new(false);
        static ASKED_INPUT: AtomicBool = AtomicBool::new(false);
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
        if outcome.is_err() && !asked {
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
        assert!(missing.contains(INPUT_PANE) && !missing.contains(SCREEN_PANE), "{missing}");
        let both = Permissions { screen: false, input: false }.require(true).unwrap_err().to_string();
        assert!(both.contains(&format!("{SCREEN_PANE} y {INPUT_PANE}")), "{both}");
    }
}

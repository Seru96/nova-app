//! Permisos de macOS para ver la pantalla y controlar el equipo. En los demás
//! sistemas no hacen falta.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Permissions {
    pub screen: bool,
    pub input: bool,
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

/// Estado actual. Con `prompt`, macOS muestra además su propia petición. Las
/// pruebas usan una pantalla simulada y no dependen de los permisos del equipo.
pub fn check(prompt: bool) -> Permissions {
    #[cfg(all(target_os = "macos", not(test)))]
    return Permissions { screen: macos::screen(prompt), input: macos::input(prompt) };
    #[cfg(any(not(target_os = "macos"), test))]
    {
        let _ = prompt;
        Permissions { screen: true, input: true }
    }
}

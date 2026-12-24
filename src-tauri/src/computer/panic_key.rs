//! Doble pulsación de `Esc` en cualquier programa: para el control al momento.
//!
//! Solo se consulta el teclado mientras hay una sesión en marcha, y solo se
//! mira la tecla `Esc`.

use device_query::{DeviceQuery, DeviceState, Keycode};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

const POLL: Duration = Duration::from_millis(15);
const WINDOW: Duration = Duration::from_millis(500);

/// Reconoce dos pulsaciones completas dentro de la ventana de tiempo.
#[derive(Default)]
pub struct DoublePress {
    down: bool,
    last: Option<Instant>,
}

impl DoublePress {
    pub fn update(&mut self, down: bool, now: Instant) -> bool {
        let pressed = down && !self.down;
        self.down = down;
        if !pressed {
            return false;
        }
        let double = self.last.is_some_and(|last| now.duration_since(last) <= WINDOW);
        self.last = if double { None } else { Some(now) };
        double
    }
}

/// Vigila el teclado hasta que `stop` se cancele. `ignore` indica si el `Esc`
/// que se ve lo está pulsando la propia Nova. Devuelve `false` si el sistema no
/// deja leer el teclado.
pub fn watch(
    stop: CancellationToken,
    ignore: impl Fn() -> bool + Send + 'static,
    on_panic: impl FnOnce() + Send + 'static,
) -> bool {
    let (ready, started) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        // El estado del teclado se crea en su hilo: no es `Send` en todos los
        // sistemas.
        let Some(device) = open_keyboard() else {
            let _ = ready.send(false);
            return;
        };
        let _ = ready.send(true);
        let mut detector = DoublePress::default();
        while !stop.is_cancelled() {
            let down = device.get_keys().contains(&Keycode::Escape) && !ignore();
            if detector.update(down, Instant::now()) {
                on_panic();
                return;
            }
            std::thread::sleep(POLL);
        }
    });
    started.recv_timeout(Duration::from_secs(3)).unwrap_or(false)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn open_keyboard() -> Option<DeviceState> {
    DeviceState::checked_new()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn open_keyboard() -> Option<DeviceState> {
    // En Linux `new` entra en pánico si no hay servidor X11.
    std::env::var_os("DISPLAY")?;
    std::panic::catch_unwind(DeviceState::new).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_two_quick_presses_count() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut detector = DoublePress::default();
        assert!(!detector.update(true, at(0)));
        assert!(!detector.update(true, at(400)), "mantener pulsado no cuenta");
        assert!(!detector.update(false, at(420)));
        assert!(!detector.update(true, at(900)), "demasiado tarde");
        assert!(!detector.update(false, at(950)));
        assert!(detector.update(true, at(1200)));
        detector.update(false, at(1250));
        assert!(!detector.update(true, at(1300)), "hay que volver a pulsar dos veces");
    }
}

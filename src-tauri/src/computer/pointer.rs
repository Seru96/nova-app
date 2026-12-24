//! La flecha de Nova, con su resplandor azul: qué se pinta y cuánto tarda en llegar. No es el ratón
//! del sistema, que salta al destino justo antes de pulsar.

use super::capture::Area;
use serde::Serialize;
use std::time::Duration;

/// De dónde sale la primera vez: el centro de la pantalla.
pub const START: (i32, i32) = (500, 500);
/// Un respiro al llegar, para que se vea dónde se va a pulsar.
pub const PAUSE: Duration = Duration::from_millis(120);
/// Lo que se deja ver la pulsación antes de quitar la flecha para capturar.
pub const LINGER: Duration = Duration::from_millis(220);

/// Orden para la ventana del indicador. Los puntos van en la rejilla 0–1000.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cue {
    Move {
        from: Option<(i32, i32)>,
        /// Sin destino solo se ve el rótulo.
        to: Option<(i32, i32)>,
        ms: u64,
        straight: bool,
        label: Option<String>,
        dry_run: bool,
    },
    Press {
        times: u8,
    },
    /// Se manda antes de cada captura para que la flecha no salga en ella.
    Clear,
}

pub trait Overlay: Send + Sync {
    /// Carga la ventana por adelantado para que la primera flecha salga a tiempo.
    fn prepare(&self) {}
    /// Coloca la ventana sobre la pantalla `area` y ejecuta la orden.
    fn show(&self, _area: Area, _cue: Cue) {}
    /// Ejecuta la orden donde ya esté la ventana.
    fn play(&self, _cue: Cue) {}
    fn close(&self) {}
}

pub struct NoOverlay;

impl Overlay for NoOverlay {}

/// Los trayectos largos tardan más, pero no en proporción: la mano acelera.
pub fn travel_time(area: Area, from: (i32, i32), to: (i32, i32)) -> Duration {
    if from == to {
        return Duration::ZERO;
    }
    let (width, height) = (f64::from(area.width), f64::from(area.height));
    let across = f64::from(to.0 - from.0) / 1000.0 * width;
    let down = f64::from(to.1 - from.1) / 1000.0 * height;
    let share = across.hypot(down) / width.hypot(height).max(1.0);
    Duration::from_millis((200.0 + 500.0 * share.min(1.0).sqrt()) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_trips_take_longer_but_never_much() {
        let area = Area { x: 0, y: 0, width: 1920, height: 1080 };
        assert_eq!(travel_time(area, START, START), Duration::ZERO);
        let near = travel_time(area, START, (520, 500));
        let far = travel_time(area, (0, 0), (1000, 1000));
        assert!(near < Duration::from_millis(300), "{near:?}");
        assert_eq!(far, Duration::from_millis(700));
    }

    #[test]
    fn cues_are_written_as_the_window_reads_them() {
        assert_eq!(serde_json::to_string(&Cue::Clear).unwrap(), r#"{"kind":"clear"}"#);
        assert_eq!(serde_json::to_string(&Cue::Press { times: 2 }).unwrap(), r#"{"kind":"press","times":2}"#);
    }
}

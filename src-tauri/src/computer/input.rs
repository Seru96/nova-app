//! Ratón y teclado reales. Cada función es bloqueante y corta: el bucle del
//! agente comprueba entre una y otra si alguien ha pedido parar.

use super::safety::normalize_keys;
use anyhow::{anyhow, bail, Context, Result};
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
}

pub trait InputBackend: Send + Sync {
    fn position(&self) -> Result<(i32, i32)>;
    fn move_to(&self, x: i32, y: i32) -> Result<()>;
    fn click(&self, button: MouseButton, times: u8) -> Result<()>;
    fn press(&self, down: bool) -> Result<()>;
    /// Líneas de desplazamiento: positivo hacia abajo o hacia la derecha.
    fn scroll(&self, amount: i32, horizontal: bool) -> Result<()>;
    fn type_text(&self, text: &str) -> Result<()>;
    fn key_combo(&self, keys: &str) -> Result<()>;
    /// Suelta cualquier tecla o botón que haya quedado pulsado.
    fn release_all(&self);
}

/// Ejecuta un trabajo en el hilo principal. macOS exige consultar ahí la
/// distribución del teclado; en los demás sistemas se ejecuta en el sitio.
pub type MainThread = Box<dyn Fn(Box<dyn FnOnce() + Send>) -> Result<()> + Send + Sync>;

/// `Enigo` guarda punteros a objetos del sistema que no son `Send` en macOS.
struct Slot(Mutex<Option<Enigo>>);

// SEGURIDAD: el contenido solo se toca con el `Mutex` cogido y siempre desde
// `SystemInput::with`, que en macOS trabaja en el hilo principal.
unsafe impl Send for Slot {}
unsafe impl Sync for Slot {}

pub struct SystemInput {
    slot: Arc<Slot>,
    main_thread: MainThread,
}

/// Los eventos que genera Nova llevan esta marca.
#[cfg(target_os = "windows")]
const EVENT_MARK: usize = 0x4E4F_5641;

fn enigo_error(error: enigo::InputError) -> anyhow::Error {
    anyhow!("el sistema ha rechazado la acción: {error}")
}

impl SystemInput {
    pub fn new(main_thread: MainThread) -> Self {
        Self { slot: Arc::new(Slot(Mutex::new(None))), main_thread }
    }

    fn with<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut Enigo) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let shared = Arc::clone(&self.slot);
        (self.main_thread)(Box::new(move || {
            let shared: &Slot = &shared;
            let mut slot = shared.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            // Si quien espera ya no está, la acción se ha hecho igualmente.
            let _ = sender.send(use_enigo(&mut slot, action));
        }))?;
        receiver.recv().context("el hilo principal no ha podido hacer la acción")?
    }
}

fn use_enigo<T>(slot: &mut Option<Enigo>, action: impl FnOnce(&mut Enigo) -> Result<T>) -> Result<T> {
    if slot.is_none() {
        let settings = Settings {
            #[cfg(target_os = "windows")]
            windows_dw_extra_info: Some(EVENT_MARK),
            open_prompt_to_get_permissions: false,
            // En X11 cada tecla necesita un respiro para no perderse.
            linux_delay: 12,
            ..Settings::default()
        };
        *slot = Some(Enigo::new(&settings).map_err(|error| {
            anyhow!("no se puede controlar el ratón y el teclado: {error}")
        })?);
    }
    let result = action(slot.as_mut().context("control no disponible")?);
    if result.is_err() {
        // Soltar y volver a crear evita arrastrar un estado roto.
        *slot = None;
    }
    result
}

fn button(kind: MouseButton) -> Button {
    match kind {
        MouseButton::Left => Button::Left,
        MouseButton::Right => Button::Right,
    }
}

impl InputBackend for SystemInput {
    fn position(&self) -> Result<(i32, i32)> {
        self.with(|enigo| enigo.location().map_err(enigo_error))
    }

    #[cfg(target_os = "windows")]
    fn move_to(&self, x: i32, y: i32) -> Result<()> {
        use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;
        // `SendInput` en absoluto solo alcanza la pantalla principal;
        // `SetCursorPos` llega a todas.
        // SEGURIDAD: la función solo recibe dos enteros.
        if unsafe { SetCursorPos(x, y) } == 0 {
            bail!("Windows no ha dejado mover el ratón. ¿Hay una ventana de administrador delante?");
        }
        // Un movimiento relativo nulo hace que las ventanas se enteren.
        self.with(|enigo| enigo.move_mouse(0, 0, Coordinate::Rel).map_err(enigo_error))
    }

    #[cfg(not(target_os = "windows"))]
    fn move_to(&self, x: i32, y: i32) -> Result<()> {
        self.with(move |enigo| enigo.move_mouse(x, y, Coordinate::Abs).map_err(enigo_error))
    }

    fn click(&self, kind: MouseButton, times: u8) -> Result<()> {
        self.with(move |enigo| {
            for index in 0..times {
                if index > 0 {
                    std::thread::sleep(Duration::from_millis(60));
                }
                enigo.button(button(kind), Direction::Click).map_err(enigo_error)?;
            }
            Ok(())
        })
    }

    fn press(&self, down: bool) -> Result<()> {
        let direction = if down { Direction::Press } else { Direction::Release };
        self.with(move |enigo| enigo.button(Button::Left, direction).map_err(enigo_error))
    }

    fn scroll(&self, amount: i32, horizontal: bool) -> Result<()> {
        let axis = if horizontal { Axis::Horizontal } else { Axis::Vertical };
        self.with(move |enigo| enigo.scroll(amount, axis).map_err(enigo_error))
    }

    fn type_text(&self, text: &str) -> Result<()> {
        let text = text.to_string();
        self.with(move |enigo| enigo.text(&text).map_err(enigo_error))
    }

    fn key_combo(&self, keys: &str) -> Result<()> {
        let keys = parse_keys(keys)?;
        self.with(move |enigo| {
            let mut pressed = Vec::new();
            let mut outcome = Ok(());
            for (index, key) in keys.iter().enumerate() {
                let last = index + 1 == keys.len();
                let direction = if last { Direction::Click } else { Direction::Press };
                if let Err(error) = enigo.key(*key, direction) {
                    outcome = Err(enigo_error(error));
                    break;
                }
                if !last {
                    pressed.push(*key);
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            // Pase lo que pase, ningún modificador se queda pulsado.
            for key in pressed.into_iter().rev() {
                if let Err(error) = enigo.key(key, Direction::Release) {
                    outcome = Err(enigo_error(error));
                }
            }
            outcome
        })
    }

    fn release_all(&self) {
        let released = self.with(|enigo| {
            for key in [Key::Control, Key::Alt, Key::Shift, Key::Meta] {
                enigo.key(key, Direction::Release).map_err(enigo_error)?;
            }
            enigo.button(Button::Left, Direction::Release).map_err(enigo_error)
        });
        if let Err(error) = released {
            tracing::warn!(%error, "no se pudieron soltar las teclas");
        }
    }
}

pub fn parse_keys(keys: &str) -> Result<Vec<Key>> {
    let normalized = normalize_keys(keys);
    if normalized.is_empty() {
        bail!("falta la combinación de teclas");
    }
    let keys = normalized.split('+').map(parse_key).collect::<Result<Vec<_>>>()?;
    if keys.len() > 5 {
        bail!("demasiadas teclas a la vez");
    }
    Ok(keys)
}

fn parse_key(name: &str) -> Result<Key> {
    Ok(match name {
        "ctrl" => Key::Control,
        "alt" => Key::Alt,
        "shift" => Key::Shift,
        "meta" => Key::Meta,
        "enter" => Key::Return,
        "escape" => Key::Escape,
        "tab" => Key::Tab,
        "space" => Key::Space,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "home" | "inicio" => Key::Home,
        "end" | "fin" => Key::End,
        "pageup" | "repag" => Key::PageUp,
        "pagedown" | "avpag" => Key::PageDown,
        "up" | "arrowup" | "arriba" => Key::UpArrow,
        "down" | "arrowdown" | "abajo" => Key::DownArrow,
        "left" | "arrowleft" | "izquierda" => Key::LeftArrow,
        "right" | "arrowright" | "derecha" => Key::RightArrow,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        "plus" => character_key('+'),
        other => {
            let mut characters = other.chars();
            match (characters.next(), characters.next()) {
                (Some(character), None) => character_key(character),
                _ => bail!("no conozco la tecla «{other}»"),
            }
        }
    })
}

/// En Windows los atajos necesitan el código virtual de la tecla: con el
/// carácter suelto, enigo usa solo el código físico y Ctrl+A no se reconoce en
/// todos los programas.
#[cfg(target_os = "windows")]
fn character_key(character: char) -> Key {
    match character.to_ascii_uppercase() {
        letter @ ('A'..='Z' | '0'..='9') => Key::Other(letter as u32),
        _ => Key::Unicode(character),
    }
}

#[cfg(not(target_os = "windows"))]
fn character_key(character: char) -> Key {
    Key::Unicode(character)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos_become_keys_with_modifiers_first() {
        assert_eq!(parse_keys("s+ctrl").unwrap(), [Key::Control, character_key('s')]);
        assert_eq!(parse_keys("Alt+Tab").unwrap(), [Key::Alt, Key::Tab]);
        assert!(parse_keys("ctrl+noexiste").is_err());
        assert!(parse_keys("").is_err());
    }
}

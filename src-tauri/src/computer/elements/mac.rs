// Adaptado de DeskDive (MIT), 2320d68f77058261735b6211170a01c660d8c362.
use super::*;
use objc2_app_kit::{NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication};
use objc2_application_services::{AXError, AXUIElement as Ax, AXValue, AXValueType};
use objc2_core_foundation::{CFArray, CFBoolean, CFRetained, CFString, CFType, CGPoint, CGSize, Type};
use std::ptr::NonNull;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}
pub(super) fn secure() -> bool {
    unsafe { IsSecureEventInputEnabled() != 0 }
}

pub(super) fn foreground() -> Result<Id> {
    let w = xcap::Window::all()?.into_iter().find(|w| w.is_focused().unwrap_or(false)).context(AGAIN)?;
    Ok((w.pid()?, w.id()? as usize))
}
pub(super) fn activate(id: Id) -> Result<()> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(id.0 as i32).context(AGAIN)?;
    if !app.activateWithOptions(NSApplicationActivationOptions::empty()) {
        bail!(AGAIN)
    }
    Ok(())
}

/// En Mac lo dice el propio elemento, al leerlo.
pub(super) fn window_at(_: i32, _: i32) -> Option<Id> {
    None
}
/// Si el punto cae en una ventana de Nova o protegida, cuando el elemento no se deja leer.
/// La lista va de delante atrás y no incluye la flecha de Nova, que no se puede capturar.
pub(super) fn covered(x: i32, y: i32) -> Result<bool> {
    for w in xcap::Window::all()? {
        // Una ventana puede cerrarse mientras se recorre la lista.
        let (Ok(pid), Ok(left), Ok(top), Ok(width), Ok(height)) = (w.pid(), w.x(), w.y(), w.width(), w.height()) else {
            continue;
        };
        if !(Area { x: left, y: top, width, height }).contains(x, y) {
            continue;
        }
        if pid == std::process::id()
            || is_password_manager(&w.app_name().unwrap_or_default())
            || is_password_manager(&w.title().unwrap_or_default())
        {
            return Ok(true);
        }
        // El Dock y otros accesorios ponen ventanas transparentes encima de todo.
        let regular = NSRunningApplication::runningApplicationWithProcessIdentifier(pid as i32)
            .is_some_and(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular);
        if regular {
            break;
        }
    }
    Ok(false)
}
pub(super) fn describe(_: Id) -> Result<(String, Area)> {
    bail!(AGAIN)
}

fn timeout(e: &Ax) -> Result<()> {
    if unsafe { e.set_messaging_timeout(0.15) } != AXError::Success {
        bail!(AGAIN)
    }
    Ok(())
}
fn copy(e: &Ax, key: &str) -> std::result::Result<CFRetained<CFType>, AXError> {
    let mut ptr = std::ptr::null();
    // Copy entrega una referencia propia. CFRetained la libera incluso al salir por error.
    let status = unsafe { e.copy_attribute_value(&CFString::from_str(key), NonNull::from(&mut ptr)) };
    if status != AXError::Success {
        return Err(status);
    }
    let ptr = NonNull::new(ptr.cast_mut()).ok_or(AXError::NoValue)?;
    Ok(unsafe { CFRetained::from_raw(ptr) })
}
fn string(e: &Ax, key: &str) -> Option<String> {
    let s = copy(e, key).ok()?.downcast::<CFString>().ok()?.to_string();
    (!s.is_empty()).then_some(s)
}
fn flag(e: &Ax, key: &str) -> Option<bool> {
    Some(copy(e, key).ok()?.downcast_ref::<CFBoolean>()?.as_bool())
}
fn area(e: &Ax) -> Option<Area> {
    let pos = copy(e, "AXPosition").ok()?.downcast::<AXValue>().ok()?;
    let size = copy(e, "AXSize").ok()?.downcast::<AXValue>().ok()?;
    let mut p = CGPoint::default();
    let mut s = CGSize::default();
    // AXValue solo escribe si coincide el tipo con el búfer de salida.
    unsafe {
        if !pos.value(AXValueType::CGPoint, NonNull::from(&mut p).cast())
            || !size.value(AXValueType::CGSize, NonNull::from(&mut s).cast())
        {
            return None;
        }
    }
    Some(Area {
        x: p.x.round() as i32,
        y: p.y.round() as i32,
        width: s.width.round() as u32,
        height: s.height.round() as u32,
    })
}
fn enable(app: &Ax, pid: u32) {
    let Some(running) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid as i32) else { return };
    let bundle = running.bundleIdentifier().map(|s| s.to_string().to_lowercase()).unwrap_or_default();
    let electron = running.bundleURL().and_then(|u| u.path()).is_some_and(|p| {
        std::path::Path::new(&p.to_string()).join("Contents/Frameworks/Electron Framework.framework").exists()
    });
    let key = if electron {
        "AXManualAccessibility"
    } else if ["chrome", "chromium", "edgemac", "brave", "vivaldi", "opera", "arc.browser", "company.thebrowser"]
        .iter()
        .any(|name| bundle.contains(*name))
    {
        "AXEnhancedUserInterface"
    } else {
        return;
    };
    // Estos dos atributos aceptan CFBoolean.
    unsafe {
        let _ = app.set_attribute_value(&CFString::from_str(key), CFBoolean::new(true));
    }
}

fn children(e: &Ax, stack: &mut Vec<CFRetained<Ax>>) {
    let Ok(value) = copy(e, "AXVisibleChildren").or_else(|_| copy(e, "AXChildren")) else { return };
    let Some(array) = value.downcast_ref::<CFArray>() else { return };
    for i in (0..array.count().min(4096)).rev() {
        // AXChildren contiene objetos CF prestados. Se retienen antes de soltar el array.
        unsafe {
            let ptr = array.value_at_index(i).cast::<CFType>();
            if let Some(child) = ptr.as_ref().and_then(|v| v.downcast_ref::<Ax>()) {
                stack.push(child.retain())
            }
        }
    }
}

pub(super) fn read(job: &Read, id: Id) -> Result<()> {
    let app = unsafe { Ax::new_application(id.0 as i32) };
    timeout(&app)?;
    let list = matches!(job.query, Query::List);
    let mut stack = Vec::new();
    match job.query {
        Query::List => {
            enable(&app, id.0);
            let window = copy(&app, "AXFocusedWindow").ok().and_then(|v| v.downcast::<Ax>().ok()).context(AGAIN)?;
            timeout(&window)?;
            children(&window, &mut stack);
        }
        Query::Focus => {
            let Some(e) = copy(&app, "AXFocusedUIElement").ok().and_then(|v| v.downcast::<Ax>().ok()) else {
                return Ok(());
            };
            stack.push(e);
        }
        Query::At(x, y) => {
            let system = unsafe { Ax::new_system_wide() };
            timeout(&system)?;
            let mut ptr = std::ptr::null();
            if unsafe { system.copy_element_at_position(x as f32, y as f32, NonNull::from(&mut ptr)) }
                != AXError::Success
            {
                bail!(AGAIN)
            }
            // La referencia devuelta por Copy pertenece a este hilo.
            stack.push(unsafe { CFRetained::from_raw(NonNull::new(ptr.cast_mut()).context(AGAIN)?) });
        }
        Query::Foreground => return Ok(()),
    }
    while let Some(e) = stack.pop() {
        if job.done() {
            job.output.lock().unwrap().incomplete = true;
            break;
        }
        timeout(&e)?;
        let mut pid = 0;
        if unsafe { e.pid(NonNull::from(&mut pid)) } != AXError::Success {
            bail!(AGAIN)
        }
        if pid as u32 != id.0 {
            if list {
                continue;
            }
            // El Dock, la barra de menús u otra ventana: se puede pulsar si no es de Nova ni está protegida.
            let other = NSRunningApplication::runningApplicationWithProcessIdentifier(pid);
            let name = other.and_then(|app| app.localizedName()).map(|s| s.to_string()).unwrap_or_default();
            if pid as u32 == std::process::id() || is_password_manager(&name) {
                job.push(Element::own());
                continue;
            }
        }
        let kind = string(&e, "AXRole").unwrap_or_default();
        let password = if kind == "AXSecureTextField" {
            Some(true)
        } else if kind.is_empty() {
            None
        } else {
            match copy(&e, "AXSubrole") {
                Ok(v) => v
                    .downcast_ref::<CFString>()
                    .map(|s| s.to_string())
                    .filter(|s| !s.is_empty())
                    .map(|s| s == "AXSecureTextField"),
                Err(AXError::AttributeUnsupported | AXError::NoValue) => Some(false),
                _ => None,
            }
        };
        let role = match kind.as_str() {
            "AXButton" | "AXMenuButton" => Role::Button,
            "AXTextField" | "AXSecureTextField" | "AXTextArea" | "AXComboBox" => Role::Field,
            "AXCheckBox" | "AXRadioButton" => Role::Check,
            "AXLink" => Role::Link,
            "AXStaticText" => Role::Text,
            "AXMenuItem" | "AXRow" | "AXPopUpButton" => Role::Item,
            _ => Role::Other,
        };
        if list && flag(&e, "AXHidden") == Some(true) {
            continue;
        }
        if list && password != Some(true) && !(password.is_none() && role == Role::Field) {
            children(&e, &mut stack)
        }
        let area = match area(&e) {
            Some(a) => a,
            None if list => continue,
            None => job.bounds,
        };
        if list && intersection(area, job.bounds).is_none() {
            continue;
        }
        let (name, value) = labels(password, || {
            let mut name = string(&e, "AXTitle").or_else(|| string(&e, "AXDescription")).unwrap_or_default();
            let mut value = string(&e, "AXValue");
            if name.is_empty() && role == Role::Text {
                name = value.take().unwrap_or_default()
            }
            (name, value)
        });
        job.push(Element {
            role,
            name,
            value,
            area,
            enabled: flag(&e, "AXEnabled").unwrap_or(role != Role::Field),
            password: password.unwrap_or(true),
            own: false,
        });
    }
    Ok(())
}

// Adaptado de DeskDive (MIT), 2320d68f77058261735b6211170a01c660d8c362.
use super::*;
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    System::{
        Com::*,
        Threading::{AttachThreadInput, GetCurrentThreadId},
        Variant::VT_BOOL,
    },
    UI::{Accessibility::*, WindowsAndMessaging::*},
};

fn identity(hwnd: HWND) -> Result<Id> {
    let mut pid = 0;
    // El identificador es prestado y el búfer vive hasta el retorno.
    if hwnd.0.is_null() || unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) } == 0 || pid == 0 {
        bail!(AGAIN)
    }
    Ok((pid, hwnd.0 as usize))
}
pub(super) fn foreground() -> Result<Id> {
    identity(unsafe { GetForegroundWindow() })
}
pub(super) fn activate(id: Id) -> Result<()> {
    let hwnd = HWND(id.1 as *mut _);
    if identity(hwnd)? != id {
        bail!(AGAIN)
    }
    // Windows solo deja cambiar de ventana a quien atiende al teclado: si se niega,
    // Nova se une un momento al hilo de la que está delante.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if SetForegroundWindow(hwnd).as_bool() {
            return Ok(());
        }
        let (own, front) = (GetCurrentThreadId(), GetWindowThreadProcessId(GetForegroundWindow(), None));
        let joined = front != 0 && front != own && AttachThreadInput(own, front, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let raised = SetForegroundWindow(hwnd).as_bool();
        if joined {
            let _ = AttachThreadInput(own, front, false);
        }
        if !raised {
            bail!(AGAIN)
        }
    }
    Ok(())
}

pub(super) fn apps() -> Vec<App> {
    let mut apps: Vec<App> = Vec::new();
    for w in xcap::Window::all().unwrap_or_default() {
        let (Ok(pid), Ok(id), Ok(name), Ok(title)) = (w.pid(), w.id(), w.app_name(), w.title()) else { continue };
        if title.trim().is_empty() || title == "Program Manager" {
            continue;
        }
        // Las aplicaciones de la Tienda comparten un mismo programa: las distingue el título.
        let store = name.eq_ignore_ascii_case("Application Frame Host");
        if !store && apps.iter().any(|app| app.id.0 == pid) {
            continue;
        }
        let shown = !w.is_minimized().unwrap_or(false);
        let name = if store || name.trim().is_empty() { title.clone() } else { name };
        apps.push(App { id: (pid, id as usize), name, alias: title, shown });
    }
    // Las minimizadas, al final.
    apps.sort_by_key(|app| !app.shown);
    apps
}

/// La ventana que recibiría el clic, sin contar la flecha de Nova, que lo deja pasar.
pub(super) fn window_at(x: i32, y: i32) -> Option<Id> {
    identity(unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) }).ok()
}
/// Aquí ya lo ha comprobado `gate` con `window_at`.
pub(super) fn covered(_: i32, _: i32) -> Result<bool> {
    Ok(false)
}
/// Título y sitio de las ventanas que no salen en la lista, como los menús.
pub(super) fn describe(id: Id) -> Result<(String, Area)> {
    let hwnd = HWND(id.1 as *mut _);
    let (mut text, mut r) = ([0u16; 256], RECT::default());
    // Los dos búferes viven hasta el retorno.
    let length = unsafe {
        GetWindowRect(hwnd, &mut r)?;
        GetWindowTextW(hwnd, &mut text)
    };
    let title = String::from_utf16_lossy(&text[..length.max(0) as usize]);
    let area = Area { x: r.left, y: r.top, width: r.right.abs_diff(r.left), height: r.bottom.abs_diff(r.top) };
    Ok((title, area))
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

#[allow(non_upper_case_globals)]
fn role(kind: UIA_CONTROLTYPE_ID) -> Role {
    match kind {
        UIA_ButtonControlTypeId => Role::Button,
        UIA_EditControlTypeId | UIA_ComboBoxControlTypeId => Role::Field,
        UIA_HyperlinkControlTypeId => Role::Link,
        UIA_CheckBoxControlTypeId => Role::Check,
        UIA_RadioButtonControlTypeId => Role::Radio,
        UIA_MenuItemControlTypeId
        | UIA_ListItemControlTypeId
        | UIA_TabItemControlTypeId
        | UIA_TreeItemControlTypeId => Role::Item,
        UIA_TextControlTypeId => Role::Text,
        _ => Role::Other,
    }
}

fn protected(uia: &IUIAutomation, e: &IUIAutomationElement) -> Option<bool> {
    // Sin valor predeterminado: un proveedor que no responde no equivale a false.
    unsafe {
        let v = e.GetCachedPropertyValueEx(UIA_IsPasswordPropertyId, true).ok()?;
        if uia.CheckNotSupported(&v).ok()?.as_bool() || v.vt() != VT_BOOL {
            return None;
        }
        bool::try_from(&v).ok()
    }
}

pub(super) fn read(job: &Read, id: Id) -> Result<()> {
    // Todos los objetos COM nacen y se liberan en este hilo, antes del apartamento.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apt = Apartment;
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let cache = uia.CreateCacheRequest()?;
        for key in [
            UIA_ProcessIdPropertyId,
            UIA_IsPasswordPropertyId,
            UIA_ControlTypePropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_BoundingRectanglePropertyId,
        ] {
            cache.AddProperty(key)?
        }
        let walker = uia.RawViewWalker()?;
        let root = match job.query {
            Query::List => uia.ElementFromHandleBuildCache(HWND(id.1 as *mut _), &cache)?,
            Query::At(x, y) => match uia.ElementFromPointBuildCache(POINT { x, y }, &cache) {
                Ok(e) => e,
                Err(_) => return Ok(()),
            },
            Query::Focus => match uia.GetFocusedElementBuildCache(&cache) {
                Ok(e) => e,
                Err(_) => return Ok(()),
            },
            Query::Foreground => return Ok(()),
        };
        let list = matches!(job.query, Query::List);
        let mut stack = vec![(root, true)];
        while let Some((e, root)) = stack.pop() {
            if job.done() {
                job.output.lock().unwrap().incomplete = true;
                break;
            }
            if list && !root {
                if let Ok(next) = walker.GetNextSiblingElementBuildCache(&e, &cache) {
                    stack.push((next, false))
                }
            }
            let pid = e.CachedProcessId()? as u32;
            // Las apps de la Tienda viven en otro proceso que su ventana: solo se descarta Nova.
            if pid == std::process::id() {
                if !list {
                    job.push(Element::own());
                }
                continue;
            }
            let password = protected(&uia, &e);
            let kind = e.CachedControlType()?;
            let mut role = role(kind);
            if kind == UIA_DocumentControlTypeId && password == Some(false) {
                // El Bloc de notas es un documento que se escribe; una página web, no.
                let editable = e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.CurrentIsReadOnly())
                    .is_ok_and(|read_only| !read_only.as_bool());
                if editable {
                    role = Role::Field
                }
            }
            if !list || (!root && !e.CachedIsOffscreen()?.as_bool()) {
                let r = e.CachedBoundingRectangle()?;
                let area = Area {
                    x: r.left,
                    y: r.top,
                    width: r.right.saturating_sub(r.left).max(0) as u32,
                    height: r.bottom.saturating_sub(r.top).max(0) as u32,
                };
                if !list || intersection(area, job.bounds).is_some() {
                    let (name, value) = labels(password, || {
                        let name = e.CurrentName().map(|s| s.to_string()).unwrap_or_default();
                        let value = if role == Role::Field {
                            e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                                .ok()
                                .and_then(|p| p.CurrentValue().ok())
                                .map(|s| s.to_string())
                        } else {
                            None
                        };
                        (name, value)
                    });
                    job.push(Element {
                        role,
                        name,
                        value,
                        area,
                        enabled: e.CachedIsEnabled()?.as_bool(),
                        password: password.unwrap_or(true),
                        ..Default::default()
                    });
                }
            }
            if list && password != Some(true) && !(password.is_none() && role == Role::Field) {
                if let Ok(child) = walker.GetFirstChildElementBuildCache(&e, &cache) {
                    stack.push((child, false))
                }
            }
        }
        Ok(())
    }
}

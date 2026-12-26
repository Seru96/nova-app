// Adaptado de DeskDive (MIT), 2320d68f77058261735b6211170a01c660d8c362.
use super::*;
use objc2_app_kit::{NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};
use objc2_application_services::{AXCopyMultipleAttributeOptions, AXError, AXUIElement as Ax, AXValue, AXValueType};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize, Type, CFURL,
};
use std::{collections::HashMap, ptr::NonNull, rc::Rc,
    sync::{LazyLock, MutexGuard},
};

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
    if app.isHidden() {
        app.unhide();
    }
    // Una animación o una aplicación ocupada responden tarde: lo que cuenta es
    // qué ventana acaba delante, y eso lo comprueba quien llama.
    let front = unsafe { Ax::new_application(id.0 as i32) };
    timeout(&front)?;
    if let Some(window) = window(&front, id) {
        let _ = timeout(&window);
        unsafe {
            if flag(&window, "AXMinimized") {
                let _ = window.set_attribute_value(&CFString::from_str("AXMinimized"), CFBoolean::new(false));
            }
            let _ = window.perform_action(&CFString::from_str("AXRaise"));
        }
    }
    // macOS ignora a veces a quien pide activar otra aplicación, pero no a Accesibilidad.
    let raised = unsafe { front.set_attribute_value(&CFString::from_str("AXFrontmost"), CFBoolean::new(true)) };
    if raised != AXError::Success && !app.activateWithOptions(NSApplicationActivationOptions::empty()) {
        bail!(AGAIN)
    }
    Ok(())
}

fn flag(e: &Ax, key: &str) -> bool {
    copy(e, key).ok().and_then(|v| v.downcast::<CFBoolean>().ok()).is_some_and(|v| v.as_bool())
}

/// La ventana pedida. Si no se encuentra, la principal; y si está minimizada, otra que se vea.
fn window(app: &Ax, id: Id) -> Option<Held> {
    let array = copy(app, "AXWindows").ok()?.downcast::<CFArray>().ok()?;
    let count = usize::try_from(array.count()).unwrap_or(0).min(64);
    let windows: Vec<Held> = (0..count).filter_map(|i| retained(&array, i)?.downcast::<Ax>().ok()).collect();
    let wanted = xcap::Window::all().ok()?.into_iter().find(|w| w.id().ok().map(|n| n as usize) == Some(id.1));
    let place = wanted.and_then(|w| {
        Some((w.title().ok()?, Area { x: w.x().ok()?, y: w.y().ok()?, width: w.width().ok()?, height: w.height().ok()? }))
    });
    if let Some((title, area)) = place {
        let same = windows.iter().find(|w| {
            let facts = Facts::of(w);
            facts.area() == Some(area) && facts.string("AXTitle").unwrap_or_default() == title
        });
        if let Some(same) = same {
            return Some(same.clone());
        }
    }
    let main = related(app, "AXMainWindow").filter(|w| !flag(w, "AXMinimized"));
    let shown = || windows.iter().find(|w| !flag(w, "AXMinimized")).cloned();
    main.or_else(shown).or_else(|| windows.first().cloned())
}

pub(super) fn apps() -> Vec<App> {
    // La lista de ventanas va de delante atrás y solo trae las que están a la vista.
    let mut order: Vec<Id> = Vec::new();
    for w in xcap::Window::all().unwrap_or_default() {
        if let (Ok(pid), Ok(id)) = (w.pid(), w.id()) {
            if !order.iter().any(|known| known.0 == pid) {
                order.push((pid, id as usize));
            }
        }
    }
    let running = NSWorkspace::sharedWorkspace().runningApplications();
    let mut apps: Vec<(usize, App)> = running
        .iter()
        .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
        .filter_map(|app| {
            let pid = u32::try_from(app.processIdentifier()).ok()?;
            let place = order.iter().position(|id| id.0 == pid);
            // «Notas» se llama «Notes» en el disco.
            let path = app.bundleURL().and_then(|url| url.path()).map(|path| path.to_string()).unwrap_or_default();
            let alias = std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned());
            let name = app.localizedName()?.to_string();
            let id = place.map_or((pid, 0), |place| order[place]);
            Some((
                place.unwrap_or(usize::MAX),
                App { id, name, alias: alias.unwrap_or_default(), shown: place.is_some() },
            ))
        })
        .collect();
    apps.sort_by_key(|(place, _)| *place);
    apps.into_iter().map(|(_, app)| app).collect()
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
type Held = CFRetained<Ax>;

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
fn related(e: &Ax, key: &str) -> Option<Held> {
    copy(e, key).ok()?.downcast::<Ax>().ok()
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

/// Lo que se pide de cada elemento, de una sola vez: así una web entera tarda poco.
const KEYS: [&str; 17] = [
    "AXRole", "AXSubrole", "AXTitle", "AXDescription", "AXValue", "AXPosition", "AXSize", "AXEnabled", "AXHidden",
    "AXSelected", "AXPlaceholderValue", "AXTitleUIElement", "AXChildren", "AXVisibleChildren", "AXHelp", "AXURL",
    "AXExpanded",
];
/// Letras que se guardan de un nombre.
const NAME: usize = 300;

/// Los atributos de un elemento, en el orden de `KEYS`.
struct Facts(Vec<std::result::Result<CFRetained<CFType>, AXError>>);

impl Facts {
    fn of(e: &Ax) -> Self {
        thread_local! {
            static NAMES: CFRetained<CFArray<CFString>> =
                CFArray::from_retained_objects(&KEYS.map(CFString::from_str));
        }
        let mut ptr = std::ptr::null();
        let status = NAMES.with(|names| unsafe {
            e.copy_multiple_attribute_values(
                names.as_opaque(),
                AXCopyMultipleAttributeOptions::empty(),
                NonNull::from(&mut ptr),
            )
        });
        let Some(ptr) = NonNull::new(ptr.cast_mut()).filter(|_| status == AXError::Success) else {
            return Self(KEYS.iter().map(|_| Err(status)).collect());
        };
        // Copy entrega el array con referencia propia.
        let array: CFRetained<CFArray> = unsafe { CFRetained::from_raw(ptr) };
        Self((0..KEYS.len()).map(|i| retained(&array, i).ok_or(AXError::NoValue).and_then(known)).collect())
    }
    fn get(&self, key: &str) -> std::result::Result<&CFType, AXError> {
        let index = KEYS.iter().position(|k| *k == key).ok_or(AXError::AttributeUnsupported)?;
        self.0[index].as_deref().map_err(|error| *error)
    }
    fn string(&self, key: &str) -> Option<String> {
        let s = self.get(key).ok()?.downcast_ref::<CFString>()?.to_string();
        (!s.trim().is_empty()).then_some(s)
    }
    fn flag(&self, key: &str) -> Option<bool> {
        Some(self.get(key).ok()?.downcast_ref::<CFBoolean>()?.as_bool())
    }
    fn number(&self, key: &str) -> Option<i64> {
        self.get(key).ok()?.downcast_ref::<CFNumber>()?.as_i64()
    }
    fn area(&self) -> Option<Area> {
        let pos = self.get("AXPosition").ok()?.downcast_ref::<AXValue>()?;
        let size = self.get("AXSize").ok()?.downcast_ref::<AXValue>()?;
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
    fn children(&self, key: &str) -> Vec<Held> {
        let Some(array) = self.get(key).ok().and_then(|value| value.downcast_ref::<CFArray>()) else {
            return Vec::new();
        };
        let count = usize::try_from(array.count()).unwrap_or(0).min(4096);
        (0..count).filter_map(|i| retained(array, i)?.downcast::<Ax>().ok()).collect()
    }
    /// Los que se ven, si el control lo distingue. En una web, todos.
    fn inside(&self, web: bool) -> Vec<Held> {
        let visible = if web { Vec::new() } else { self.children("AXVisibleChildren") };
        if visible.is_empty() {
            self.children("AXChildren")
        } else {
            visible
        }
    }
    fn kind(&self) -> String {
        self.string("AXRole").unwrap_or_default()
    }
    /// `None` si no se sabe: entonces se trata como si lo fuera.
    fn password(&self) -> Option<bool> {
        let kind = self.kind();
        if kind == "AXSecureTextField" {
            return Some(true);
        }
        if kind.is_empty() {
            return None;
        }
        match self.get("AXSubrole") {
            Ok(v) => v
                .downcast_ref::<CFString>()
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
                .map(|s| s == "AXSecureTextField"),
            Err(AXError::AttributeUnsupported | AXError::NoValue) => Some(false),
            Err(_) => None,
        }
    }
    fn role(&self) -> Role {
        match self.kind().as_str() {
            "AXButton" | "AXMenuButton" => Role::Button,
            "AXTextField" | "AXSecureTextField" | "AXTextArea" | "AXComboBox" => Role::Field,
            "AXCheckBox" => Role::Check,
            "AXRadioButton" => Role::Radio,
            "AXLink" => Role::Link,
            "AXStaticText" => Role::Text,
            "AXPopUpButton" => Role::Popup,
            "AXMenuItem" | "AXRow" => Role::Item,
            _ => Role::Other,
        }
    }
}

fn retained(array: &CFArray, index: usize) -> Option<CFRetained<CFType>> {
    // El array contiene objetos CF prestados. Se retienen antes de soltarlo.
    unsafe { array.value_at_index(index as isize).cast::<CFType>().as_ref() }.map(Type::retain)
}

/// Los atributos que faltan llegan como un valor que lleva dentro el error.
fn known(value: CFRetained<CFType>) -> std::result::Result<CFRetained<CFType>, AXError> {
    let mut error = AXError::NoValue;
    if let Some(v) = value.downcast_ref::<AXValue>() {
        // Solo escribe si dentro hay un AXError.
        if unsafe { v.value(AXValueType::AXError, NonNull::from(&mut error).cast()) } {
            return Err(error);
        }
    }
    Ok(value)
}

/// Une los textos de dentro, que es donde muchas webs ponen el nombre de sus enlaces.
fn text_inside(facts: &Facts) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut size = 0;
    let mut stack = facts.inside(true);
    stack.reverse();
    for _ in 0..60 {
        let Some(e) = stack.pop() else { break };
        if timeout(&e).is_err() {
            break;
        }
        let facts = Facts::of(&e);
        if facts.password() != Some(false) || facts.flag("AXHidden") == Some(true) {
            continue;
        }
        let own = match facts.kind().as_str() {
            "AXStaticText" => facts.string("AXValue").or_else(|| facts.string("AXTitle")),
            "AXTextField" | "AXTextArea" | "AXComboBox" => continue,
            _ => facts.string("AXTitle").or_else(|| facts.string("AXDescription")),
        };
        if let Some(own) = own {
            let own = own.trim().to_string();
            if parts.last() != Some(&own) {
                size += own.chars().count();
                parts.push(own);
            }
            if size > NAME {
                break;
            }
            continue;
        }
        stack.extend(facts.inside(true).into_iter().rev());
    }
    parts.join(" ")
}

/// Un elemento, siempre leído igual: su nombre sirve para saber si sigue siendo el mismo.
fn element(facts: &Facts, area: Area) -> Element {
    let (role, password) = (facts.role(), facts.password());
    let (name, value) = labels(password, || {
        let value = facts.string("AXValue");
        if role == Role::Text {
            let title = facts.string("AXTitle").or_else(|| facts.string("AXDescription"));
            return match title {
                Some(title) => (title, value),
                None => (value.unwrap_or_default(), None),
            };
        }
        let labelled = || {
            let label = Facts::of(&facts.get("AXTitleUIElement").ok()?.downcast_ref::<Ax>()?.retain());
            let text = label.string("AXValue").or_else(|| label.string("AXTitle"));
            text.or_else(|| Some(text_inside(&label)).filter(|text| !text.is_empty()))
        };
        // Lo de dentro de un campo es lo escrito en él, no su nombre.
        let inside = || {
            (!matches!(role, Role::Field | Role::Popup | Role::Other))
                .then(|| text_inside(facts))
                .filter(|text| !text.is_empty())
        };
        let name = facts
            .string("AXTitle")
            .or_else(labelled)
            .or_else(|| facts.string("AXDescription"))
            .or_else(inside)
            .or_else(|| facts.string("AXPlaceholderValue"))
            .or_else(|| facts.string("AXHelp").filter(|_| role != Role::Other))
            .unwrap_or_default();
        (name, value)
    });
    Element {
        role,
        name: tidy(&name),
        value,
        area,
        enabled: facts.flag("AXEnabled").unwrap_or(role != Role::Field),
        password: password.unwrap_or(true),
        chosen: facts.flag("AXSelected") == Some(true)
            || matches!(role, Role::Check | Role::Radio | Role::Button)
                && (facts.number("AXValue") == Some(1) || facts.flag("AXValue") == Some(true)),
        open: facts.flag("AXExpanded"),
        ..Default::default()
    }
}

fn tidy(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(NAME).collect()
}

/// Los controles de la última lista, para encontrarlos otra vez aunque se muevan.
#[derive(Default)]
struct Known {
    items: HashMap<u64, Held>,
    keys: HashMap<Held, u64>,
    last: u64,
}
// Una referencia de accesibilidad es un objeto CF inmutable y se puede usar desde cualquier hilo.
unsafe impl Send for Known {}

fn table() -> MutexGuard<'static, Known> {
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);
    KNOWN.lock().unwrap_or_else(|e| e.into_inner())
}

impl Known {
    fn key(&self, e: &Held) -> u64 {
        self.keys.get(e).copied().unwrap_or(0)
    }
    /// Se queda solo con los de esta lista, y a los que ya conocía les deja su clave.
    fn replace(&mut self, seen: Vec<Held>) -> Vec<u64> {
        let old = std::mem::take(&mut self.keys);
        self.items.clear();
        seen.into_iter()
            .map(|e| {
                let key = self.keys.get(&e).or_else(|| old.get(&e)).copied().unwrap_or_else(|| {
                    self.last += 1;
                    self.last
                });
                self.keys.insert(e.clone(), key);
                self.items.insert(key, e);
                key
            })
            .collect()
    }
}

fn held(e: &Element) -> Result<Held> {
    let held = table().items.get(&e.key).cloned().context(AGAIN)?;
    // Una web ocupada tarda más en contestar que un punto suelto.
    if unsafe { held.set_messaging_timeout(1.0) } != AXError::Success {
        bail!(AGAIN)
    }
    Ok(held)
}
pub(super) fn refresh(known: &Element) -> Result<Option<Element>> {
    let Ok(held) = held(known) else { return Ok(None) };
    let facts = Facts::of(&held);
    let Some(area) = facts.area() else { return Ok(None) };
    Ok(Some(Element { key: known.key, ..element(&facts, area) }))
}
pub(super) fn reveal(known: &Element) -> Result<()> {
    // Si no sabe desplazarse, el clic ya comprueba si se ve.
    let _ = unsafe { held(known)?.perform_action(&CFString::from_str("AXScrollToVisible")) };
    Ok(())
}
pub(super) fn press(known: &Element) -> Result<()> {
    let held = held(known)?;
    let status = if known.role == Role::Field {
        unsafe { held.set_attribute_value(&CFString::from_str("AXFocused"), CFBoolean::new(true)) }
    } else {
        unsafe { held.perform_action(&CFString::from_str("AXPress")) }
    };
    // Al abrir otra página, el control puede desaparecer antes de contestar.
    if !matches!(status, AXError::Success | AXError::CannotComplete) {
        bail!("Ese control no se deja usar. Prueba con otro o mira con «look».")
    }
    Ok(())
}

/// Espera a que la página termine de cargar. El navegador prepara la lectura la
/// primera vez que se le pide, así que al principio puede salir vacía.
fn loaded(area: &Ax, end: Instant) -> Facts {
    loop {
        let facts = Facts::of(area);
        let loading = copy(area, "AXLoaded")
            .is_ok_and(|v| v.downcast_ref::<CFBoolean>().is_some_and(|loaded| !loaded.as_bool()));
        if (!loading && !facts.children("AXChildren").is_empty()) || Instant::now() >= end {
            return facts;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Lee la página entera en el orden en que está escrita.
fn read_web(job: &Read, area: &Held, items: &mut Vec<Element>, seen: &mut Vec<Option<Held>>) -> Result<(String, String)> {
    let facts = loaded(area, Instant::now() + Duration::from_secs(4));
    let url = facts.get("AXURL").ok().and_then(|v| v.downcast_ref::<CFURL>().map(|url| url.string().to_string()));
    let title = facts.string("AXTitle").or_else(|| facts.string("AXDescription")).unwrap_or_default();
    let none: Rc<str> = "".into();
    let start = items.len();
    // Cada uno con su padre y con el texto que ya se ha leído de él.
    let mut stack: Vec<(Held, usize, Rc<str>)> =
        facts.inside(true).into_iter().rev().map(|e| (e, 0, none.clone())).collect();
    let (mut parent, mut last_parent) = (0, 0);
    while let Some((e, group, covered)) = stack.pop() {
        if job.done() || items.len() - start > 5000 {
            job.output.lock().unwrap().incomplete = true;
            break;
        }
        timeout(&e)?;
        let facts = Facts::of(&e);
        if facts.flag("AXHidden") == Some(true) {
            continue;
        }
        let (kind, role) = (facts.kind(), facts.role());
        parent += 1;
        let mut covered = covered;
        let place = facts.area().unwrap_or_default();
        if role == Role::Text {
            let text = tidy(&element(&facts, place).name);
            if text.is_empty() || covered.contains(&text) {
                continue;
            }
            // La etiqueta de una opción suele repetirse a su lado.
            if items[start..].last().is_some_and(|e| (e.role != Role::Text || e.heading > 0) && e.name.contains(&text)) {
                continue;
            }
            // Un párrafo con negritas llega a trozos.
            if last_parent == group && group > 0 {
                if let Some(last) = items.last_mut().filter(|last| {
                    last.role == Role::Text && last.heading == 0 && last.name.chars().count() < NAME
                }) {
                    last.name = format!("{} {text}", last.name);
                    continue;
                }
            }
            last_parent = group;
            items.push(Element { role, name: text, area: place, enabled: true, ..Default::default() });
            seen.push(None);
            continue;
        }
        if kind == "AXHeading" {
            let name = tidy(&text_inside(&facts));
            let name = if name.is_empty() { facts.string("AXTitle").unwrap_or_default() } else { name };
            if !name.is_empty() && !covered.contains(&name) {
                let heading = facts.number("AXValue").unwrap_or(2).clamp(1, 6) as u8;
                covered = name.as_str().into();
                items.push(Element { role: Role::Text, name, area: place, heading, enabled: true, ..Default::default() });
                seen.push(None);
            }
        } else if role != Role::Other && kind != "AXRow" {
            let found = element(&facts, place);
            covered = found.name.as_str().into();
            let ends = role != Role::Link || found.password;
            items.push(found);
            seen.push(Some(e));
            if ends {
                continue;
            }
        }
        stack.extend(facts.inside(true).into_iter().rev().map(|e| (e, parent, covered.clone())));
    }
    Ok((url.unwrap_or_default(), title))
}

/// El control al que pertenece lo que hay en un punto: en una web, bajo el ratón
/// está el texto de un enlace y no el enlace.
fn owner(e: Held) -> (Held, u64) {
    let key = table().key(&e);
    if key > 0 {
        return (e, key);
    }
    let first = Facts::of(&e);
    if first.password() != Some(false) || !matches!(first.role(), Role::Text | Role::Other) {
        return (e, 0);
    }
    let mut current = e.clone();
    for _ in 0..8 {
        let Some(parent) = related(&current, "AXParent") else { break };
        if timeout(&parent).is_err() {
            break;
        }
        let key = table().key(&parent);
        if key > 0 {
            return (parent, key);
        }
        let facts = Facts::of(&parent);
        if matches!(facts.kind().as_str(), "" | "AXWebArea" | "AXWindow" | "AXScrollArea") {
            break;
        }
        if !matches!(facts.role(), Role::Text | Role::Other) {
            return (parent, 0);
        }
        current = parent;
    }
    (e, 0)
}

pub(super) fn read(job: &Read, id: Id) -> Result<()> {
    let app = unsafe { Ax::new_application(id.0 as i32) };
    timeout(&app)?;
    let list = matches!(job.query, Query::List);
    let mut stack = Vec::new();
    match job.query {
        Query::List => {
            enable(&app, id.0);
            let window = related(&app, "AXFocusedWindow").context(AGAIN)?;
            timeout(&window)?;
            stack = Facts::of(&window).inside(false);
            stack.reverse();
        }
        Query::Focus => {
            let Some(e) = related(&app, "AXFocusedUIElement") else { return Ok(()) };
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
            let mut found = unsafe { CFRetained::from_raw(NonNull::new(ptr.cast_mut()).context(AGAIN)?) };
            let mut pid = 0;
            let ours = unsafe { found.pid(NonNull::from(&mut pid)) } == AXError::Success
                && pid as u32 == std::process::id();
            // La flecha de Nova va encima de todo, pero deja pasar el clic a lo que hay debajo.
            if ours && !covered(x, y)? {
                let mut ptr = std::ptr::null();
                if unsafe { app.copy_element_at_position(x as f32, y as f32, NonNull::from(&mut ptr)) }
                    != AXError::Success
                {
                    bail!(AGAIN)
                }
                found = unsafe { CFRetained::from_raw(NonNull::new(ptr.cast_mut()).context(AGAIN)?) };
            }
            stack.push(found);
        }
        Query::Foreground => return Ok(()),
    }
    // Lo que no es una web se lee en el tiempo de siempre.
    let soon = Instant::now() + Duration::from_millis(1500);
    let mut webs: Vec<(Held, Area)> = Vec::new();
    let mut small = false;
    let (mut items, mut seen) = (Vec::new(), Vec::new());
    loop {
        let Some(e) = stack.pop() else {
            // Una web grande se lee entera. Las pequeñas, como un correo, con lo demás.
            let size = |a: &Area| u64::from(a.width) * u64::from(a.height);
            let main = webs.iter().max_by_key(|(_, area)| size(area));
            if let Some((web, _)) = main.filter(|(_, area)| size(area) * 5 >= size(&job.bounds) * 2) {
                let first = items.len();
                let (url, title) = read_web(job, web, &mut items, &mut seen)?;
                let keys = table().replace(seen.iter().flatten().cloned().collect());
                let mut keys = keys.into_iter();
                for (item, held) in items.iter_mut().zip(&seen) {
                    item.key = if held.is_some() { keys.next().unwrap_or(0) } else { 0 };
                }
                let mut out = job.output.lock().unwrap();
                out.page = Some(PageInfo { url, title, first });
                out.items = items;
                return Ok(());
            }
            if small || webs.is_empty() {
                break;
            }
            small = true;
            for (web, _) in webs.drain(..) {
                stack.extend(Facts::of(&web).inside(false).into_iter().rev());
            }
            continue;
        };
        if job.done() || (list && Instant::now() >= soon) {
            job.output.lock().unwrap().incomplete = true;
            if webs.is_empty() || small {
                break;
            }
            stack.clear();
            continue;
        }
        timeout(&e)?;
        let mut pid = 0;
        if unsafe { e.pid(NonNull::from(&mut pid)) } != AXError::Success {
            bail!(AGAIN)
        }
        if pid as u32 != id.0 {
            if pid as u32 == std::process::id() {
                if !list {
                    job.push(Element::own());
                }
                continue;
            }
            // El Dock, la barra de menús u otra ventana: se puede pulsar si no está protegida.
            // Safari puede leer sus páginas desde otro proceso.
            let other = NSRunningApplication::runningApplicationWithProcessIdentifier(pid);
            let name = other.and_then(|app| app.localizedName()).map(|s| s.to_string()).unwrap_or_default();
            if is_password_manager(&name) {
                if !list {
                    job.push(Element::own());
                }
                continue;
            }
        }
        let (e, key) = if matches!(job.query, Query::At(..)) { owner(e) } else { (e.clone(), table().key(&e)) };
        let facts = Facts::of(&e);
        if list && facts.flag("AXHidden") == Some(true) {
            continue;
        }
        let (role, password) = (facts.role(), facts.password());
        if list && !small && facts.kind() == "AXWebArea" {
            if let Some(area) = facts.area().and_then(|area| intersection(area, job.bounds)) {
                webs.push((e, area));
            }
            continue;
        }
        if list && password != Some(true) && !(password.is_none() && role == Role::Field) {
            stack.extend(facts.inside(false).into_iter().rev());
        }
        let area = match facts.area() {
            Some(a) => a,
            None if list => continue,
            None => job.bounds,
        };
        if list && intersection(area, job.bounds).is_none() {
            continue;
        }
        let found = element(&facts, area);
        if list {
            // Si luego aparece una web, de lo que la rodea solo interesan los controles.
            if !matches!(role, Role::Text | Role::Other) {
                items.push(found.clone());
                seen.push(Some(e));
            }
            job.push(found);
        } else {
            job.push(Element { key, ..found });
        }
    }
    Ok(())
}

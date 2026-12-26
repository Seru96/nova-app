// Adaptado de DeskDive (MIT), 2320d68f77058261735b6211170a01c660d8c362.
use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};

#[cfg(windows)]
#[path = "win.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod platform;

#[derive(Clone, Copy)]
enum Query {
    List,
    At(i32, i32),
    Focus,
    Foreground,
}
type Id = (u32, usize);
/// En el Mac la lista incluye la página web entera, que puede tardar en cargar.
const LIST_MS: u64 = if cfg!(target_os = "macos") { 12_000 } else { 1_500 };
struct Read {
    query: Query,
    end: Instant,
    output: Arc<Mutex<Elements>>,
    bounds: Area,
}
impl Read {
    fn done(&self) -> bool {
        Instant::now() >= self.end
    }
    fn push(&self, mut e: Element) {
        if matches!(self.query, Query::List) {
            let Some(area) = intersection(e.area, self.bounds) else { return };
            e.area = area;
        }
        self.output.lock().unwrap().items.push(e)
    }
    /// Antes de leer: qué ventana es, y que no sea de Nova ni esté protegida.
    fn gate(&mut self) -> Result<Id> {
        let id = platform::foreground()?;
        let target = match self.query {
            // Un menú, la barra de tareas o el escritorio no son la ventana activa.
            Query::At(x, y) => platform::window_at(x, y).unwrap_or(id),
            _ => id,
        };
        if id.0 == std::process::id() || target.0 == std::process::id() {
            bail!(OWN)
        }
        let mut out = self.output.lock().unwrap();
        out.id = id;
        if matches!(self.query, Query::Foreground) {
            return Ok(id);
        }
        let windows = xcap::Window::all()?;
        let known = windows
            .iter()
            .find(|w| w.pid().ok() == Some(target.0) && w.id().ok().map(|n| n as usize) == Some(target.1));
        let (app, title) = match known {
            Some(w) => {
                self.bounds = Area { x: w.x()?, y: w.y()?, width: w.width()?, height: w.height()? };
                (w.app_name()?, w.title()?)
            }
            None => {
                // Un menú no sale en la lista, pero su programa sí.
                let app = windows.iter().find(|w| w.pid().ok() == Some(target.0)).and_then(|w| w.app_name().ok());
                let (title, bounds) = platform::describe(target)?;
                self.bounds = bounds;
                (app.unwrap_or_default(), title)
            }
        };
        if is_password_manager(&app) || is_password_manager(&title) {
            bail!("Ventana protegida.")
        }
        out.app = app;
        out.window = title;
        Ok(id)
    }
}

pub struct Native;
/// Un punto o el foco que no se dejan leer salen vacíos: decide lo que ya decidía antes.
/// Lo que sí se sabe, que la ventana es de Nova o está protegida, se respeta igual.
fn query(query: Query) -> Result<Elements> {
    #[cfg(target_os = "macos")]
    super::super::permissions::accessible()?;
    static LIST: AtomicBool = AtomicBool::new(false);
    static POINT: AtomicBool = AtomicBool::new(false);
    let list = matches!(query, Query::List);
    let (busy, ms) = if list { (&LIST, LIST_MS) } else { (&POINT, 300) };
    let end = Instant::now() + Duration::from_millis(ms);
    let output = Arc::new(Mutex::new(Elements::default()));
    let mut read = Read { query, end, output: output.clone(), bounds: Area { x: 0, y: 0, width: 0, height: 0 } };
    let id = read.gate()?;
    let copy = || output.lock().unwrap().clone();
    let unread = || {
        if matches!(query, Query::At(x, y) if platform::covered(x, y)?) {
            bail!("Nova no puede actuar sobre su propia ventana ni sobre una protegida.")
        }
        Ok(Elements { items: Vec::new(), ..copy() })
    };
    if matches!(query, Query::Foreground) {
        return Ok(copy());
    }
    if busy.swap(true, Ordering::AcqRel) {
        if list {
            bail!("Accesibilidad ocupada. Vuelve a mirar.")
        }
        return unread();
    }
    struct Slot(&'static AtomicBool);
    impl Drop for Slot {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release)
        }
    }
    let slot = Slot(busy);
    let (send, recv) = mpsc::channel();
    std::thread::Builder::new().name("Nova accesibilidad".into()).spawn(move || {
        let result = platform::read(&read, id);
        drop(slot);
        let _ = send.send(result);
    })?;
    let result = recv.recv_timeout(end.saturating_duration_since(Instant::now()));
    if platform::foreground()? != id {
        bail!(AGAIN)
    }
    let mut out = copy();
    let complete = matches!(result, Ok(Ok(()))) && !out.incomplete;
    if !list {
        let forbidden = out.items.iter().any(|e| e.own || e.password);
        return if complete || forbidden { Ok(out) } else { unread() };
    }
    if let (Ok(Err(error)), true) = (result, out.items.is_empty()) {
        return Err(error);
    }
    out.incomplete = !complete;
    Ok(out)
}
impl ElementSource for Native {
    fn apps(&self) -> Vec<App> {
        let mut apps = platform::apps();
        apps.retain(|app| {
            app.id.0 != std::process::id() && !is_password_manager(&app.name) && !is_password_manager(&app.alias)
        });
        apps
    }
    fn activate(&self, id: Id) -> Result<()> {
        platform::activate(id)
    }
    fn list(&self, _: bool) -> Result<Elements> {
        let mut list = query(Query::List)?;
        if list.page.is_none() {
            list.prioritize();
        }
        Ok(list)
    }
    fn at(&self, x: i32, y: i32) -> Result<Option<Element>> {
        Ok(query(Query::At(x, y))?.items.pop())
    }
    fn focused(&self) -> Result<Option<Element>> {
        Ok(query(Query::Focus)?.items.pop())
    }
    fn foreground(&self) -> Result<Id> {
        Ok(query(Query::Foreground)?.id)
    }
    fn restore(&self, id: Id) -> Result<bool> {
        if self.foreground().ok() == Some(id) {
            return Ok(true);
        }
        platform::activate(id)?;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(30));
            if self.foreground().ok() == Some(id) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    #[cfg(target_os = "macos")]
    fn secure(&self) -> bool {
        platform::secure()
    }
    #[cfg(target_os = "macos")]
    fn refresh(&self, e: &Element) -> Result<Option<Element>> {
        platform::refresh(e)
    }
    #[cfg(target_os = "macos")]
    fn reveal(&self, e: &Element) -> Result<()> {
        platform::reveal(e)
    }
    #[cfg(target_os = "macos")]
    fn press(&self, e: &Element) -> Result<()> {
        platform::press(e)
    }
}

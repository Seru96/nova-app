//! Control de pantalla nativo: captura, ratón y teclado como una herramienta
//! más del bucle recursivo.
//!
//! El diseño toma ideas de Freefall (MIT): captura solo cuando hace falta,
//! veredictos de seguridad antes de actuar y pausa si el usuario toma el ratón.

pub mod aim;
mod control;
mod front;
pub mod elements;
mod guard;
mod screen_model;
mod visibility;
pub(crate) mod web;
pub use guard::Request;
pub(crate) use screen_model::ScreenModel;
pub mod capture;
pub mod input;
pub mod panic_key;
pub mod permissions;
pub mod pointer;
pub mod safety;

use crate::model_engine::ImageData;
use crate::settings::{ComputerMode, ComputerSettings};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use capture::{difference, Area, Frame, ScreenSource, View};
use image::GrayImage;
use input::{InputBackend, MouseButton};
use pointer::Cue;
pub use pointer::{NoOverlay, Overlay};
use safety::Verdict;
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Si el ratón se ha alejado más de esto, lo ha movido el usuario.
const USER_MOVED: i32 = 40;
/// Menos cambio que esto entre capturas es ruido: un cursor, un reloj.
const SAME_SCREEN: f64 = 0.0008;
const MAX_REJECTIONS: usize = 8;
const SETTLE_STEP: Duration = Duration::from_millis(200);
const SETTLE_STEPS: u32 = 8;
const DRAG_STEP: Duration = Duration::from_millis(15);
const DRAG_STEPS: i32 = 12;
/// Lo que tarda la flecha de Nova en desaparecer de la pantalla.
const CLEAR_DELAY: Duration = Duration::from_millis(60);

fn default_amount() -> i32 {
    5
}

/// Acciones que el modelo puede pedir. Las coordenadas van de 0 a 1000 en
/// cada eje, sea cual sea la resolución.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Look {
        #[serde(default)]
        monitor: Option<usize>,
    },
    Move {
        x: i32,
        y: i32,
    },
    Click {
        x: i32,
        y: i32,
        target: String,
    },
    DoubleClick {
        x: i32,
        y: i32,
        target: String,
    },
    RightClick {
        x: i32,
        y: i32,
        target: String,
    },
    TypeText {
        text: String,
        target: String,
    },
    KeyCombo {
        keys: String,
        #[serde(default)]
        target: String,
    },
    Drag {
        x: i32,
        y: i32,
        to_x: i32,
        to_y: i32,
        target: String,
    },
    Scroll {
        x: i32,
        y: i32,
        direction: ScrollDirection,
        #[serde(default = "default_amount")]
        amount: i32,
    },
    /// Sigue leyendo una página web.
    More,
    /// Busca en toda la página web.
    Find {
        text: String,
    },
    Wait {
        #[serde(default)]
        seconds: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

impl Action {
    /// Punto donde ocurre, en la rejilla 0–1000.
    pub fn point(&self) -> Option<(i32, i32)> {
        match *self {
            Self::Move { x, y }
            | Self::Click { x, y, .. }
            | Self::DoubleClick { x, y, .. }
            | Self::RightClick { x, y, .. }
            | Self::Drag { x, y, .. }
            | Self::Scroll { x, y, .. } => Some((x, y)),
            Self::Look { .. }
            | Self::TypeText { .. }
            | Self::KeyCombo { .. }
            | Self::More
            | Self::Find { .. }
            | Self::Wait { .. } => None,
        }
    }

    /// Lo que hay que acertar con el ratón, si es algo concreto.
    fn aimed_at(&mut self) -> Option<(&mut i32, &mut i32, &str)> {
        match self {
            Self::Click { x, y, target }
            | Self::DoubleClick { x, y, target }
            | Self::RightClick { x, y, target } => Some((x, y, target.as_str())),
            _ => None,
        }
    }

    /// Quien elige por número puede no decir qué es: vale el nombre del control.
    fn name_target(&mut self, name: &str) -> Result<()> {
        if let Self::Click { target, .. }
        | Self::DoubleClick { target, .. }
        | Self::RightClick { target, .. }
        | Self::TypeText { target, .. } = self
        {
            if target.trim().is_empty() {
                if name.trim().is_empty() {
                    bail!("Ese control no tiene nombre. Di en «target» qué es.");
                }
                *target = name.into();
            }
        }
        Ok(())
    }

    pub fn touches(&self) -> bool {
        !matches!(self, Self::Look { .. } | Self::More | Self::Find { .. } | Self::Wait { .. })
    }

    /// Frase corta para el árbol, el indicador y las peticiones de permiso.
    pub fn describe(&self) -> String {
        match self {
            Self::Look { .. } => "Mirar la pantalla".into(),
            Self::Move { .. } => "Mover el ratón".into(),
            Self::Click { target, .. } => format!("Clic en {target}"),
            Self::DoubleClick { target, .. } => format!("Doble clic en {target}"),
            Self::RightClick { target, .. } => format!("Clic derecho en {target}"),
            Self::TypeText { text, target } => {
                let short: String = text.chars().take(120).collect();
                let ellipsis = if short.len() < text.len() { "…" } else { "" };
                format!("Escribir «{short}{ellipsis}» en {target}")
            }
            Self::KeyCombo { keys, target } if target.is_empty() => format!("Pulsar {keys}"),
            Self::KeyCombo { keys, target } => format!("Pulsar {keys} en {target}"),
            Self::Drag { target, .. } => format!("Arrastrar {target}"),
            Self::Scroll { direction, .. } => format!(
                "Desplazar hacia {}",
                match direction {
                    ScrollDirection::Up => "arriba",
                    ScrollDirection::Down => "abajo",
                    ScrollDirection::Left => "la izquierda",
                    ScrollDirection::Right => "la derecha",
                }
            ),
            Self::More => "Seguir leyendo la página".into(),
            Self::Find { text } => format!("Buscar «{text}» en la página"),
            Self::Wait { .. } => "Esperar".into(),
        }
    }
}

/// Resultado de buscar algo en una zona ampliada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sighting {
    /// Centro del elemento, de 0 a 1000 sobre la zona.
    At(i32, i32),
    /// No está; lo más parecido es esto otro.
    Other(String),
    /// No se ha comprobado: vale el punto que dio el modelo.
    Unchecked,
}

/// Lo que la sesión necesita del exterior: preguntar y enseñar.
#[async_trait]
pub trait Supervisor: Send + Sync {
    /// Error si el usuario dice que no.
    async fn approve(&self, question: &str, detail: &str) -> Result<()>;
    /// Segunda mirada antes de pulsar, sobre la zona ampliada.
    async fn locate(&self, _target: &str, _zoomed: ImageData) -> Sighting {
        Sighting::Unchecked
    }
    fn frame(&self, frame: &Frame, action: &Action, dry_run: bool);
    /// Lo que ha pedido el usuario.
    fn task(&self) -> Option<&str> {
        None
    }
    /// Abre una aplicación que está cerrada.
    async fn launch(&self, app: &str) -> Result<()> {
        bail!("«{app}» no está abierta.")
    }
}

#[derive(Debug)]
pub struct Observation {
    pub text: String,
    /// `None` si la pantalla no ha cambiado desde la última imagen.
    pub image: Option<ImageData>,
}

/// Algo que se ha buscado de cerca y no estaba.
struct Rejection {
    target: String,
    view: View,
    /// Cómo era la zona. Si cambia, se vuelve a mirar.
    print: GrayImage,
}

const UNWATCHED: &str = "No se puede vigilar la tecla Esc, así que el control real queda desactivado.";

struct Session {
    run_id: String,
    /// Cancelar esto para el objetivo entero.
    run: CancellationToken,
    /// Apaga la vigilancia de `Esc`.
    watch: CancellationToken,
    /// Se vigila la tecla Esc.
    watched: bool,
    /// Ya se ha comprobado que puede usar el ratón y el teclado.
    live: bool,
    actions: u32,
    /// La aplicación que se está usando.
    working: Option<front::Working>,
    /// Ya se ha decidido qué poner delante la primera vez.
    faced: bool,
    monitor: Option<usize>,
    area: Option<Area>,
    seen: Option<GrayImage>,
    last: elements::Elements,
    /// La web que se está usando, si la hay.
    page: Option<web::PageView>,
    /// El número que tiene cada control mientras exista.
    numbers: std::collections::HashMap<u64, usize>,
    /// Lo último que se ha usado de la página.
    used: Option<u64>,
    /// Cada control pulsado en esta página, y cómo estaba la página entonces.
    used_before: Vec<(u64, u64)>,
    /// Controles para los que el usuario ha dicho que no.
    refused: std::collections::HashSet<u64>,
    base: usize,
    count: usize,
    grant: Option<elements::Grant>,
    vision: bool,
    window: usize,
    rejections: Vec<Rejection>,
    mouse: Option<(i32, i32)>,
    /// Dónde está la flecha de Nova, en la rejilla 0–1000.
    pointer: Option<(i32, i32)>,
}

pub struct ComputerControl {
    screen: Arc<dyn ScreenSource>,
    input: Arc<dyn InputBackend>,
    overlay: Arc<dyn Overlay>,
    /// Una sola sesión a la vez, y dentro de ella una acción a la vez.
    session: tokio::sync::Mutex<Option<Session>>,
    /// Copia accesible sin esperar, para poder parar a mitad de una acción.
    stopper: Mutex<Option<CancellationToken>>,
    pressing_escape: Arc<AtomicBool>,
    watch_escape: bool,
    visibility: visibility::Visibility,
    source: Arc<dyn elements::ElementSource>,
    hide: Box<dyn Fn() -> Result<()> + Send + Sync>,
}

impl ComputerControl {
    pub fn new(screen: Arc<dyn ScreenSource>, input: Arc<dyn InputBackend>, overlay: Arc<dyn Overlay>) -> Self {
        Self {
            screen,
            input,
            overlay,
            session: tokio::sync::Mutex::new(None),
            stopper: Mutex::new(None),
            pressing_escape: Arc::default(),
            watch_escape: !cfg!(test),
            visibility: Default::default(),
            source: Arc::new(elements::Empty),
            hide: Box::new(|| Ok(())),
        }
    }

    pub fn desktop(mut self, app: tauri::AppHandle) -> Self {
        use tauri::Manager;
        #[cfg(any(windows, target_os = "macos"))]
        {
            self.source = Arc::new(elements::Native);
        }
        self.visibility.app = Some(app.clone());
        self.hide = Box::new(move || {
            if let Some(window) = app.get_webview_window("main") {
                window.hide()?;
            }
            Ok(())
        });
        self
    }

    /// Para el objetivo que esté usando la pantalla.
    pub fn stop(&self) {
        if let Some(run) = self.stopper.lock().unwrap().as_ref() {
            run.cancel();
        }
    }

    /// Cierra la sesión del objetivo que acaba de terminar.
    pub async fn release(&self, run_id: &str) {
        let mut slot = self.session.lock().await;
        if slot.as_ref().is_none_or(|session| session.run_id != run_id) {
            return;
        }
        if let Some(session) = slot.take() {
            session.watch.cancel();
        }
        self.come_back();
        self.visibility.chosen.store(false, Ordering::SeqCst);
        *self.stopper.lock().unwrap() = None;
        self.overlay.close();
    }

    fn open_session(&self, run_id: &str, run: &CancellationToken, settings: &ComputerSettings) -> Result<Session> {
        let live = settings.mode == ComputerMode::Live;
        permissions::request(live)?;
        let watch = CancellationToken::new();
        let mut watched = true;
        if self.watch_escape {
            let (pressing, target) = (Arc::clone(&self.pressing_escape), run.clone());
            let watching =
                panic_key::watch(watch.clone(), move || pressing.load(Ordering::SeqCst), move || target.cancel());
            // Sin freno de emergencia no se toca nada.
            watched = watching;
            if live && !watched {
                bail!(UNWATCHED);
            }
        }
        *self.stopper.lock().unwrap() = Some(run.clone());
        Ok(Session {
            run_id: run_id.into(),
            run: run.clone(),
            watch,
            watched,
            live,
            actions: 0,
            working: None,
            faced: false,
            monitor: None,
            area: None,
            seen: None,
            last: Default::default(),
            page: None,
            numbers: Default::default(),
            used: None,
            used_before: Vec::new(),
            refused: Default::default(),
            base: 1,
            count: 0,
            grant: None,
            vision: true,
            window: usize::MAX,
            rejections: Vec::new(),
            mouse: None,
            pointer: None,
        })
    }

    async fn blocking<T: Send + 'static>(
        &self,
        action: impl FnOnce(&dyn InputBackend) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let input = Arc::clone(&self.input);
        tokio::task::spawn_blocking(move || action(&*input)).await.context("la acción ha fallado")?
    }

    async fn capture(&self, monitor: Option<usize>, settings: &ComputerSettings) -> Result<Frame> {
        let (screen, hide) = (Arc::clone(&self.screen), settings.hide_password_managers);
        tokio::task::spawn_blocking(move || screen.capture(monitor, hide)).await.context("la captura ha fallado")?
    }

    pub async fn run(
        &self,
        action: Action,
        settings: &ComputerSettings,
        run_id: &str,
        run: &CancellationToken,
        supervisor: &dyn Supervisor,
    ) -> Result<Observation> {
        self.run_request(
            Request { action, number: None, field: None, vision: true, window: usize::MAX, app: None },
            settings,
            run_id,
            run,
            supervisor,
        )
        .await
    }

    pub async fn run_request(
        &self,
        request: Request,
        settings: &ComputerSettings,
        run_id: &str,
        run: &CancellationToken,
        supervisor: &dyn Supervisor,
    ) -> Result<Observation> {
        if settings.mode == ComputerMode::Off {
            bail!("El control de pantalla está desactivado en Ajustes.");
        }
        let mut slot = self.session.lock().await;
        if slot.as_ref().is_some_and(|session| session.run_id != run_id) {
            bail!("Otro objetivo está usando la pantalla. Espera a que termine.");
        }
        if slot.is_none() {
            if cfg!(target_os = "macos") && !request.vision && settings.mode == ComputerMode::DryRun {
                permissions::request(true)?;
            }
            *slot = Some(self.open_session(run_id, run, settings)?);
            if settings.overlay {
                self.overlay.prepare();
            }
        }
        self.step_aside().await?;
        let session = slot.as_mut().context("sesión de pantalla cerrada")?;
        if settings.mode == ComputerMode::Live && !session.live {
            // Empezó en simulación y el usuario acaba de dejar que actúe.
            permissions::request(true)?;
            if !session.watched {
                bail!(UNWATCHED);
            }
            session.live = true;
        }
        session.vision = request.vision;
        let work = async {
            let before = self.face(session, &request, supervisor).await?;
            let mut seen = self.perform(session, &request, settings, supervisor).await?;
            let after = self.note_front(session).await;
            seen.text = format!("{before}{after}{}", seen.text);
            Ok(seen)
        };
        let outcome = tokio::select! {
            biased;
            _ = run.cancelled() => Err(anyhow::anyhow!(crate::model_engine::CANCELLED)),
            outcome = work => outcome,
        };
        if run.is_cancelled() {
            // La acción pudo quedar a medias con una tecla pulsada.
            self.overlay.play(Cue::Clear);
            if settings.mode == ComputerMode::Live {
                self.blocking(|input| {
                    input.release_all();
                    Ok(())
                })
                .await?;
            }
        }
        outcome
    }

    async fn perform(
        &self,
        session: &mut Session,
        request: &Request,
        settings: &ComputerSettings,
        supervisor: &dyn Supervisor,
    ) -> Result<Observation> {
        let action = &request.action;
        session.window = request.window;
        let dry_run = settings.mode != ComputerMode::Live;
        if action.touches() {
            let Some(area) = session.area else {
                bail!("Mira la pantalla con «look» antes de actuar.");
            };
            session.actions +=
                if matches!(action, Action::TypeText { .. }) && (request.field.is_some() || request.number.is_some()) {
                    2
                } else {
                    1
                };
            if session.actions > settings.max_actions {
                bail!("Se ha llegado al límite de {} acciones de pantalla por objetivo.", settings.max_actions);
            }
            if let Some(n) = request.number.filter(|_| session.page.is_some()) {
                let done = self.use_control(session, n, action, settings, supervisor).await?;
                let mut observation = self.observe(session, &done, settings, supervisor, dry_run).await?;
                if dry_run {
                    observation.text = simulated(&done, &observation.text);
                }
                return Ok(observation);
            }
            // De una web el modelo no recibe imagen: unas coordenadas serían inventadas.
            if session.page.is_some() && matches!(action, Action::Scroll { .. }) {
                bail!("No hace falta desplazarse: ya has recibido la página. Usa «find» para buscar en toda ella o «more» para seguir.");
            }
            let blind = request.field.is_some() || action.point().is_some();
            if session.page.is_some() && blind {
                bail!("En esta web usa «element» con el número de la lista, no coordenadas. No he hecho nada.");
            }
            let selected = match request.number {
                Some(n) => Some(self.resolve(session, n, area, settings.hide_password_managers).await?),
                None => None,
            };
            let mut resolved = if selected.is_none() && session.vision {
                self.aim(session, action, settings, supervisor).await?
            } else {
                action.clone()
            };
            let mut cue = None;
            let mut field = request.field;
            if let (Some((x, y)), Action::TypeText { target, .. }) = (field, action) {
                let click = Action::Click { x, y, target: target.clone() };
                let click = if session.vision { self.aim(session, &click, settings, supervisor).await? } else { click };
                field = click.point();
                cue = Some(click);
            }
            if let Some(e) = &selected {
                resolved.name_target(&e.name)?;
                let (x, y) = e.grid(area);
                match &mut resolved {
                    Action::Click { x: a, y: b, .. }
                    | Action::DoubleClick { x: a, y: b, .. }
                    | Action::RightClick { x: a, y: b, .. }
                    | Action::Scroll { x: a, y: b, .. } => (*a, *b) = (x, y),
                    Action::TypeText { target, .. } if e.role.writable() => {
                        cue = Some(Action::Click { x, y, target: target.clone() });
                    }
                    _ => bail!("Elige un campo de texto."),
                }
            }
            let action = &resolved;
            if let Verdict::Deny(reason) = safety::judge(action) {
                bail!("{reason}.");
            }
            tokio::time::sleep(self.point_at(session, area, cue.as_ref().unwrap_or(action), settings)).await;
            if dry_run {
                let mut observation = self.observe(session, action, settings, supervisor, true).await?;
                observation.text = simulated(action, &observation.text);
                return Ok(observation);
            }
            self.check_user_is_away(session, supervisor).await?;
            self.guarded(session, action, selected.as_ref(), field, settings, supervisor).await?;
            session.mouse = Some(self.blocking(|input| input.position()).await?);
        }
        if let Action::Wait { seconds } = action {
            tokio::time::sleep(Duration::from_secs_f64(seconds.clamp(0.2, 30.0))).await;
        }
        if let Action::Look { monitor } = action {
            if monitor.is_some() {
                session.monitor = *monitor;
            }
            // Quien pide mirar quiere la imagen aunque nada haya cambiado.
            session.seen = None;
        }
        self.observe(session, action, settings, supervisor, false).await
    }

    /// Corrige el punto mirando de cerca. Si ahí no está lo que se quería
    /// pulsar, no se pulsa.
    async fn aim(
        &self,
        session: &mut Session,
        action: &Action,
        settings: &ComputerSettings,
        supervisor: &dyn Supervisor,
    ) -> Result<Action> {
        let mut action = action.clone();
        let Some((x, y, target)) = action.aimed_at() else { return Ok(action) };
        // La flecha taparía justo lo que hay que mirar.
        self.overlay.play(Cue::Clear);
        tokio::time::sleep(CLEAR_DELAY).await;
        let view = View::around(*x, *y);
        let frame = self.capture(session.monitor, settings).await?;
        self.park(session, None, settings);
        session.rejections.retain(|r| difference(&r.print, &frame.fingerprint_of(r.view)) <= SAME_SCREEN);
        let key = safety::fold(target.trim());
        if session.rejections.iter().any(|r| r.target == key && r.view.contains(*x, *y)) {
            bail!(
                "Ya he mirado ahí y «{target}» no está. No he pulsado. Busca en otra parte de la pantalla, \
                 usa el buscador o el teclado, o díselo al usuario."
            )
        }
        let zoomed = frame.zoomed(view)?;
        match supervisor.locate(target, zoomed).await {
            Sighting::At(near_x, near_y) => (*x, *y) = view.to_full(near_x, near_y),
            Sighting::Unchecked => {}
            Sighting::Other(seen) => {
                if session.rejections.len() == MAX_REJECTIONS {
                    session.rejections.remove(0);
                }
                session.rejections.push(Rejection { target: key, view, print: frame.fingerprint_of(view) });
                bail!("No se ve «{target}» cerca de ({x}, {y}): lo más parecido es «{seen}». No he pulsado. Mira la pantalla y elige otro punto.")
            }
        }
        Ok(action)
    }

    /// Lleva la flecha de Nova al sitio de la acción y devuelve lo que tarda.
    fn point_at(&self, session: &mut Session, area: Area, action: &Action, settings: &ComputerSettings) -> Duration {
        if !settings.overlay {
            return Duration::ZERO;
        }
        let from = session.pointer.unwrap_or(pointer::START);
        session.pointer = action.point().or(session.pointer);
        let travel = session.pointer.map_or(Duration::ZERO, |to| pointer::travel_time(area, from, to));
        let cue = Cue::Move {
            from: Some(from),
            to: session.pointer,
            ms: travel.as_millis() as u64,
            straight: false,
            label: Some(action.describe()),
            dry_run: settings.mode != ComputerMode::Live,
        };
        self.overlay.show(area, cue);
        travel + pointer::PAUSE
    }

    /// Mientras el modelo piensa, la flecha espera donde estaba.
    fn park(&self, session: &Session, label: Option<String>, settings: &ComputerSettings) {
        if settings.overlay && session.pointer.is_some() {
            self.overlay.play(Cue::Move {
                from: None,
                to: session.pointer,
                ms: 0,
                straight: false,
                label,
                dry_run: settings.mode != ComputerMode::Live,
            });
        }
    }

    /// Enseña la pulsación y devuelve lo que hay que esperar para que se vea.
    fn show_press(&self, session: &mut Session, action: &Action) -> Duration {
        match *action {
            Action::Click { .. } | Action::RightClick { .. } => self.overlay.play(Cue::Press { times: 1 }),
            Action::DoubleClick { .. } => self.overlay.play(Cue::Press { times: 2 }),
            Action::Drag { to_x, to_y, .. } => {
                let from = session.pointer.replace((to_x, to_y));
                self.overlay.play(Cue::Move {
                    from,
                    to: session.pointer,
                    ms: (DRAG_STEP * DRAG_STEPS as u32).as_millis() as u64,
                    straight: true,
                    label: Some(action.describe()),
                    dry_run: false,
                });
            }
            _ => return Duration::ZERO,
        }
        pointer::LINGER
    }

    /// Si el usuario ha cogido el ratón, manda él.
    async fn check_user_is_away(&self, session: &mut Session, supervisor: &dyn Supervisor) -> Result<()> {
        let Some((x, y)) = session.mouse else { return Ok(()) };
        let (now_x, now_y) = self.blocking(|input| input.position()).await?;
        if (now_x - x).abs() > USER_MOVED || (now_y - y).abs() > USER_MOVED {
            session.seen = None;
            // Sin un sí, la próxima acción vuelve a preguntar.
            supervisor
                .approve("Has movido el ratón, así que me he parado. ¿Sigo?", "Continuar controlando la pantalla")
                .await?;
            session.mouse = None;
            bail!("El usuario ha usado el equipo mientras tanto. Vuelve a mirar la pantalla antes de seguir.");
        }
        Ok(())
    }

    async fn act(
        &self,
        area: Area,
        action: &Action,
        point: Option<(i32, i32)>,
        actual: Option<elements::Element>,
        id: (u32, usize),
    ) -> Result<()> {
        let at = |x: i32, y: i32| area.to_screen(x, y);
        match action.clone() {
            Action::Look { .. } | Action::More | Action::Find { .. } | Action::Wait { .. } => Ok(()),
            Action::Move { x, y } => {
                let (x, y) = at(x, y);
                self.blocking(move |input| input.move_to(x, y)).await
            }
            Action::Click { x, y, .. } => self.click(point.unwrap_or(at(x, y)), MouseButton::Left, 1, actual, id).await,
            Action::DoubleClick { x, y, .. } => {
                self.click(point.unwrap_or(at(x, y)), MouseButton::Left, 2, actual, id).await
            }
            Action::RightClick { x, y, .. } => {
                self.click(point.unwrap_or(at(x, y)), MouseButton::Right, 1, actual, id).await
            }
            Action::Scroll { x, y, direction, amount } => {
                let (x, y) = point.unwrap_or(at(x, y));
                let amount = amount.saturating_abs().clamp(1, 30);
                let (amount, horizontal) = match direction {
                    ScrollDirection::Up => (-amount, false),
                    ScrollDirection::Down => (amount, false),
                    ScrollDirection::Left => (-amount, true),
                    ScrollDirection::Right => (amount, true),
                };
                let source = self.source.clone();
                self.blocking(move |input| {
                    input.move_to(x, y)?;
                    if source.at(x, y)? != actual || source.foreground()? != id {
                        bail!(elements::AGAIN);
                    }
                    input.scroll(amount, horizontal)
                })
                .await
            }
            Action::Drag { x, y, to_x, to_y, .. } => {
                let (from, to) = (at(x, y), at(to_x, to_y));
                let source = self.source.clone();
                self.blocking(move |input| {
                    input.move_to(from.0, from.1)?;
                    if source.at(from.0, from.1)? != actual || source.foreground()? != id {
                        bail!(elements::AGAIN);
                    }
                    input.press(true)?;
                    // Pasos intermedios: muchos programas ignoran un salto.
                    let moved = (1..=DRAG_STEPS).try_for_each(|step| {
                        std::thread::sleep(DRAG_STEP);
                        input.move_to(
                            from.0 + (to.0 - from.0) * step / DRAG_STEPS,
                            from.1 + (to.1 - from.1) * step / DRAG_STEPS,
                        )
                    });
                    let released = input.press(false);
                    moved.and(released)
                })
                .await
            }
            Action::TypeText { text, .. } => {
                // A trozos, para que Esc pare también un texto largo.
                let characters: Vec<char> = text.chars().collect();
                for chunk in characters.chunks(24) {
                    guard::typing(&*self.source, id, actual.as_ref(), point, action)?;
                    let chunk: String = chunk.iter().collect();
                    self.blocking(move |input| input.type_text(&chunk)).await?;
                }
                Ok(())
            }
            Action::KeyCombo { keys, .. } => {
                let escape = safety::normalize_keys(&keys).contains("escape");
                self.pressing_escape.store(escape, Ordering::SeqCst);
                let outcome = self.blocking(move |input| input.key_combo(&keys)).await;
                if escape {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    self.pressing_escape.store(false, Ordering::SeqCst);
                }
                outcome
            }
        }
    }

    async fn click(
        &self,
        (x, y): (i32, i32),
        button: MouseButton,
        times: u8,
        expected: Option<elements::Element>,
        id: (u32, usize),
    ) -> Result<()> {
        let source = self.source.clone();
        let cancel = self.stopper.lock().unwrap().clone();
        self.blocking(move |input| {
            input.move_to(x, y)?;
            // Los menús que se abren al pasar por encima necesitan un momento.
            std::thread::sleep(Duration::from_millis(40));
            if source.at(x, y)? != expected
                || source.foreground()? != id
                || cancel.as_ref().is_some_and(|token| token.is_cancelled())
            {
                bail!(elements::AGAIN);
            }
            input.click(button, 1)?;
            if times == 2 {
                std::thread::sleep(Duration::from_millis(60));
                if source.at(x, y)? != expected
                    || source.foreground()? != id
                    || cancel.as_ref().is_some_and(|token| token.is_cancelled())
                {
                    bail!(elements::AGAIN);
                }
                input.click(button, 1)?;
            }
            Ok(())
        })
        .await
    }

    /// Captura cuando la pantalla se queda quieta y la compara con la última.
    async fn observe(
        &self,
        session: &mut Session,
        action: &Action,
        settings: &ComputerSettings,
        supervisor: &dyn Supervisor,
        dry_run: bool,
    ) -> Result<Observation> {
        // El modelo no debe ver la flecha: la tomaría por parte de la pantalla.
        self.overlay.play(Cue::Clear);
        tokio::time::sleep(CLEAR_DELAY).await;
        let mut frame = self.capture(session.monitor, settings).await?;
        let mut print = frame.fingerprint();
        if action.touches() && !dry_run {
            for _ in 0..SETTLE_STEPS {
                tokio::time::sleep(SETTLE_STEP).await;
                let next = self.capture(session.monitor, settings).await?;
                let next_print = next.fingerprint();
                let moving = difference(&print, &next_print) > SAME_SCREEN;
                (frame, print) = (next, next_print);
                if !moving {
                    break;
                }
            }
        }
        if session.area.replace(frame.area) != Some(frame.area) {
            session.rejections.clear();
            session.pointer = None;
        }
        supervisor.frame(&frame, action, dry_run);
        let list = self
            .list(frame.area, settings.hide_password_managers)
            .await
            .unwrap_or_else(|_| elements::Elements { incomplete: true, ..Default::default() });
        self.park(session, dry_run.then(|| action.describe()), settings);
        if let Some(text) = self.read_page(session, &list, action).await? {
            return Ok(Observation { text, image: None });
        }
        if matches!(action, Action::More | Action::Find { .. }) {
            bail!("Eso solo sirve en una web que se deje leer. Usa scroll y look.");
        }
        let unchanged = list == session.last;
        session.base += session.count;
        let (controls, count) = list.render(session.vision, session.window, session.base);
        session.count = count;
        session.last = list;
        if !session.vision {
            if count == 0 {
                session.area = None;
                bail!("Este programa no se deja leer. Necesitas un modelo con visión para manejarlo.");
            }
            let status = if unchanged { "La pantalla no ha cambiado. " } else { "" };
            let window = session.last.window.chars().filter(|c| !c.is_control()).take(120).collect::<String>();
            let app = &session.last.app;
            return Ok(Observation {
                text: format!("{status}Ventana activa «{app} — {window}».{controls}"),
                image: None,
            });
        }

        // Sin la resolución: con ella los modelos calculan en píxeles.
        let mut text = "Captura de la pantalla completa, con coordenadas de 0 a 1000.".to_string();
        if frame.monitors > 1 {
            text.push_str(&format!(" Hay {} pantallas; elige otra con look y monitor.", frame.monitors));
        }
        if let Some(focused) = &frame.focused {
            text.push_str(&format!(" Ventana activa: {focused}."));
        }
        text.push_str(&controls);
        let change = session.seen.as_ref().map(|seen| difference(seen, &print));
        if change.is_some_and(|change| change <= SAME_SCREEN) {
            text.push_str(" La pantalla no ha cambiado desde la última imagen: puede que la acción no haya hecho nada.");
            return Ok(Observation { text, image: None });
        }
        if let Some(change) = change {
            text.push_str(&format!(" Ha cambiado el {:.0} % de la pantalla.", (change * 100.0).max(1.0)));
        }
        let image = frame.for_model()?;
        session.seen = Some(print);
        Ok(Observation { text, image: Some(image) })
    }

    /// Si lo de delante es una web, lo que el modelo lee de ella.
    async fn read_page(
        &self,
        session: &mut Session,
        list: &elements::Elements,
        action: &Action,
    ) -> Result<Option<String>> {
        let used = session.used.take();
        let before = session.page.take();
        let Some(mut page) = web::PageView::new(list, &mut session.numbers, &mut session.base) else {
            return Ok(None);
        };
        session.last = Default::default();
        session.count = 0;
        let window = session.window;
        let text = match action {
            Action::Find { text } => page.find(text, window),
            Action::More => match page.more(before.as_ref(), window) {
                Some(text) => text,
                None => {
                    // Muchas páginas cargan el resto al llegar abajo.
                    if let Some(end) = page.end().cloned() {
                        let source = Arc::clone(&self.source);
                        tokio::task::spawn_blocking(move || source.reveal(&end)).await??;
                    }
                    session.page = before;
                    bail!("No hay más por debajo. Si esperabas algo más, puede estar cargando: usa «look» o «find».")
                }
            },
            _ => {
                let before = before.filter(|_| action.touches());
                if before.as_ref().is_some_and(|before| !before.is_same(&page)) {
                    session.used_before.clear();
                }
                match before.as_ref().and_then(|before| page.changes(used, before)) {
                    Some(changes) => changes,
                    None => {
                        let text = page.around(used, before.as_ref(), window);
                        let news = match before {
                            Some(before) if before.is_same(&page) => "La página ha cambiado mucho.\n",
                            Some(_) => "Se ha abierto otra página.\n",
                            None => "",
                        };
                        format!("{news}{text}")
                    }
                }
            }
        };
        let text = match page.missing() {
            Some(missing) => format!("{text}\n{missing}"),
            None => text,
        };
        let text = if page.pays() {
            format!(
                "Estás en la página donde se paga. Si el encargo era llegar hasta aquí, termina ya con finish y di al \
                 usuario que siga él. No pidas ni escribas datos de tarjetas.\n{text}"
            )
        } else if let Some(note) = page.before_paying() {
            format!("{note}\n{text}")
        } else {
            text
        };
        session.page = Some(page);
        Ok(Some(text))
    }

    /// El encargo tiene delante una web que ha podido leer.
    pub fn on_page(&self, run_id: &str) -> bool {
        self.session
            .try_lock()
            .is_ok_and(|slot| slot.as_ref().is_some_and(|s| s.run_id == run_id && s.page.is_some()))
    }

    /// El encargo está ahora en la página donde se paga.
    pub fn at_payment(&self, run_id: &str) -> bool {
        self.session.try_lock().is_ok_and(|slot| {
            slot.as_ref().is_some_and(|s| s.run_id == run_id && s.page.as_ref().is_some_and(|page| page.pays()))
        })
    }

    /// Captura suelta para comprobar permisos desde Ajustes.
    pub async fn preview(&self, settings: &ComputerSettings) -> Result<String> {
        permissions::request(false)?;
        self.overlay.play(Cue::Clear);
        tokio::time::sleep(CLEAR_DELAY).await;
        self.capture(None, settings).await?.preview()
    }
}

fn simulated(action: &Action, seen: &str) -> String {
    format!(
        "[SIMULACIÓN] {}: señalado en pantalla, sin tocar nada. No repitas la acción; describe lo que harías a \
         continuación. {seen}",
        action.describe()
    )
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use image::{Rgba, RgbaImage};

    /// Pantalla que cambia de color con cada clic y apunta lo que se le hace.
    #[derive(Default)]
    pub struct FakeDesktop {
        pub log: Mutex<Vec<String>>,
        pub mouse: Mutex<(i32, i32)>,
        pub controls: Mutex<elements::Elements>,
        pub secure: AtomicBool,
        /// Como si el programa no contestara al leer un punto o el foco.
        pub unreadable: AtomicBool,
        /// Como si macOS no diera permiso para ver la pantalla.
        pub denied: AtomicBool,
        pub(super) shade: Mutex<u8>,
        /// Aplicaciones abiertas. Al activar una, pasa a ser lo que hay delante.
        pub apps: Mutex<Vec<elements::App>>,
        /// Nova se ha apartado y el sistema no ha puesto nada en su lugar.
        pub nothing: AtomicBool,
    }

    impl FakeDesktop {
        fn note(&self, text: String) -> Result<()> {
            self.log.lock().unwrap().push(text);
            Ok(())
        }
    }

    impl ScreenSource for FakeDesktop {
        fn capture(&self, _: Option<usize>, _: bool) -> Result<Frame> {
            permissions::Permissions { screen: !self.denied.load(Ordering::Relaxed), input: true }.require(true)?;
            let shade = *self.shade.lock().unwrap();
            Ok(Frame {
                area: Area { x: 0, y: 0, width: 1000, height: 500 },
                image: RgbaImage::from_pixel(200, 100, Rgba([shade, shade, shade, 255])),
                focused: Some("Editor".into()),
                monitors: 1,
            })
        }
    }

    pub fn button(name: &str) -> elements::Element {
        elements::Element {
            role: elements::Role::Button,
            name: name.into(),
            value: None,
            area: Area { x: 100, y: 120, width: 100, height: 40 },
            enabled: true,
            ..Default::default()
        }
    }

    impl elements::ElementSource for FakeDesktop {
        fn list(&self, _: bool) -> Result<elements::Elements> {
            Ok(self.controls.lock().unwrap().clone())
        }
        fn at(&self, x: i32, y: i32) -> Result<Option<elements::Element>> {
            if self.unreadable.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let list = self.controls.lock().unwrap();
            if list.page.is_some() {
                return Ok(list.items.iter().rev().find(|e| e.area.contains(x, y)).cloned());
            }
            drop(list);
            Ok(self.controls.lock().unwrap().items.first().cloned())
        }
        fn apps(&self) -> Vec<elements::App> {
            self.apps.lock().unwrap().clone()
        }
        fn activate(&self, id: (u32, usize)) -> Result<()> {
            if !self.apps.lock().unwrap().iter().any(|app| app.id == id) {
                bail!(elements::AGAIN);
            }
            self.nothing.store(false, Ordering::SeqCst);
            self.controls.lock().unwrap().id = id;
            self.note(format!("activate {}", id.0))
        }
        fn foreground(&self) -> Result<(u32, usize)> {
            if self.nothing.load(Ordering::SeqCst) {
                bail!(elements::AGAIN);
            }
            Ok(self.controls.lock().unwrap().id)
        }
        fn focused(&self) -> Result<Option<elements::Element>> {
            if self.unreadable.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let list = self.controls.lock().unwrap();
            let (x, y) = *self.mouse.lock().unwrap();
            let clicked = list.page.is_some().then(|| list.items.iter().rev().find(|e| e.area.contains(x, y)));
            Ok(clicked.unwrap_or(list.items.first()).cloned())
        }
        fn refresh(&self, known: &elements::Element) -> Result<Option<elements::Element>> {
            Ok(self.controls.lock().unwrap().items.iter().find(|e| e.key == known.key).cloned())
        }
        /// Desplaza la página hasta dejarlo a media pantalla.
        fn reveal(&self, known: &elements::Element) -> Result<()> {
            let mut list = self.controls.lock().unwrap();
            let y = list.items.iter().find(|e| e.key == known.key).map_or(0, |e| e.area.y);
            if !(0..460).contains(&y) {
                list.items.iter_mut().for_each(|e| e.area.y -= y - 240);
            }
            Ok(())
        }
        fn press(&self, known: &elements::Element) -> Result<()> {
            self.note(format!("press {}", known.name))
        }
        fn secure(&self) -> bool {
            self.secure.load(Ordering::Relaxed)
        }
    }

    impl InputBackend for FakeDesktop {
        fn position(&self) -> Result<(i32, i32)> {
            Ok(*self.mouse.lock().unwrap())
        }
        fn move_to(&self, x: i32, y: i32) -> Result<()> {
            *self.mouse.lock().unwrap() = (x, y);
            Ok(())
        }
        fn click(&self, button: MouseButton, times: u8) -> Result<()> {
            let mut shade = self.shade.lock().unwrap();
            *shade = shade.wrapping_add(60);
            let (x, y) = *self.mouse.lock().unwrap();
            self.note(format!("click {button:?} x{times} {x},{y}"))
        }
        fn press(&self, down: bool) -> Result<()> {
            self.note(format!("press {down}"))
        }
        fn scroll(&self, amount: i32, horizontal: bool) -> Result<()> {
            self.note(format!("scroll {amount} {horizontal}"))
        }
        fn type_text(&self, text: &str) -> Result<()> {
            self.note(format!("type {text}"))
        }
        fn key_combo(&self, keys: &str) -> Result<()> {
            self.note(format!("keys {keys}"))
        }
        fn release_all(&self) {
            self.note("release".into()).unwrap();
        }
    }

    pub fn control(desktop: &Arc<FakeDesktop>) -> ComputerControl {
        let mut control = ComputerControl::new(desktop.clone(), desktop.clone(), Arc::new(NoOverlay));
        control.source = desktop.clone();
        control.watch_escape = false;
        control
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    struct Judge {
        yes: bool,
        sees: Sighting,
        calls: std::sync::atomic::AtomicUsize,
        asked: Mutex<Vec<String>>,
        task: String,
        /// Lo que se abre al pedirlo, si se puede.
        closed: Option<(Arc<FakeDesktop>, elements::App)>,
    }

    #[async_trait]
    impl Supervisor for Judge {
        async fn approve(&self, question: &str, _: &str) -> Result<()> {
            self.asked.lock().unwrap().push(question.into());
            if self.yes {
                Ok(())
            } else {
                bail!("rechazado")
            }
        }
        async fn locate(&self, _: &str, _: ImageData) -> Sighting {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.sees.clone()
        }
        fn frame(&self, _: &Frame, _: &Action, _: bool) {}
        fn task(&self) -> Option<&str> {
            Some(&self.task)
        }
        async fn launch(&self, name: &str) -> Result<()> {
            let (desktop, app) = self.closed.as_ref().filter(|(_, app)| app.name == name).context("No existe.")?;
            desktop.apps.lock().unwrap().push(app.clone());
            Ok(())
        }
    }

    mod controls;
    mod front;
    mod web;

    fn judge(yes: bool) -> Judge {
        Judge { yes, sees: Sighting::Unchecked, calls: Default::default(), asked: Mutex::default(), task: String::new(), closed: None }
    }

    fn settings(mode: ComputerMode) -> ComputerSettings {
        ComputerSettings { mode, overlay: false, max_actions: 5, ..Default::default() }
    }

    fn click(target: &str) -> Action {
        Action::Click { x: 500, y: 500, target: target.into() }
    }

    #[test]
    fn actions_are_read_from_what_the_model_writes() {
        let action: Action =
            serde_json::from_str(r#"{"action":"scroll","x":1,"y":2,"direction":"down"}"#).unwrap();
        assert_eq!(action, Action::Scroll { x: 1, y: 2, direction: ScrollDirection::Down, amount: 5 });
        // Un clic sin decir sobre qué no se puede juzgar, así que no vale.
        assert!(serde_json::from_str::<Action>(r#"{"action":"click","x":1,"y":2}"#).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_live_click_happens_where_it_was_aimed() {
        let desktop = Arc::new(FakeDesktop::default());
        let (control, live, run) = (control(&desktop), settings(ComputerMode::Live), CancellationToken::new());
        let judge = judge(true);
        assert!(control.run(click("menú"), &live, "r", &run, &judge).await.is_err(), "primero hay que mirar");
        let look = control.run(Action::Look { monitor: None }, &live, "r", &run, &judge).await.unwrap();
        assert!(look.image.is_some());
        let clicked = control.run(click("menú"), &live, "r", &run, &judge).await.unwrap();
        assert!(clicked.image.is_some());
        let keys = Action::KeyCombo { keys: "ctrl+c".into(), target: String::new() };
        let same = control.run(keys, &live, "r", &run, &judge).await.unwrap();
        assert!(same.image.is_none() && same.text.contains("no ha cambiado"));
        assert_eq!(*desktop.log.lock().unwrap(), ["click Left x1 500,250", "keys ctrl+c"]);
        assert!(judge.asked.lock().unwrap().is_empty());
        assert!(control.run(click("x"), &live, "otro", &run, &judge).await.is_err());
        control.release("r").await;
        assert!(control.run(Action::Look { monitor: None }, &live, "otro", &run, &judge).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_closer_look_corrects_the_click_or_stops_it() {
        let desktop = Arc::new(FakeDesktop::default());
        let (control, live, run) = (control(&desktop), settings(ComputerMode::Live), CancellationToken::new());
        let sees = Judge { sees: Sighting::At(600, 400), ..judge(true) };
        control.run(Action::Look { monitor: None }, &live, "r", &run, &sees).await.unwrap();
        // La zona va de 375 a 625 en los dos ejes.
        control.run(click("menú"), &live, "r", &run, &sees).await.unwrap();
        assert_eq!(*desktop.log.lock().unwrap(), ["click Left x1 525,237"]);
        let blind = Judge { sees: Sighting::Other("icono".into()), ..judge(true) };
        let error = control.run(click("menú"), &live, "r", &run, &blind).await.unwrap_err();
        assert!(error.to_string().contains("No se ve"));
        assert_eq!(desktop.log.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_rejection_only_blocks_the_same_target_in_the_same_view_and_screen() {
        let desktop = Arc::new(FakeDesktop::default());
        let (control, live, run) = (control(&desktop), settings(ComputerMode::Live), CancellationToken::new());
        let blind = Judge { sees: Sighting::Other("icono".into()), ..judge(true) };
        control.run(Action::Look { monitor: None }, &live, "r", &run, &blind).await.unwrap();
        let attempt = |action| control.run(action, &live, "r", &run, &blind);
        let calls = || blind.calls.load(Ordering::Relaxed);

        attempt(click("  MENÚ ")).await.unwrap_err();
        assert_eq!(calls(), 1);
        let nearby = Action::Click { x: 510, y: 490, target: "menu".into() };
        assert!(attempt(nearby).await.unwrap_err().to_string().contains("Ya he mirado"));
        assert_eq!(calls(), 1);

        attempt(Action::Click { x: 626, y: 500, target: "menú".into() }).await.unwrap_err();
        assert_eq!(calls(), 2);
        attempt(click("Archivo")).await.unwrap_err();
        assert_eq!(calls(), 3);
        *desktop.shade.lock().unwrap() = 100;
        attempt(click("menú")).await.unwrap_err();
        assert_eq!(calls(), 4);
        assert!(desktop.log.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn dry_run_never_touches_anything() {
        let desktop = Arc::new(FakeDesktop::default());
        let (control, dry, run) = (control(&desktop), settings(ComputerMode::DryRun), CancellationToken::new());
        let judge = judge(false);
        control.run(Action::Look { monitor: None }, &dry, "r", &run, &judge).await.unwrap();
        let result = control.run(click("Enviar"), &dry, "r", &run, &judge).await.unwrap();
        assert!(result.text.contains("SIMULACIÓN"));
        assert!(desktop.log.lock().unwrap().is_empty());
        assert!(judge.asked.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn sensitive_clicks_and_a_moved_mouse_stop_the_loop() {
        let desktop = Arc::new(FakeDesktop::default());
        let (control, live, run) = (control(&desktop), settings(ComputerMode::Live), CancellationToken::new());
        let no = judge(false);
        control.run(Action::Look { monitor: None }, &live, "r", &run, &no).await.unwrap();
        assert!(control.run(click("Comprar"), &live, "r", &run, &no).await.is_err());
        assert!(desktop.log.lock().unwrap().is_empty());

        control.run(click("menú"), &live, "r", &run, &no).await.unwrap();
        *desktop.mouse.lock().unwrap() = (10, 10);
        for _ in 0..2 {
            assert!(control.run(click("menú"), &live, "r", &run, &no).await.is_err());
        }
        let yes = judge(true);
        assert!(control.run(click("menú"), &live, "r", &run, &yes).await.is_err());
        assert!(yes.asked.lock().unwrap()[0].contains("movido el ratón"));
        assert_eq!(desktop.log.lock().unwrap().len(), 1);
    }

    /// Apunta en el mismo registro lo que se pinta y lo que se hace.
    struct Recorder(Arc<FakeDesktop>);

    impl Overlay for Recorder {
        fn show(&self, _: Area, cue: Cue) {
            self.play(cue);
        }
        fn play(&self, cue: Cue) {
            let note = match cue {
                Cue::Move { to, ms: 0, .. } => format!("park {to:?}"),
                Cue::Move { from, to, dry_run, .. } => format!("travel {from:?} {to:?} {dry_run}"),
                Cue::Press { times } => format!("ripple {times}"),
                Cue::Clear => "clear".into(),
            };
            self.0.log.lock().unwrap().push(note);
        }
    }

    fn drawn(desktop: &Arc<FakeDesktop>, mode: ComputerMode) -> (ComputerControl, ComputerSettings) {
        let mut control = control(desktop);
        control.overlay = Arc::new(Recorder(desktop.clone()));
        (control, ComputerSettings { overlay: true, ..settings(mode) })
    }

    #[tokio::test(start_paused = true)]
    async fn the_arrow_arrives_before_the_click_and_hides_for_the_capture() {
        let desktop = Arc::new(FakeDesktop::default());
        let ((control, live), run) = (drawn(&desktop, ComputerMode::Live), CancellationToken::new());
        let judge = judge(true);
        control.run(Action::Look { monitor: None }, &live, "r", &run, &judge).await.unwrap();
        let far = Action::Click { x: 100, y: 100, target: "menú".into() };
        control.run(far, &live, "r", &run, &judge).await.unwrap();
        assert_eq!(
            *desktop.log.lock().unwrap(),
            [
                "clear",
                // Para mirar de cerca antes de pulsar.
                "clear",
                "travel Some((500, 500)) Some((100, 100)) false",
                "ripple 1",
                "click Left x1 100,50",
                "clear",
                "park Some((100, 100))"
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_dry_run_moves_only_the_arrow() {
        let desktop = Arc::new(FakeDesktop::default());
        let ((control, dry), run) = (drawn(&desktop, ComputerMode::DryRun), CancellationToken::new());
        let judge = judge(false);
        control.run(Action::Look { monitor: None }, &dry, "r", &run, &judge).await.unwrap();
        let far = Action::Click { x: 100, y: 100, target: "Enviar".into() };
        control.run(far, &dry, "r", &run, &judge).await.unwrap();
        let expected =
            ["clear", "clear", "travel Some((500, 500)) Some((100, 100)) true", "clear", "park Some((100, 100))"];
        assert_eq!(*desktop.log.lock().unwrap(), expected);
        assert_eq!(*desktop.mouse.lock().unwrap(), (0, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_while_the_arrow_travels_prevents_the_click() {
        let desktop = Arc::new(FakeDesktop::default());
        let ((control, live), run) = (drawn(&desktop, ComputerMode::Live), CancellationToken::new());
        let judge = judge(true);
        control.run(Action::Look { monitor: None }, &live, "r", &run, &judge).await.unwrap();
        let far = Action::Click { x: 0, y: 0, target: "menú".into() };
        let stop = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            control.stop();
        };
        let (outcome, ()) = tokio::join!(control.run(far, &live, "r", &run, &judge), stop);
        assert!(outcome.is_err());
        let log = desktop.log.lock().unwrap();
        assert!(!log.iter().any(|entry| entry.starts_with("click")), "{log:?}");
        assert_eq!(log[log.len() - 2..], ["clear", "release"]);
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_cancels_the_run_and_releases_the_keys() {
        let desktop = Arc::new(FakeDesktop::default());
        let (control, live, run) = (control(&desktop), settings(ComputerMode::Live), CancellationToken::new());
        let judge = judge(true);
        control.run(Action::Look { monitor: None }, &live, "r", &run, &judge).await.unwrap();
        let wait = control.run(Action::Wait { seconds: 30.0 }, &live, "r", &run, &judge);
        let stop = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            control.stop();
        };
        let (outcome, ()) = tokio::join!(wait, stop);
        assert!(outcome.is_err() && run.is_cancelled());
        assert_eq!(desktop.log.lock().unwrap().last().unwrap(), "release");
    }
}

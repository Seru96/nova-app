//! Modelos GGUF que el usuario guarda en su iPhone o iPad: dónde están, si
//! caben en la memoria y cuándo se cargan.
//!
//! Los archivos se usan donde están. Nova no los copia, no los mueve ni los
//! borra. El acceso a ellos lo da iOS a través de `Shelf`.

use crate::device_chat::{DeviceRequest, DeviceStatus};
use crate::device_downloads::{light, split, Light, Package, Pending};
use crate::gguf::OwnHeader;
use crate::model_files::{models_in, scan, File, Folder, Headers, OwnModel};
use crate::model_search::HUB;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

const MB: u64 = 1 << 20;
/// Para los cálculos intermedios de llama.cpp.
const WORK: u64 = 300 * MB;
/// Para el resto de Nova y los picos.
const RESERVE: u64 = 600 * MB;
/// Con menos margen que este se avisa de que va justo.
const COMFORT: u64 = 500 * MB;
/// Si queda menos, se para antes de que iOS cierre la app.
pub const STOP_ROOM: u64 = 200 * MB;
/// Tamaños de conversación, en tokens, del mejor al último recurso.
const CONTEXTS: [u32; 3] = [8_192, 4_096, 2_048];
/// Si la cabecera no lo dice: 1 GB con 8.192 tokens.
const TOKEN_BYTES: u64 = 128 << 10;

pub const LOW_MEMORY: &str =
    "Este modelo se quedaba sin memoria y Nova lo ha parado. Cierra otras apps o elige uno más pequeño.";
const LEFT_APP: &str =
    "Se paró al salir de Nova: iOS no deja usar el modelo en segundo plano. Puedes repetir la pregunta.";
const GONE: &str = "Nova ya no encuentra el modelo elegido. Elige otro en Ajustes → Modelos en este dispositivo.";
const CRASHED: &str = "La última vez, Nova se cerró mientras lo usaba. Puede que no quepa en la memoria.";
/// La carpeta de Nova en la app Archivos.
pub(crate) const OURS: &str = "nova";

/// Lo que se carga y con cuánta conversación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub path: PathBuf,
    pub context: u32,
}

/// El motor que ejecuta el modelo.
pub trait Runner: Send + Sync + 'static {
    /// Memoria que la app puede ocupar todavía.
    fn left(&self) -> u64;
    /// La que habría sin el modelo cargado.
    fn room(&self) -> u64;
    fn loaded(&self) -> Option<Plan>;
    /// `texts` recibe cada vez el texto completo escrito hasta ahora.
    fn run(
        &self,
        plan: Plan,
        request: DeviceRequest,
        texts: UnboundedSender<String>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<()>>;
    fn unload(&self) -> BoxFuture<'_, ()>;
    /// Como `unload`, sin esperar.
    fn release(&self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// El usuario ha salido de Nova.
    Background,
    /// iOS pide memoria.
    Memory,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Start {
    /// Carpeta «Modelos» de Nova en la app Archivos.
    pub folder: String,
    /// Memoria que la GPU recomienda no pasar, o cero.
    pub gpu: u64,
}

/// Un archivo o carpeta al que iOS ha dado acceso.
#[derive(Debug, Clone, Deserialize)]
pub struct Picked {
    pub path: String,
    /// Permiso guardado, para volver a abrirlo otro día.
    pub bookmark: String,
}

/// La app Archivos.
pub trait Shelf: Send + Sync + 'static {
    fn start(&self, on_event: Box<dyn Fn(Event) + Send + Sync>) -> BoxFuture<'_, Result<Start>>;
    /// Vacío si el usuario cancela.
    fn pick(&self, folder: bool) -> BoxFuture<'_, Result<Vec<Picked>>>;
    fn open(&self, bookmark: String) -> BoxFuture<'_, Result<Picked>>;
    fn close(&self, path: String) -> BoxFuture<'_, ()>;
    /// Mientras contesta, que la pantalla no se bloquee sola: iOS pararía el modelo.
    fn awake(&self, on: bool) -> BoxFuture<'_, ()>;
    /// Trae a este dispositivo un archivo que está en la nube.
    fn download(&self, path: String) -> BoxFuture<'_, Result<()>>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Source {
    id: String,
    name: String,
    file: bool,
    bookmark: String,
    /// Cambia entre arranques: iOS lo da al abrir el permiso.
    #[serde(skip)]
    path: Option<PathBuf>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    sources: Vec<Source>,
    /// El modelo que se está usando. Si sigue aquí al arrancar, Nova se cerró a mitad.
    loading: Option<String>,
    crashed: Option<String>,
    /// Lo que ha descargado Nova en su carpeta.
    packages: Vec<Package>,
}

#[derive(Default)]
struct State {
    saved: Saved,
    start: Option<Start>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Room {
    Fits,
    Tight,
    TooBig,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalModel {
    pub id: String,
    pub name: String,
    pub size_bytes: u64,
    pub room: Option<Room>,
    pub context: u32,
    /// Por qué no se puede usar.
    pub problem: Option<String>,
    /// Lo que hay que saber antes de usarlo.
    pub warning: Option<String>,
    pub away: bool,
    /// Lo descargó Nova: se puede borrar desde aquí.
    pub own: bool,
    #[serde(skip)]
    path: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalSource {
    pub id: String,
    pub name: String,
    pub file: bool,
    pub problem: Option<String>,
    pub models: Vec<LocalModel>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalState {
    /// Lo que Nova puede ocupar ahora en este dispositivo, en bytes.
    pub room: u64,
    pub sources: Vec<LocalSource>,
    /// Descargas en marcha o a medias.
    pub pending: Vec<Pending>,
    /// Modelos ligeros para empezar que aún no tiene.
    pub light: Vec<Light>,
}

impl LocalState {
    pub fn find(&self, id: &str) -> Option<&LocalModel> {
        self.sources.iter().flat_map(|source| &source.models).find(|model| model.id == id)
    }

    /// Cómo está el modelo elegido para contestar.
    pub fn status(&self, id: &str, device: String) -> DeviceStatus {
        let found = self.find(id);
        let detail = match found {
            None if id.is_empty() => Some("Elige un modelo en Ajustes → Modelos en este dispositivo.".into()),
            None => Some(GONE.into()),
            Some(model) => model.problem.clone().or_else(|| {
                let crashed = model.warning.as_deref().filter(|warning| *warning == CRASHED);
                crashed.map(|warning| format!("{warning} Para probar otra vez, elígelo de nuevo en Ajustes."))
            }),
        };
        DeviceStatus {
            device,
            available: detail.is_none(),
            detail,
            model: found.map(|model| model.name.clone()).unwrap_or_default(),
            context_size: found.map_or(0, |model| model.context as usize),
        }
    }
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / (1_u64 << 30) as f64).replace('.', ",")
}

/// La conversación más larga que cabe con holgura o, si no, la que quepa.
fn measure(size: u64, header: &OwnHeader, room: u64) -> (Room, u32, u64) {
    let longest = header.context_length.unwrap_or(4_096).clamp(512, CONTEXTS[0].into()) as u32;
    let needs = |context: u32| {
        size.saturating_add(header.token_bytes.unwrap_or(TOKEN_BYTES).saturating_mul(context.into()))
            .saturating_add(WORK + RESERVE)
    };
    let sizes = CONTEXTS.map(|context| context.min(longest));
    let roomy = sizes[..2].iter().find(|context| needs(**context).saturating_add(COMFORT) <= room);
    if let Some(context) = roomy {
        return (Room::Fits, *context, needs(*context));
    }
    match sizes.iter().find(|context| needs(**context) <= room) {
        Some(context) => (Room::Tight, *context, needs(*context)),
        None => (Room::TooBig, sizes[2], needs(sizes[2])),
    }
}

/// Para lo que se esté escribiendo, desde cualquier hilo.
struct Control {
    runner: Arc<dyn Runner>,
    run: Mutex<Option<(String, CancellationToken)>>,
    reason: Mutex<Option<&'static str>>,
}

impl Control {
    fn stop(&self, reason: &'static str) {
        if let Some((_, cancel)) = &*self.run.lock().unwrap() {
            *self.reason.lock().unwrap() = Some(reason);
            cancel.cancel();
        }
        self.runner.release();
    }

    fn on_event(&self, event: Event) {
        match event {
            Event::Background => self.stop(LEFT_APP),
            Event::Memory => {
                let busy = self.run.lock().unwrap().is_some();
                // Cargar un modelo grande ya provoca este aviso: solo se corta si es de verdad.
                if !busy || self.runner.left() < 2 * STOP_ROOM {
                    self.stop(LOW_MEMORY);
                }
            }
        }
    }
}

pub struct LocalModels {
    shelf: Arc<dyn Shelf>,
    control: Arc<Control>,
    path: PathBuf,
    headers: Arc<Headers>,
    state: Mutex<State>,
    starting: tokio::sync::Mutex<()>,
    /// Tareas que necesitan la pantalla encendida.
    awake: AtomicUsize,
    pub(crate) http: reqwest::Client,
    pub(crate) hub: String,
    /// Descargas en marcha.
    pub(crate) active: Mutex<HashMap<String, CancellationToken>>,
}

impl LocalModels {
    pub fn new(shelf: Arc<dyn Shelf>, runner: Arc<dyn Runner>, path: PathBuf) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .user_agent(concat!("Nova/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let mut saved: Saved = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::error!(%error, "la lista de carpetas de modelos no se puede leer");
                Saved::default()
            }),
            Err(_) => Saved::default(),
        };
        if let Some(id) = saved.loading.take() {
            saved.crashed = Some(id);
        }
        Ok(Self {
            shelf,
            control: Arc::new(Control { runner, run: Mutex::default(), reason: Mutex::default() }),
            path,
            headers: Arc::default(),
            state: Mutex::new(State { saved, start: None }),
            starting: tokio::sync::Mutex::default(),
            awake: AtomicUsize::default(),
            http,
            hub: HUB.into(),
            active: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn save(&self, saved: &Saved) -> Result<()> {
        let draft = self.path.with_extension("tmp");
        std::fs::write(&draft, serde_json::to_vec(saved)?)
            .and_then(|()| std::fs::rename(&draft, &self.path))
            .context("no se pudo guardar en este dispositivo")
    }

    /// La primera vez, prepara la carpeta de Nova y recupera los permisos guardados.
    async fn ready(&self) -> Result<Start> {
        let _one = self.starting.lock().await;
        if let Some(start) = self.state().start.clone() {
            return Ok(start);
        }
        let control = Arc::clone(&self.control);
        let start = self.shelf.start(Box::new(move |event| control.on_event(event))).await?;
        let sources = self.state().saved.sources.clone();
        for source in sources {
            let opened = self.shelf.open(source.bookmark).await;
            let mut state = self.state();
            let Some(known) = state.saved.sources.iter_mut().find(|known| known.id == source.id) else { continue };
            match opened {
                Ok(picked) => {
                    known.path = Some(picked.path.into());
                    known.bookmark = picked.bookmark;
                }
                Err(error) => tracing::warn!(%error, "no se pudo abrir una carpeta de modelos"),
            }
        }
        let mut state = self.state();
        self.save(&state.saved)?;
        state.start = Some(start.clone());
        Ok(start)
    }

    fn room(&self, start: &Start) -> u64 {
        let room = self.control.runner.room();
        if start.gpu > 0 {
            room.min(start.gpu)
        } else {
            room
        }
    }

    /// La carpeta de Nova y la memoria que puede ocupar un modelo.
    pub(crate) async fn place(&self) -> Result<(PathBuf, u64)> {
        let start = self.ready().await?;
        let room = self.room(&start);
        Ok((start.folder.into(), room))
    }

    pub(crate) fn packages(&self) -> Vec<Package> {
        self.state().saved.packages.clone()
    }

    pub(crate) fn change_packages(&self, change: impl FnOnce(&mut Vec<Package>)) -> Result<()> {
        let mut state = self.state();
        change(&mut state.saved.packages);
        self.save(&state.saved)
    }

    pub(crate) async fn awake(&self, on: bool) {
        // Una descarga y una respuesta pueden coincidir.
        let changed = if on {
            self.awake.fetch_add(1, Ordering::SeqCst) == 0
        } else {
            self.awake.fetch_sub(1, Ordering::SeqCst) == 1
        };
        if changed {
            self.shelf.awake(on).await;
        }
    }

    /// Suelta los archivos del modelo cargado, para poder quitarlos.
    pub(crate) async fn free(&self) -> Result<()> {
        if self.control.run.lock().unwrap().is_some() {
            bail!("Espera a que termine la respuesta o párala antes de quitar un modelo.");
        }
        self.control.runner.unload().await;
        Ok(())
    }

    pub async fn list(&self) -> Result<LocalState> {
        let start = self.ready().await?;
        let room = self.room(&start);
        let (sources, crashed) = {
            let state = self.state();
            (state.saved.sources.clone(), state.saved.crashed.clone())
        };
        let headers = Arc::clone(&self.headers);
        let packages = self.packages();
        let active: Vec<String> = self.active.lock().unwrap().keys().cloned().collect();
        let folder = PathBuf::from(&start.folder);
        let (sources, pending, light) = tokio::task::spawn_blocking(move || {
            let ours = Source {
                id: OURS.into(),
                name: "Archivos → Nova → Modelos".into(),
                file: false,
                bookmark: String::new(),
                path: Some(start.folder.into()),
            };
            let sources = std::iter::once(ours).chain(sources);
            let mut sources: Vec<_> =
                sources.map(|source| describe(source, room, crashed.as_deref(), &headers)).collect();
            let (own, pending) = split(&packages, &folder, &active);
            for model in &mut sources[0].models {
                model.own = own.contains(&model.id);
            }
            let light = light(room, &own, &pending);
            (sources, pending, light)
        })
        .await?;
        Ok(LocalState { room, sources, pending, light })
    }

    /// Deja elegir una carpeta o un archivo. Devuelve el modelo, si es un archivo que se puede usar.
    pub async fn pick(&self, folder: bool) -> Result<Option<String>> {
        self.ready().await?;
        let mut last = None;
        for picked in self.shelf.pick(folder).await? {
            let path = PathBuf::from(&picked.path);
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if !folder && !name.to_lowercase().ends_with(".gguf") {
                self.shelf.close(picked.path).await;
                bail!("Nova usa modelos en formato GGUF: el archivo tiene que acabar en «.gguf».");
            }
            let id = {
                let mut state = self.state();
                let known = state.saved.sources.iter().position(|source| source.path.as_deref() == Some(&path));
                let id = match known {
                    Some(index) => state.saved.sources[index].id.clone(),
                    None => {
                        let id = crate::protocol::new_id();
                        let source =
                            Source { id: id.clone(), name, file: !folder, bookmark: picked.bookmark, path: Some(path) };
                        state.saved.sources.push(source);
                        id
                    }
                };
                self.save(&state.saved)?;
                id
            };
            last = (!folder).then(|| format!("{id}:"));
        }
        Ok(last)
    }

    /// Olvida una carpeta o un archivo. No toca nada de lo que tiene.
    pub async fn remove(&self, id: &str) -> Result<()> {
        // iOS cierra el acceso al archivo: antes hay que soltarlo.
        self.free().await?;
        let path = {
            let mut state = self.state();
            let index = state.saved.sources.iter().position(|source| source.id == id);
            let source = state.saved.sources.remove(index.context("Esa carpeta ya no está.")?);
            self.save(&state.saved)?;
            source.path
        };
        if let Some(path) = path {
            self.shelf.close(path.display().to_string()).await;
        }
        Ok(())
    }

    pub async fn download(&self, id: &str) -> Result<()> {
        let list = self.list().await?;
        let model = list.find(id).context(GONE)?;
        self.shelf.download(model.path.display().to_string()).await
    }

    /// El usuario elige este modelo, sabiendo lo que avisa.
    pub async fn accept(&self, id: &str) -> Result<()> {
        let list = self.list().await?;
        if let Some(problem) = &list.find(id).context(GONE)?.problem {
            bail!("{problem}");
        }
        self.forgive(id)
    }

    fn mark(&self, loading: Option<&str>) {
        let mut state = self.state();
        state.saved.loading = loading.map(str::to_string);
        if let Err(error) = self.save(&state.saved) {
            tracing::error!(%error, "no se pudo apuntar el modelo en uso");
        }
    }

    pub async fn generate(&self, id: &str, request: DeviceRequest, texts: UnboundedSender<String>) -> Result<()> {
        let cancel = self.begin(&request.id);
        let result = self.answer(id, request, texts, cancel).await;
        self.end(result)
    }

    /// Deja la memoria a otro trabajo, sin ningún modelo de texto cargado. Se para
    /// como una respuesta. `work` recibe la memoria que hay; `name` lo identifica
    /// si iOS cierra Nova a mitad.
    pub async fn occupy<T, F>(&self, run: &str, name: &str, work: impl FnOnce(u64, CancellationToken) -> F) -> Result<T>
    where
        F: Future<Output = Result<T>>,
    {
        let cancel = self.begin(run);
        let result = async {
            let start = self.ready().await?;
            self.control.runner.unload().await;
            self.mark(Some(name));
            self.awake(true).await;
            let result = work(self.room(&start), cancel).await;
            self.awake(false).await;
            self.mark(None);
            if result.is_ok() {
                self.forgive(name)?;
            }
            result
        };
        let result = result.await;
        self.end(result)
    }

    /// Nova se cerró la última vez que usaba esto.
    pub fn crashed(&self, name: &str) -> bool {
        self.state().saved.crashed.as_deref() == Some(name)
    }

    fn forgive(&self, name: &str) -> Result<()> {
        let mut state = self.state();
        if state.saved.crashed.as_deref() == Some(name) {
            state.saved.crashed = None;
            self.save(&state.saved)?;
        }
        Ok(())
    }

    fn begin(&self, run: &str) -> CancellationToken {
        let cancel = CancellationToken::new();
        *self.control.reason.lock().unwrap() = None;
        *self.control.run.lock().unwrap() = Some((run.into(), cancel.clone()));
        cancel
    }

    fn end<T>(&self, result: Result<T>) -> Result<T> {
        *self.control.run.lock().unwrap() = None;
        let reason = self.control.reason.lock().unwrap().take();
        match reason {
            Some(reason) if result.is_err() => Err(anyhow!(reason)),
            _ => result,
        }
    }

    async fn answer(
        &self,
        id: &str,
        request: DeviceRequest,
        texts: UnboundedSender<String>,
        cancel: CancellationToken,
    ) -> Result<()> {
        let list = self.list().await?;
        let mut model = list.find(id).context(GONE)?.clone();
        let loaded = self.control.runner.loaded().filter(|plan| plan.path == model.path);
        let plan = match loaded {
            Some(plan) => plan,
            None => {
                // Con la memoria ya libre y medida en este momento.
                self.control.runner.unload().await;
                model = self.list().await?.find(id).context(GONE)?.clone();
                if let Some(problem) = model.problem {
                    bail!("{problem}");
                }
                Plan { path: model.path, context: model.context }
            }
        };
        self.mark(Some(id));
        self.awake(true).await;
        let result = self.control.runner.run(plan, request, texts, cancel).await;
        self.awake(false).await;
        self.mark(None);
        result
    }

    /// `false` si esa respuesta no es de aquí.
    pub fn cancel(&self, id: &str) -> bool {
        let run = self.control.run.lock().unwrap();
        let Some((_, cancel)) = run.as_ref().filter(|(running, _)| running == id) else { return false };
        cancel.cancel();
        true
    }

    /// Deja libre la memoria.
    pub fn release(&self) {
        self.control.runner.release();
    }
}

fn describe(source: Source, room: u64, crashed: Option<&str>, headers: &Headers) -> LocalSource {
    let Source { id, name, file, path, .. } = source;
    let gone = |what: &str| Some(format!("Nova ya no puede abrir {what}. Quítalo y vuelve a elegirlo."));
    let found = match &path {
        None => Folder {
            path: String::new(),
            models: Vec::new(),
            problem: gone(if file { "este archivo" } else { "esta carpeta" }),
        },
        Some(path) if file => match File::open(path.clone()) {
            Some(open) => Folder { path: String::new(), models: models_in(&[open], headers), problem: None },
            None => Folder { path: String::new(), models: Vec::new(), problem: gone("este archivo") },
        },
        Some(path) => scan(path, Path::new(""), headers),
    };
    let root = path.unwrap_or_default();
    let models = found.models.into_iter().map(|model| {
        let inside = Path::new(&model.path).strip_prefix(&root).unwrap_or(Path::new(""));
        fitted(format!("{id}:{}", inside.display()).replace('\\', "/"), model, room, crashed)
    });
    LocalSource { models: models.collect(), id, name, file, problem: found.problem }
}

fn fitted(id: String, model: OwnModel, room: u64, crashed: Option<&str>) -> LocalModel {
    let OwnModel { name, path, size_bytes, mut problem, away, header, .. } = model;
    let (mut fit, mut context, mut warning) = (None, 0, None);
    if let Some(header) = header.filter(|_| problem.is_none()) {
        let (found, tokens, needed) = measure(size_bytes, &header, room);
        fit = Some(found);
        context = tokens;
        match found {
            Room::TooBig if room == 0 => {
                problem =
                    Some("iOS no dice cuánta memoria queda. Cierra Nova, vuelve a abrirla y prueba otra vez.".into());
            }
            Room::TooBig => {
                problem = Some(format!(
                    "No cabe: necesita {} y Nova puede usar {}. Prueba una versión más pequeña, como Q4, o un modelo de menos parámetros.",
                    gigabytes(needed),
                    gigabytes(room)
                ));
            }
            Room::Tight => warning = Some("Cabe justo: puede ir lento, recordar poco o pararse a mitad.".into()),
            Room::Fits => {}
        }
    }
    if problem.is_none() && crashed == Some(id.as_str()) {
        warning = Some(CRASHED.into());
    }
    LocalModel { id, name, size_bytes, room: fit, context, problem, warning, away, own: false, path: path.into() }
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
    use super::*;
    use crate::gguf::testing::gguf;
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use tokio::sync::Notify;

    const GB: u64 = 1 << 30;

    type Notice = Box<dyn Fn(Event) + Send + Sync>;

    /// Archivos de mentira: el permiso guardado es la propia ruta.
    #[derive(Default)]
    struct Folders {
        ours: PathBuf,
        next: Mutex<Vec<PathBuf>>,
        closed: Mutex<Vec<String>>,
        awake: Mutex<bool>,
        event: Mutex<Option<Notice>>,
    }

    impl Shelf for Folders {
        fn start(&self, on_event: Box<dyn Fn(Event) + Send + Sync>) -> BoxFuture<'_, Result<Start>> {
            *self.event.lock().unwrap() = Some(on_event);
            Box::pin(async { Ok(Start { folder: self.ours.display().to_string(), gpu: 0 }) })
        }
        fn pick(&self, _: bool) -> BoxFuture<'_, Result<Vec<Picked>>> {
            let paths = std::mem::take(&mut *self.next.lock().unwrap());
            let picked =
                |path: PathBuf| Picked { path: path.display().to_string(), bookmark: path.display().to_string() };
            Box::pin(async move { Ok(paths.into_iter().map(picked).collect()) })
        }
        fn open(&self, bookmark: String) -> BoxFuture<'_, Result<Picked>> {
            Box::pin(async move {
                anyhow::ensure!(Path::new(&bookmark).exists(), "sin permiso");
                Ok(Picked { path: bookmark.clone(), bookmark })
            })
        }
        fn close(&self, path: String) -> BoxFuture<'_, ()> {
            self.closed.lock().unwrap().push(path);
            Box::pin(async {})
        }
        fn awake(&self, on: bool) -> BoxFuture<'_, ()> {
            *self.awake.lock().unwrap() = on;
            Box::pin(async {})
        }
        fn download(&self, _: String) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[derive(Default)]
    struct Fake {
        room: AtomicU64,
        loaded: Mutex<Option<Plan>>,
        wait: AtomicBool,
        started: Notify,
    }

    impl Runner for Fake {
        fn left(&self) -> u64 {
            self.room()
        }
        fn room(&self) -> u64 {
            self.room.load(Ordering::Relaxed)
        }
        fn loaded(&self) -> Option<Plan> {
            self.loaded.lock().unwrap().clone()
        }
        fn run(
            &self,
            plan: Plan,
            _: DeviceRequest,
            texts: UnboundedSender<String>,
            cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<()>> {
            *self.loaded.lock().unwrap() = Some(plan);
            Box::pin(async move {
                let _ = texts.send("hola".into());
                self.started.notify_one();
                if self.wait.load(Ordering::Relaxed) {
                    cancel.cancelled().await;
                    bail!("Cancelado");
                }
                Ok(())
            })
        }
        fn unload(&self) -> BoxFuture<'_, ()> {
            self.release();
            Box::pin(async {})
        }
        fn release(&self) {
            *self.loaded.lock().unwrap() = None;
        }
    }

    struct Phone {
        root: tempfile::TempDir,
        shelf: Arc<Folders>,
        runner: Arc<Fake>,
        models: Arc<LocalModels>,
    }

    impl Phone {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let ours = root.path().join("Modelos");
            std::fs::create_dir(&ours).unwrap();
            let shelf = Arc::new(Folders { ours, ..Folders::default() });
            let runner = Arc::new(Fake { room: AtomicU64::new(6 * GB), ..Fake::default() });
            let models =
                LocalModels::new(shelf.clone(), runner.clone(), root.path().join("device-models.json")).unwrap();
            Self { root, shelf, runner, models: Arc::new(models) }
        }

        fn reopen(&mut self) {
            let path = self.root.path().join("device-models.json");
            self.models = Arc::new(LocalModels::new(self.shelf.clone(), self.runner.clone(), path).unwrap());
        }

        /// Archivo del tamaño pedido que casi no ocupa disco.
        fn put(&self, name: &str, size: u64) -> PathBuf {
            let path = self.root.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, gguf("qwen35", "qwen2", None, None)).unwrap();
            std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(size).unwrap();
            path
        }

        async fn ask(&self, id: &str) -> Result<()> {
            let (texts, _seen) = tokio::sync::mpsc::unbounded_channel();
            let request = DeviceRequest {
                id: "run".into(),
                instructions: String::new(),
                history: vec![],
                prompt: "hola".into(),
                meter: Default::default(),
            };
            self.models.generate(id, request, texts).await
        }
    }

    #[test]
    fn the_conversation_shrinks_before_giving_up() {
        let header = |token_bytes, context_length| OwnHeader {
            architecture: "qwen35".into(),
            width: None,
            context_length,
            token_bytes,
            projector: false,
            problem: None,
        };
        // 128 KB por token: 1 GB con 8.192.
        let usual = header(Some(128 << 10), Some(32_768));
        assert_eq!(measure(2 * GB, &usual, 6 * GB).0, Room::Fits);
        assert_eq!(measure(2 * GB, &usual, 6 * GB).1, 8_192);
        assert_eq!(measure(3 * GB, &usual, 5 * GB).1, 4_096, "mejor holgado que largo");
        assert_eq!(
            (measure(4 * GB, &usual, 5 * GB + 200 * MB).0, measure(4 * GB, &usual, 5 * GB + 200 * MB).1),
            (Room::Tight, 2_048)
        );
        assert_eq!(measure(5 * GB, &usual, 5 * GB).0, Room::TooBig);
        assert_eq!(measure(GB, &usual, 0).0, Room::TooBig);
        assert_eq!(measure(GB, &header(None, Some(1_024)), 6 * GB).1, 1_024);
        assert_eq!(measure(u64::MAX, &header(Some(u64::MAX), None), 6 * GB).0, Room::TooBig);
    }

    #[tokio::test]
    async fn lists_nova_folder_and_the_chosen_ones_and_never_deletes() {
        let mut phone = Phone::new();
        phone.put("Modelos/Chico.gguf", 2 * GB);
        phone.put("Modelos/Enorme.gguf", 30 * GB);
        let mine = phone.put("Mios/dentro/Otro.gguf", GB);
        phone.shelf.next.lock().unwrap().push(phone.root.path().join("Mios"));
        assert_eq!(phone.models.pick(true).await.unwrap(), None);
        let list = phone.models.list().await.unwrap();
        assert_eq!(list.sources.len(), 2);
        let small = &list.sources[0].models[0];
        assert_eq!((small.id.as_str(), small.room), ("nova:Chico.gguf", Some(Room::Fits)));
        assert!(list.light.iter().any(|light| light.size_bytes > 2 * GB));
        phone.runner.room.store(2 * GB, Ordering::Relaxed);
        let tight = phone.models.list().await.unwrap().light;
        assert!(!tight.is_empty() && tight.iter().all(|light| light.size_bytes < GB));
        phone.runner.room.store(6 * GB, Ordering::Relaxed);
        let huge = list.find("nova:Enorme.gguf").unwrap();
        assert!(huge.problem.as_ref().unwrap().contains("puede usar 6,0 GB"), "{huge:?}");
        assert!(phone.models.accept("nova:Enorme.gguf").await.is_err());
        let other = list.sources[1].models[0].id.clone();
        assert!(other.ends_with(":dentro/Otro.gguf"));
        assert!(list.status(&other, "iPhone".into()).available);

        // El permiso se recupera al abrir otra vez, con el mismo identificador.
        phone.reopen();
        assert!(phone.models.list().await.unwrap().find(&other).is_some());
        phone.models.remove(other.split(':').next().unwrap()).await.unwrap();
        let list = phone.models.list().await.unwrap();
        assert!(list.find(&other).is_none() && !list.status(&other, "iPhone".into()).available);
        assert!(mine.is_file());
        assert_eq!(phone.shelf.closed.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_single_file_and_a_lost_one() {
        let mut phone = Phone::new();
        let file = phone.put("Descargas/Suelto.gguf", GB);
        phone.shelf.next.lock().unwrap().push(phone.put("Descargas/notas.txt", 10));
        assert!(phone.models.pick(false).await.is_err());
        phone.shelf.next.lock().unwrap().push(file.clone());
        let id = phone.models.pick(false).await.unwrap().unwrap();
        phone.shelf.next.lock().unwrap().push(file.clone());
        assert_eq!(phone.models.pick(false).await.unwrap().as_ref(), Some(&id), "elegido dos veces, sale una");
        phone.models.accept(&id).await.unwrap();
        phone.ask(&id).await.unwrap();
        assert_eq!(phone.runner.loaded().unwrap().path, file);
        assert_eq!(phone.models.pick(false).await.unwrap(), None, "cancelar no es un error");

        std::fs::remove_file(&file).unwrap();
        phone.reopen();
        let list = phone.models.list().await.unwrap();
        assert!(list.sources[1].problem.is_some() && list.sources[1].models.is_empty());
        assert!(phone.ask(&id).await.is_err());
    }

    #[tokio::test]
    async fn leaving_nova_stops_the_reply_and_frees_the_memory() {
        let phone = Phone::new();
        phone.put("Modelos/Chico.gguf", GB);
        phone.runner.wait.store(true, Ordering::Relaxed);
        for (event, message) in [(Event::Background, LEFT_APP), (Event::Memory, LOW_MEMORY)] {
            phone.runner.room.store(6 * GB, Ordering::Relaxed);
            let leave = async {
                phone.runner.started.notified().await;
                // Con sitio de sobra, el aviso de memoria no corta la respuesta.
                phone.shelf.event.lock().unwrap().as_ref().unwrap()(Event::Memory);
                assert!(phone.runner.loaded().is_some() && *phone.shelf.awake.lock().unwrap());
                phone.runner.room.store(MB, Ordering::Relaxed);
                phone.shelf.event.lock().unwrap().as_ref().unwrap()(event);
            };
            let (result, ()) = tokio::join!(phone.ask("nova:Chico.gguf"), leave);
            assert_eq!(result.unwrap_err().to_string(), message);
            assert!(phone.runner.loaded().is_none() && !*phone.shelf.awake.lock().unwrap());
        }
        phone.runner.room.store(6 * GB, Ordering::Relaxed);
        let stop = async {
            phone.runner.started.notified().await;
            assert!(!phone.models.cancel("otra") && phone.models.cancel("run"));
        };
        let (result, ()) = tokio::join!(phone.ask("nova:Chico.gguf"), stop);
        assert_eq!(result.unwrap_err().to_string(), "Cancelado");
    }

    #[tokio::test]
    async fn after_a_crash_it_asks_before_trying_again() {
        let mut phone = Phone::new();
        phone.put("Modelos/Chico.gguf", GB);
        let id = "nova:Chico.gguf";
        phone.models.list().await.unwrap();
        phone.models.mark(Some(id));
        phone.reopen();
        let list = phone.models.list().await.unwrap();
        assert_eq!(list.find(id).unwrap().warning.as_deref(), Some(CRASHED));
        assert!(!list.status(id, "iPhone".into()).available);
        phone.models.accept(id).await.unwrap();
        assert!(phone.models.list().await.unwrap().status(id, "iPhone".into()).available);
        phone.ask(id).await.unwrap();
        phone.reopen();
        assert!(phone.models.list().await.unwrap().find(id).unwrap().warning.is_none());
    }

    #[tokio::test]
    async fn downloads_go_to_nova_folder_and_only_those_are_deleted() {
        let mut phone = Phone::new();
        let hub = crate::model_search::testing::FakeHub::start().await;
        let point = |models: &mut Arc<LocalModels>| {
            let models = Arc::get_mut(models).unwrap();
            models.hub = hub.url.clone();
            models.http = reqwest::Client::builder().no_proxy().build().unwrap();
        };
        point(&mut phone.models);
        let found = phone.models.search("", Default::default(), Default::default()).await.unwrap();
        assert!(found.results.iter().any(|model| model.repo == "ana/Chat-4B-GGUF"));
        let repo = "ana/Raro-GGUF";
        assert!(phone.models.details(repo).await.unwrap().problem.is_some());

        let repo = "ana/Chat-4B-GGUF";
        let details = phone.models.details(repo).await.unwrap();
        let best = details.variants.iter().find(|variant| variant.recommended).unwrap();
        assert!(details.projector.is_none() && !details.vision, "en el iPhone solo hay texto");
        let (events, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let on_event: crate::device_downloads::OnEvent = Arc::new(move |event| drop(events.send(event)));
        phone.models.install(repo, &best.id, on_event).await.unwrap();
        loop {
            let crate::protocol::ServerEvent::DownloadProgress { download } = seen.recv().await.unwrap() else {
                continue;
            };
            if download.done {
                assert_eq!(download.error, None);
                break;
            }
        }
        let id = format!("nova:{repo}/{}", best.id);
        let file = phone.shelf.ours.join(repo).join(&best.id);
        let mine = phone.put("Modelos/ana/Mio.gguf", GB);
        phone.reopen();
        let list = phone.models.list().await.unwrap();
        assert!(list.find(&id).unwrap().own && file.is_file() && list.pending.is_empty());
        assert!(!list.find("nova:ana/Mio.gguf").unwrap().own);
        assert!(phone.models.delete("nova:ana/Mio.gguf").await.is_err());
        phone.models.delete(&id).await.unwrap();
        assert!(!file.exists() && !phone.shelf.ours.join(repo).exists() && mine.is_file());
        assert!(phone.models.list().await.unwrap().find(&id).is_none());
    }
}

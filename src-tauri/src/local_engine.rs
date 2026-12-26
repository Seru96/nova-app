//! Motor embebido con llama.cpp: sin Ollama ni procesos aparte.
//!
//! Un único hilo es dueño del modelo y atiende las peticiones de una en una.
//! El modelo se carga con la primera petición y se descarga tras un rato sin
//! uso, para no ocupar la memoria de la GPU cuando nadie lo necesita.

use crate::model_engine::{GenerateRequest, LocalModel, ModelEngine, TokenSink};
use crate::placement::Memory;
use crate::protocol::{EngineState, EngineStatus};
use crate::settings::{EngineSettings, Settings};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex, RwLock};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

type StatusCallback = Arc<dyn Fn() + Send + Sync>;

enum Job {
    Generate {
        request: GenerateRequest,
        settings: EngineSettings,
        sink: Option<TokenSink>,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<String>>,
    },
    Embed {
        text: String,
        settings: EngineSettings,
        reply: oneshot::Sender<Result<Vec<f32>>>,
    },
    /// Carga el modelo que digan los ajustes cuando le llegue el turno.
    Load,
    Lend { ready: oneshot::Sender<()>, until: mpsc::Receiver<()> },
    Unload {
        reply: oneshot::Sender<()>,
    },
}

#[derive(Default)]
struct Shared {
    state: EngineState,
    error: Option<String>,
    cpu_notice: Option<String>,
    memory: Option<Memory>,
}

/// Si la visión de un modelo funciona. Se recuerda para no leer el archivo cada vez.
#[derive(Default)]
struct VisionCheck {
    model: String,
    mmproj: String,
    problem: Option<String>,
}

impl VisionCheck {
    fn problem(&mut self, settings: &EngineSettings) -> Option<String> {
        let (model, mmproj) = (settings.model_path.trim(), settings.mmproj_path.trim());
        if !file_exists(mmproj) {
            return None;
        }
        if self.model != model || self.mmproj != mmproj {
            let problem = crate::gguf::projector_problem(Path::new(mmproj));
            *self = Self { model: model.into(), mmproj: mmproj.into(), problem };
        }
        self.problem.clone()
    }
}

pub struct LocalEngine {
    settings: Arc<RwLock<Settings>>,
    jobs: mpsc::Sender<Job>,
    shared: Arc<Mutex<Shared>>,
    vision: Arc<Mutex<VisionCheck>>,
}

impl LocalEngine {
    /// `on_status` se llama cada vez que cambia el estado del modelo.
    pub fn start(settings: Arc<RwLock<Settings>>, on_status: StatusCallback) -> Result<Self> {
        let (jobs, inbox) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared { state: EngineState::Idle, ..Shared::default() }));
        let worker_shared = Arc::clone(&shared);
        let worker_settings = Arc::clone(&settings);
        let vision = Arc::new(Mutex::new(VisionCheck::default()));
        let worker_vision = Arc::clone(&vision);
        std::thread::Builder::new().name("nova-llm".into()).spawn(move || {
            let measured = Arc::clone(&worker_shared);
            let noticed = Arc::clone(&worker_shared);
            worker::run(
                inbox,
                worker_settings,
                worker_vision,
                move |memory| measured.lock().unwrap().memory = Some(memory),
                move |notice| noticed.lock().unwrap().cpu_notice = notice,
                move |state, error| {
                    let mut shared = worker_shared.lock().unwrap();
                    shared.state = state;
                    shared.error = error;
                    drop(shared);
                    on_status();
                },
            );
        })?;
        Ok(Self { settings, jobs, shared, vision })
    }

    fn vision_problem(&self) -> Option<String> {
        self.vision.lock().unwrap().problem(&self.engine_settings())
    }

    fn engine_settings(&self) -> EngineSettings {
        self.settings.read().unwrap().engine.clone()
    }

    async fn submit<T>(&self, job: Job, answer: oneshot::Receiver<T>) -> Result<T> {
        self.jobs.send(job).map_err(|_| anyhow!("el motor local se ha detenido"))?;
        answer.await.map_err(|_| anyhow!("el motor local se ha detenido"))
    }
}

fn file_exists(path: &str) -> bool {
    !path.trim().is_empty() && Path::new(path.trim()).is_file()
}

#[async_trait]
impl ModelEngine for LocalEngine {
    fn name(&self) -> String {
        let path = self.engine_settings().model_path;
        let stem = Path::new(path.trim()).file_stem().map(|stem| stem.to_string_lossy().into_owned());
        format!("local · {}", stem.unwrap_or_else(|| "sin modelo".into()))
    }

    fn is_local(&self) -> bool {
        true
    }

    fn supports_vision(&self) -> bool {
        file_exists(&self.engine_settings().mmproj_path) && self.vision_problem().is_none()
    }

    fn context_window(&self) -> usize {
        self.engine_settings().context_size as usize
    }

    async fn generate(
        &self,
        request: GenerateRequest,
        sink: Option<TokenSink>,
        cancel: CancellationToken,
    ) -> Result<String> {
        let (reply, answer) = oneshot::channel();
        let settings = self.engine_settings();
        self.submit(Job::Generate { request, settings, sink, cancel, reply }, answer).await?
    }

    async fn embed(&self, text: &str) -> Result<Option<Vec<f32>>> {
        let settings = self.engine_settings();
        if !cfg!(feature = "local-llm") || !file_exists(&settings.embedding_model_path) {
            return Ok(None);
        }
        let (reply, answer) = oneshot::channel();
        let job = Job::Embed { text: text.into(), settings, reply };
        self.submit(job, answer).await?.map(Some)
    }

    async fn lend(&self) -> Result<mpsc::Sender<()>> {
        let (ready, answer) = oneshot::channel();
        let (guard, until) = mpsc::channel();
        self.submit(Job::Lend { ready, until }, answer).await?;
        Ok(guard)
    }

    async fn unload(&self) {
        let (reply, answer) = oneshot::channel();
        // Si el hilo ya no existe, no queda nada que descargar.
        let _ = self.submit(Job::Unload { reply }, answer).await;
    }
}

impl LocalModel for LocalEngine {
    fn is_available(&self) -> bool {
        cfg!(feature = "local-llm") && file_exists(&self.engine_settings().model_path)
    }

    fn memory(&self) -> Option<Memory> {
        self.shared.lock().unwrap().memory
    }

    fn with_model(&self, path: &str, mmproj: &str) -> Option<Arc<dyn ModelEngine>> {
        let mut settings = self.settings.read().unwrap().clone();
        settings.engine.model_path = path.into();
        settings.engine.mmproj_path = mmproj.into();
        Some(Arc::new(Self {
            settings: Arc::new(RwLock::new(settings)),
            jobs: self.jobs.clone(),
            shared: Arc::clone(&self.shared),
            vision: Arc::default(),
        }))
    }

    fn preload(&self) {
        // Si el hilo ya no existe, el error saldrá al preguntar.
        let _ = self.jobs.send(Job::Load);
    }

    fn status(&self) -> EngineStatus {
        let vision_problem = self.vision_problem();
        let shared = self.shared.lock().unwrap();
        let state = if self.is_available() { shared.state } else { EngineState::Unconfigured };
        EngineStatus {
            screen: None,
            can_redesign: None,
            state,
            engine: self.name(),
            vision: self.supports_vision(),
            // También en `detail`: es lo que enseña un móvil sin actualizar.
            detail: shared.error.clone().or(shared.cpu_notice.clone()).or(vision_problem),
            cpu_notice: shared.cpu_notice.clone(),
        }
    }
}

#[cfg(not(feature = "local-llm"))]
mod worker {
    use super::*;

    pub fn run(
        inbox: mpsc::Receiver<Job>,
        _settings: Arc<RwLock<Settings>>,
        _vision: Arc<Mutex<VisionCheck>>,
        _measured: impl Fn(Memory),
        _noticed: impl Fn(Option<String>),
        _status: impl Fn(EngineState, Option<String>),
    ) {
        let missing = || anyhow!("Esta versión de Nova se compiló sin inferencia local.");
        for job in inbox {
            // Si quien preguntó ya no espera, la respuesta sobra.
            match job {
                Job::Generate { reply, .. } => drop(reply.send(Err(missing()))),
                Job::Embed { reply, .. } => drop(reply.send(Err(missing()))),
                Job::Lend { ready, until } => {
                    let _ = ready.send(());
                    let _ = until.recv();
                }
                Job::Unload { reply } => drop(reply.send(())),
                Job::Load => {}
            }
        }
    }
}

#[cfg(feature = "local-llm")]
mod worker {
    use super::*;
    use crate::kept_context::{marks, Kept};
    use crate::llama_text::{build_prompt, context_params, take_utf8, threads, BATCH};
    use crate::model_engine::{without_loop, CutShort, OutputFormat, CANCELLED};
    use crate::placement::GPU_MARGIN;
    use anyhow::{bail, Context};
    use base64::Engine;
    use llama_cpp_2::context::params::{LlamaContextParams, LlamaPoolingType};
    use llama_cpp_2::context::LlamaContext;
    use llama_cpp_2::llama_backend::LlamaBackend;
    use llama_cpp_2::llama_batch::LlamaBatch;
    use llama_cpp_2::model::params::LlamaModelParams;
    use llama_cpp_2::model::LlamaModel;
    use llama_cpp_2::mtmd::{
        mtmd_default_marker, MtmdBitmap, MtmdContext, MtmdContextParams, MtmdEvalError, MtmdInputText,
    };
    use llama_cpp_2::sampling::LlamaSampler;
    use llama_cpp_2::token::data::LlamaTokenData;
    use llama_cpp_2::token::data_array::LlamaTokenDataArray;
    use llama_cpp_2::token::LlamaToken;
    use llama_cpp_2::{list_llama_ggml_backend_devices, DecodeError, LlamaBackendDeviceType};
    use std::ffi::CString;
    use std::num::NonZeroU32;
    use std::time::{Duration, Instant};

    const VISION_FAILED: &str = "No puede ver imágenes: no se ha podido cargar su archivo de visión. Con texto funciona igual.";
    /// Cuánto se guarda lo leído sin que llegue otra petición.
    const KEEP_READ: Duration = Duration::from_secs(60);
    const EMBED_CONTEXT: u32 = 2048;
    /// A partir de aquí `gpu_layers` significa «todas las que quepan».
    const ALL_LAYERS: u32 = 999;
    /// `GGML_LOG_LEVEL_ERROR`, que `llama-cpp-2` no exporta. Su tipo tiene signo en
    /// Windows y no lo tiene en macOS ni en Linux.
    const LOG_ERROR: i32 = 4;

    /// Lo que obliga a recargar el modelo si cambia.
    #[derive(Clone, PartialEq)]
    struct ChatKey {
        model: String,
        mmproj: String,
        gpu_layers: u32,
        // El reparto entre GPU y RAM reserva sitio para el contexto.
        context_size: u32,
    }

    struct Chat {
        key: ChatKey,
        // También apunta al modelo.
        kept: Option<Kept>,
        // `vision` apunta al modelo: se declara antes para liberarse antes.
        vision: Option<MtmdContext>,
        model: LlamaModel,
        /// `false` si se ha cargado sin tocar la gráfica.
        gpu: bool,
        cpu_notice: Option<String>,
    }

    struct Embedder {
        path: String,
        model: LlamaModel,
        gpu: bool,
    }

    /// Por qué contesta el procesador cuando los ajustes piden la gráfica.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Slow {
        NoGpu,
        NoRoom,
        LoadFailed,
        RunFailed,
        Vision,
    }

    impl Slow {
        fn text(self) -> String {
            let reason = match self {
                Slow::NoGpu => "no encuentra ninguna tarjeta gráfica que pueda usar. Actualiza sus controladores y reinicia Nova.",
                Slow::NoRoom => "la gráfica no tiene memoria libre para este modelo. Cierra otros programas que la usen.",
                Slow::LoadFailed => {
                    "el modelo no ha podido cargarse en la gráfica. Puede que otro programa ocupe su memoria o que haya \
                     que actualizar sus controladores."
                }
                Slow::RunFailed => "la gráfica ha fallado al usar el modelo. Puede que haya que actualizar sus controladores.",
                Slow::Vision => {
                    return "El modelo va en la gráfica, pero lee las imágenes con el procesador, que es más lento: su \
                            archivo de visión no ha podido cargarse en ella."
                        .into()
                }
            };
            // Las tarjetas se buscan solo al arrancar.
            let again = match self {
                Slow::NoGpu => "",
                _ => " La próxima vez que cargue el modelo volverá a probar la gráfica.",
            };
            format!("Nova usa solo el procesador, que es más lento: {reason}{again}")
        }
    }

    #[derive(Debug, thiserror::Error)]
    #[error("no hay memoria suficiente para el contexto; reduce su tamaño o las capas en GPU")]
    struct NoContext;

    /// Fallos que puede causar la gráfica. Los demás darían igual en el procesador.
    fn may_be_gpu(error: &anyhow::Error) -> bool {
        error.is::<NoContext>()
            || error.is::<MtmdEvalError>()
            || matches!(error.downcast_ref::<DecodeError>(), Some(DecodeError::Unknown(_)))
    }

    /// Primero la gráfica. Si falla, el procesador, y si también falla, el problema
    /// no era la gráfica.
    fn gpu_or_cpu<T>(gpu: impl FnOnce() -> Result<T>, cpu: impl FnOnce() -> Result<T>) -> Result<(T, bool)> {
        match gpu() {
            Ok(loaded) => Ok((loaded, true)),
            Err(error) => {
                tracing::warn!(error = format!("{error:#}"), "la gráfica no ha podido con el modelo; se prueba sin ella");
                cpu().map(|loaded| (loaded, false))
            }
        }
    }

    pub fn run(
        inbox: mpsc::Receiver<Job>,
        settings: Arc<RwLock<Settings>>,
        vision: Arc<Mutex<VisionCheck>>,
        measured: impl Fn(Memory),
        noticed: impl Fn(Option<String>),
        status: impl Fn(EngineState, Option<String>),
    ) {
        let backend = match LlamaBackend::init() {
            // Los errores de llama.cpp llegan al registro de Nova por `tracing`.
            Ok(backend) => backend,
            Err(error) => {
                status(EngineState::Error, Some(format!("llama.cpp no arranca: {error}")));
                return;
            }
        };
        measured(memory(&backend));
        let mut chat: Option<Chat> = None;
        let mut embedder: Option<Embedder> = None;
        // El modelo con el que ha fallado la gráfica mientras contestaba. Se olvida al descargarlo.
        let mut avoid_gpu: Option<String> = None;
        let mut last_use = Instant::now();
        loop {
            let loaded = chat.is_some() || embedder.is_some();
            let job = if loaded {
                match inbox.recv_timeout(Duration::from_secs(5)) {
                    Ok(job) => job,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // Lo leído ocupa mucho y solo ahorra tiempo mientras se trabaja.
                        if last_use.elapsed() > KEEP_READ {
                            if let Some(chat) = &mut chat {
                                chat.kept = None;
                            }
                        }
                        let limit = settings.read().unwrap().engine.idle_unload_secs;
                        if limit > 0 && last_use.elapsed() > Duration::from_secs(limit) {
                            (chat, embedder, avoid_gpu) = (None, None, None);
                            noticed(None);
                            status(EngineState::Idle, None);
                        }
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match inbox.recv() {
                    Ok(job) => job,
                    Err(_) => return,
                }
            };
            match job {
                Job::Lend { ready, until } => {
                    (chat, embedder, avoid_gpu) = (None, None, None);
                    noticed(None);
                    status(EngineState::Idle, None);
                    let _ = ready.send(());
                    let _ = until.recv();
                }
                Job::Unload { reply } => {
                    (chat, embedder, avoid_gpu) = (None, None, None);
                    noticed(None);
                    status(EngineState::Idle, None);
                    let _ = reply.send(());
                }
                Job::Load => {
                    let now = settings.read().unwrap().engine.clone();
                    let loaded = ensure_chat(&backend, &mut chat, &now, &vision, &avoid_gpu, &status).map(|_| ());
                    noticed(chat.as_ref().and_then(|chat| chat.cpu_notice.clone()));
                    match loaded {
                        Ok(()) => status(EngineState::Ready, None),
                        Err(error) => status(EngineState::Error, Some(format!("{error:#}"))),
                    }
                }
                Job::Embed { text, settings, reply } => {
                    let mut result = embed(&backend, &mut embedder, &settings, &text, true);
                    if result.is_err() && chat.as_mut().is_some_and(|chat| chat.kept.take().is_some()) {
                        // Lo guardado del chat ocupa memoria que puede hacer falta aquí.
                        embedder = None;
                        result = embed(&backend, &mut embedder, &settings, &text, true);
                    }
                    if result.is_err() && embedder.as_ref().is_some_and(|loaded| loaded.gpu) {
                        embedder = None;
                        result = embed(&backend, &mut embedder, &settings, &text, false);
                    }
                    let _ = reply.send(result);
                }
                Job::Generate { request, settings, sink, cancel, reply } => {
                    let attempt = |chat: &mut Option<Chat>, avoid_gpu: &Option<String>, request, sent: &mut bool| {
                        let loaded = ensure_chat(&backend, chat, &settings, &vision, avoid_gpu, &status);
                        noticed(loaded.as_ref().ok().and_then(|chat| chat.cpu_notice.clone()));
                        let chat = loaded?;
                        status(EngineState::Generating, None);
                        generate(&backend, chat, &settings, request, sink.as_ref(), &cancel, sent)
                    };
                    let mut sent = false;
                    let mut result = attempt(&mut chat, &avoid_gpu, request.clone(), &mut sent);
                    let failed = result.as_ref().is_err_and(may_be_gpu) && chat.as_ref().is_some_and(|chat| chat.gpu);
                    if failed && !cancel.is_cancelled() {
                        tracing::warn!(error = ?result, "la gráfica ha fallado al contestar; se sigue sin ella");
                        chat = None;
                        avoid_gpu = Some(settings.model_path.trim().to_string());
                        if sent {
                            // Repetirla entera duplicaría lo que ya se ha escrito en el chat.
                            result = result.context(
                                "La gráfica ha fallado a mitad de la respuesta. Envía el mensaje otra vez y Nova usará el procesador",
                            );
                        } else {
                            result = attempt(&mut chat, &avoid_gpu, request, &mut sent);
                            if result.as_ref().is_err_and(may_be_gpu) {
                                // Falla igual sin la gráfica: no era ella.
                                (chat, avoid_gpu) = (None, None);
                                noticed(None);
                            }
                        }
                    }
                    match (&result, &chat) {
                        (_, Some(_)) => status(EngineState::Ready, None),
                        (Err(error), None) => status(EngineState::Error, Some(format!("{error:#}"))),
                        (Ok(_), None) => status(EngineState::Idle, None),
                    }
                    let _ = reply.send(result);
                }
            }
            last_use = Instant::now();
        }
    }

    fn memory(backend: &LlamaBackend) -> Memory {
        let mut memory = Memory::default();
        for device in list_llama_ggml_backend_devices(backend) {
            match device.device_type {
                LlamaBackendDeviceType::Gpu => {
                    memory.gpu_total += device.memory_total as u64;
                    memory.gpu_free += device.memory_free as u64;
                    // Metal se presenta como GPU normal aunque comparta la memoria.
                    memory.unified |= cfg!(target_os = "macos");
                }
                LlamaBackendDeviceType::Cpu => memory.ram_total = device.memory_total as u64,
                _ => {}
            }
        }
        memory
    }

    fn load_model(backend: &LlamaBackend, path: &str, gpu_layers: u32) -> Result<LlamaModel> {
        let params = LlamaModelParams::default().with_n_gpu_layers(gpu_layers);
        LlamaModel::load_from_file(backend, path, &params)
            .with_context(|| format!("no se pudo cargar {path}"))
    }

    /// Sin usar la gráfica para nada. Con cero capas seguiría ayudando con el texto largo.
    fn load_on_cpu(backend: &LlamaBackend, path: &str) -> Result<LlamaModel> {
        let params = LlamaModelParams::default().with_n_gpu_layers(0).with_devices(backend, &[])?;
        LlamaModel::load_from_file(backend, path, &params)
            .with_context(|| format!("no se pudo cargar {path}"))
    }

    fn has_gpu(backend: &LlamaBackend) -> bool {
        list_llama_ggml_backend_devices(backend)
            .iter()
            .any(|device| matches!(device.device_type, LlamaBackendDeviceType::Gpu | LlamaBackendDeviceType::IntegratedGpu))
    }

    /// Con todas las capas en la GPU, llama.cpp mide antes la memoria libre. Si el
    /// modelo no cabe, deja en RAM lo que menos se usa: los expertos de un MoE o,
    /// si no los hay, capas enteras. Las tablas enormes, como la de n-gramas de
    /// Qwen4, se leen del disco según hacen falta porque el archivo va mapeado.
    ///
    /// Devuelve también si al final no ha quedado sitio en la GPU para ninguna capa.
    fn load_on_gpu(backend: &LlamaBackend, key: &ChatKey) -> Result<(LlamaModel, bool)> {
        if key.gpu_layers < ALL_LAYERS {
            return Ok((load_model(backend, &key.model, key.gpu_layers)?, false));
        }
        let vision = std::fs::metadata(&key.mmproj).map_or(0, |file| file.len() as usize);
        let mut margins = vec![GPU_MARGIN as usize + vision + vision / 2; llama_cpp_2::max_devices()];
        let path = CString::new(key.model.as_str()).context("ruta del modelo no válida")?;
        let mut context = context_params(key.context_size);
        let mut params = std::pin::pin!(LlamaModelParams::default());
        if let Err(error) =
            params.as_mut().fit_params(&path, &mut context, &mut margins, key.context_size, None, LOG_ERROR as _)
        {
            tracing::warn!(%error, "no se pudo repartir el modelo; se intenta entero en la GPU");
            return Ok((load_model(backend, &key.model, key.gpu_layers)?, false));
        }
        tracing::info!(
            capas_gpu = params.n_gpu_layers(),
            en_ram = params.tensor_buft_override_patterns().len(),
            "modelo repartido"
        );
        let model = LlamaModel::load_from_file(backend, &key.model, &params)
            .with_context(|| format!("no se pudo cargar {}", key.model))?;
        Ok((model, params.n_gpu_layers() == 0))
    }

    /// El modelo, si usa la gráfica y, si no la usa pudiendo pedirse, el motivo.
    fn load_chat_model(
        backend: &LlamaBackend,
        key: &ChatKey,
        avoid_gpu: bool,
    ) -> Result<(LlamaModel, bool, Option<Slow>)> {
        if key.gpu_layers == 0 {
            // Lo ha elegido el usuario en Ajustes.
            return Ok((load_model(backend, &key.model, 0)?, false, None));
        }
        let skip = if avoid_gpu {
            Some(Slow::RunFailed)
        } else if !has_gpu(backend) {
            Some(Slow::NoGpu)
        } else {
            None
        };
        if skip.is_some() {
            return Ok((load_on_cpu(backend, &key.model)?, false, skip));
        }
        let ((model, no_room), gpu) =
            gpu_or_cpu(|| load_on_gpu(backend, key), || Ok((load_on_cpu(backend, &key.model)?, false)))?;
        let slow = match (gpu, no_room) {
            (false, _) => Some(Slow::LoadFailed),
            (true, true) => Some(Slow::NoRoom),
            (true, false) => None,
        };
        Ok((model, gpu, slow))
    }

    fn ensure_chat<'a>(
        backend: &LlamaBackend,
        chat: &'a mut Option<Chat>,
        settings: &EngineSettings,
        checked: &Mutex<VisionCheck>,
        avoid_gpu: &Option<String>,
        status: &impl Fn(EngineState, Option<String>),
    ) -> Result<&'a mut Chat> {
        let mmproj = settings.mmproj_path.trim();
        let sees = file_exists(mmproj) && checked.lock().unwrap().problem(settings).is_none();
        let key = ChatKey {
            model: settings.model_path.trim().to_string(),
            mmproj: if sees { mmproj.to_string() } else { String::new() },
            gpu_layers: settings.gpu_layers,
            context_size: settings.context_size,
        };
        if chat.as_ref().is_some_and(|loaded| loaded.key != key) {
            *chat = None;
        }
        if chat.is_none() {
            status(EngineState::Loading, None);
            let avoid = avoid_gpu.as_ref().is_some_and(|model| *model == key.model);
            let (model, gpu, mut slow) = load_chat_model(backend, &key, avoid)?;
            let vision = if key.mmproj.is_empty() {
                None
            } else {
                let load = |use_gpu| {
                    let params =
                        MtmdContextParams { use_gpu, print_timings: false, n_threads: threads(), ..MtmdContextParams::default() };
                    Ok(MtmdContext::init_from_file(&key.mmproj, &model, &params)?)
                };
                let loaded = if gpu && key.gpu_layers > 0 {
                    gpu_or_cpu(|| load(true), || load(false))
                } else {
                    load(false).map(|vision| (vision, true))
                };
                match loaded {
                    Ok((vision, as_asked)) => {
                        if !as_asked {
                            slow.get_or_insert(Slow::Vision);
                        }
                        Some(vision)
                    }
                    // Con texto funciona igual: el modelo se usa sin visión.
                    Err(error) => {
                        tracing::warn!(%error, archivo = key.mmproj, "no se pudo cargar la visión del modelo");
                        checked.lock().unwrap().problem = Some(VISION_FAILED.into());
                        None
                    }
                }
            };
            // Sin visión, la clave queda como la calculará la próxima petición.
            let key = if vision.is_some() { key } else { ChatKey { mmproj: String::new(), ..key } };
            *chat = Some(Chat { key, kept: None, vision, model, gpu, cpu_notice: slow.map(Slow::text) });
        }
        chat.as_mut().context("modelo no cargado")
    }

    fn context<'a>(
        backend: &LlamaBackend,
        model: &'a LlamaModel,
        settings: &EngineSettings,
    ) -> Result<LlamaContext<'a>> {
        let size = settings.context_size.min(model.n_ctx_train().max(512));
        model
            .new_context(backend, Kept::params(size))
            .context(NoContext)
    }

    /// Quita los mensajes más antiguos hasta que la petición cabe. El primero
    /// es el objetivo y se conserva siempre.
    fn fit(
        model: &LlamaModel,
        request: &mut GenerateRequest,
        limit: usize,
        image_cost: usize,
    ) -> Result<String> {
        loop {
            let prompt = build_prompt(model, mtmd_default_marker(), &request.system, &request.messages)?;
            let images: usize = request.messages.iter().map(|message| message.images.len()).sum();
            let used = model.vocab().tokenize(prompt.as_bytes(), true, true).len() + images * image_cost;
            if used <= limit {
                return Ok(prompt);
            }
            if request.messages.len() > 2 {
                request.messages.remove(1);
            } else {
                bail!("El texto no cabe en el contexto del modelo local ({used} de {limit} tokens).");
            }
        }
    }

    /// Contesta y guarda lo leído para la siguiente petición.
    fn generate(
        backend: &LlamaBackend,
        chat: &mut Chat,
        settings: &EngineSettings,
        request: GenerateRequest,
        sink: Option<&TokenSink>,
        cancel: &CancellationToken,
        sent: &mut bool,
    ) -> Result<String> {
        if cancel.is_cancelled() {
            bail!(CANCELLED);
        }
        let mut kept = match chat.kept.take() {
            Some(kept) => kept,
            // SAFETY: `Chat` suelta `kept` antes que el modelo, y aquí se suelta antes de volver.
            None => unsafe { Kept::new(context(backend, &chat.model, settings)?, &chat.model) },
        };
        let result = write(chat, &mut kept, request, sink, cancel, sent);
        kept.finish();
        // Tras un fallo al calcular no se sabe qué ha quedado dentro.
        if !result.as_ref().is_err_and(|error| may_be_gpu(error) || error.is::<DecodeError>()) {
            chat.kept = Some(kept);
        }
        result
    }

    fn write(
        chat: &mut Chat,
        kept: &mut Kept,
        mut request: GenerateRequest,
        sink: Option<&TokenSink>,
        cancel: &CancellationToken,
        sent: &mut bool,
    ) -> Result<String> {
        if chat.vision.is_none() {
            // Quien envía imágenes contaba con la visión y acaba de fallar.
            if request.messages.last().is_some_and(|message| !message.images.is_empty()) {
                bail!(VISION_FAILED);
            }
            for message in &mut request.messages {
                message.images.clear();
            }
        }
        let size = kept.context().n_ctx() as usize;
        let room = (request.max_tokens as usize).min(size / 2);
        let prompt = fit(&chat.model, &mut request, size - room, 1500)?;

        let reading = Instant::now();
        let (mut position, already) = match (&mut chat.vision, request.messages.iter().any(|m| !m.images.is_empty())) {
            (Some(vision), true) => (evaluate_images(vision, kept.for_images(), &request, prompt)?, 0),
            _ => kept.read(&chat.model, &prompt, &marks(&prompt, &request.messages), room, cancel)?,
        };
        let reading = reading.elapsed();

        let size_read = position;
        let mut samplers = Vec::new();
        let mut grammar = match &request.format {
            OutputFormat::Json { grammar } => {
                Some(LlamaSampler::grammar(&chat.model, grammar, "root").context("gramática no válida")?)
            }
            OutputFormat::Text => None,
        };
        let json = grammar.is_some();
        samplers.push(LlamaSampler::top_k(40));
        samplers.push(LlamaSampler::top_p(0.9, 1));
        samplers.push(LlamaSampler::temp(if json { 0.2 } else { 0.7 }));
        samplers.push(LlamaSampler::dist(rand::random()));
        let mut sampler = LlamaSampler::chain_simple(samplers);

        let mut written = 0_u32;
        // Desde el primer token: cada `decode` posterior produce uno más.
        let mut started: Option<Instant> = None;
        let mut decoded = 0_u64;
        let mut text = String::new();
        let mut pending = Vec::new();
        let mut batch = LlamaBatch::new(1, 1);
        let limit = position + room as i32 - 1;
        loop {
            if cancel.is_cancelled() {
                bail!(CANCELLED);
            }
            let token = pick(kept.context(), &mut sampler, grammar.as_mut())?;
            started.get_or_insert_with(Instant::now);
            if chat.model.vocab().is_eog(token) {
                break;
            }
            pending.extend(chat.model.vocab().token_to_piece(token, false, None));
            let piece = take_utf8(&mut pending);
            if !piece.is_empty() {
                text.push_str(&piece);
                if let Some(sink) = sink {
                    *sent = true;
                    let _ = sink.send(piece);
                }
            }
            written += 1;
            let due = json && written.is_multiple_of(64);
            if let Some(good) = due.then(|| without_loop(&text)).flatten() {
                tracing::debug!(escritos = written, "el modelo local se repetía sin terminar");
                return Err(CutShort(good.into()).into());
            }
            if position >= limit {
                if json {
                    return Err(CutShort(text).into());
                }
                break;
            }
            kept.write(&mut batch, token, position)?;
            position += 1;
            decoded += 1;
        }
        let writing = started.map_or(Duration::ZERO, |first| first.elapsed());
        tracing::debug!(peticion = size_read, ya_leidos = already, leer = reading.as_secs_f32(), escritos = decoded, segundos = writing.as_secs_f32(), "respuesta local");
        request.meter.add(decoded, writing);
        if text.trim().is_empty() {
            bail!("el modelo local ha devuelto una respuesta vacía");
        }
        Ok(text)
    }

    /// Elige el siguiente token. Pasar la gramática por todo el vocabulario cuesta
    /// más que calcular el token, y casi siempre el elegido ya la cumple: se mira
    /// solo ese, y el resto únicamente si no vale.
    fn pick(context: &LlamaContext<'_>, sampler: &mut LlamaSampler, grammar: Option<&mut LlamaSampler>) -> Result<LlamaToken> {
        // `sample` ya registra el token.
        let Some(grammar) = grammar else { return Ok(sampler.sample(context, -1)) };
        let choose = |sampler: &mut LlamaSampler, mut all: LlamaTokenDataArray| {
            all.apply_sampler(sampler);
            all.selected_token().context("el modelo local no ha elegido ningún token")
        };
        let mut token = choose(sampler, context.token_data_array_ith(-1))?;
        let mut only = LlamaTokenDataArray::new(vec![LlamaTokenData::new(token, 1.0, 0.0)], false);
        only.apply_sampler(grammar);
        if only.data[0].logit() == f32::NEG_INFINITY {
            let mut all = context.token_data_array_ith(-1);
            all.apply_sampler(grammar);
            token = choose(sampler, all)?;
        }
        grammar.accept(token);
        sampler.accept(token);
        Ok(token)
    }

    fn evaluate_images(
        vision: &mut MtmdContext,
        context: &mut LlamaContext<'_>,
        request: &GenerateRequest,
        prompt: String,
    ) -> Result<i32> {
        let mut bitmaps = Vec::new();
        for image in request.messages.iter().flat_map(|message| &message.images) {
            let bytes = base64::engine::general_purpose::STANDARD.decode(&image.jpeg_base64)?;
            bitmaps.push(
                MtmdBitmap::from_buffer(vision, &bytes, false).context("no se pudo leer la captura")?,
            );
        }
        let input = MtmdInputText { text: prompt, add_special: true, parse_special: true };
        let chunks = vision
            .tokenize(input, &bitmaps.iter().collect::<Vec<_>>())
            .context("el modelo de visión no acepta la captura")?;
        if chunks.total_tokens() >= context.n_ctx() as usize {
            bail!("La captura no cabe en el contexto del modelo local. Aumenta su tamaño en Ajustes.");
        }
        Ok(chunks.eval_chunks(vision, context, 0, 0, BATCH as i32, true)?)
    }

    fn embed(
        backend: &LlamaBackend,
        embedder: &mut Option<Embedder>,
        settings: &EngineSettings,
        text: &str,
        gpu: bool,
    ) -> Result<Vec<f32>> {
        let path = settings.embedding_model_path.trim();
        if embedder.as_ref().is_none_or(|loaded| loaded.path != path) {
            *embedder = None;
            let (model, gpu) = if gpu && settings.gpu_layers > 0 && has_gpu(backend) {
                gpu_or_cpu(|| load_model(backend, path, settings.gpu_layers), || load_on_cpu(backend, path))?
            } else {
                (load_on_cpu(backend, path)?, false)
            };
            *embedder = Some(Embedder { path: path.to_string(), model, gpu });
        }
        let model = &embedder.as_ref().context("modelo de embeddings no cargado")?.model;
        let params = LlamaContextParams::default()
            .with_n_ctx(NonZeroU32::new(EMBED_CONTEXT))
            .with_n_batch(EMBED_CONTEXT)
            .with_n_ubatch(EMBED_CONTEXT)
            .with_n_threads_batch(threads())
            .with_pooling_type(LlamaPoolingType::Last)
            .with_embeddings(true);
        let mut context = model.new_context(backend, params)?;
        let mut tokens = model.vocab().tokenize(text.as_bytes(), true, false);
        tokens.truncate(EMBED_CONTEXT as usize - 1);
        // Los modelos de embeddings de Qwen resumen el texto en el token final.
        if tokens.last() != Some(&model.vocab().eos()) {
            tokens.push(model.vocab().eos());
        }
        let mut batch = LlamaBatch::new(tokens.len(), 1);
        batch.add_sequence(&tokens, 0, true)?;
        context.decode(&mut batch)?;
        let vector = context.embeddings_seq_ith(0)?;
        let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
        if !norm.is_normal() {
            bail!("el modelo de embeddings ha devuelto un vector vacío");
        }
        Ok(vector.iter().map(|value| value / norm).collect())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::model_engine::EngineMessage;

        #[test]
        fn the_cpu_only_comes_in_when_the_gpu_fails() {
            assert_eq!(gpu_or_cpu(|| Ok(1), || panic!("no hacía falta")).unwrap(), (1, true));
            assert_eq!(gpu_or_cpu(|| bail!("sin memoria"), || Ok(2)).unwrap(), (2, false));
            let error = gpu_or_cpu::<i32>(|| bail!("gráfica"), || bail!("archivo dañado")).unwrap_err();
            assert_eq!(error.to_string(), "archivo dañado");

            assert!(may_be_gpu(&DecodeError::Unknown(-3).into()));
            assert!(may_be_gpu(&anyhow!("null").context(NoContext)));
            for other in [anyhow!(CANCELLED), CutShort(String::new()).into(), DecodeError::NoKvCacheSlot.into()] {
                assert!(!may_be_gpu(&other), "{other}");
            }
        }

        #[test]
        fn split_characters_wait_for_their_end() {
            let mut bytes = "añ".as_bytes()[..2].to_vec();
            assert_eq!(take_utf8(&mut bytes), "a");
            bytes.push("ñ".as_bytes()[1]);
            assert_eq!(take_utf8(&mut bytes), "ñ");
            let mut broken = vec![b'a', 0xff, b'b'];
            assert_eq!(take_utf8(&mut broken), "a\u{fffd}b");
        }

        /// Con un modelo de verdad y su `mmproj`:
        /// `NOVA_TEST_MODEL=ruta.gguf NOVA_TEST_MMPROJ=mmproj.gguf cargo test a_real_model_sees -- --ignored --nocapture`
        #[tokio::test]
        #[ignore = "necesita un modelo descargado"]
        async fn a_real_model_sees_an_image() {
            let mut settings = Settings::default();
            settings.engine.model_path = std::env::var("NOVA_TEST_MODEL").expect("falta NOVA_TEST_MODEL");
            settings.engine.mmproj_path = std::env::var("NOVA_TEST_MMPROJ").expect("falta NOVA_TEST_MMPROJ");
            settings.engine.context_size = 4096;
            let engine = LocalEngine::start(Arc::new(RwLock::new(settings)), Arc::new(|| {})).unwrap();
            let mut seen = Vec::new();
            for (color, name) in [([220, 20, 20], "rojo"), ([20, 60, 220], "azul")] {
                let picture = image::RgbImage::from_pixel(336, 336, image::Rgb(color));
                let mut jpeg = std::io::Cursor::new(Vec::new());
                picture.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
                let mut question = EngineMessage::user("¿De qué color es la imagen? Contesta con una sola palabra.");
                let jpeg_base64 = base64::engine::general_purpose::STANDARD.encode(jpeg.into_inner());
                question.images.push(crate::model_engine::ImageData { jpeg_base64 });
                let request = GenerateRequest {
                    system: "Responde en español.".into(),
                    messages: vec![question],
                    max_tokens: 24,
                    format: OutputFormat::Text,
                    meter: Default::default(),
                };
                let answer = engine.generate(request, None, CancellationToken::new()).await;
                println!("{name}: {answer:?}, {:?}", engine.status());
                seen.push(answer.is_ok_and(|answer| answer.to_lowercase().contains(name)));
            }
            engine.unload().await;
            assert_eq!(seen, [true, true]);
        }

        /// Con un modelo de verdad:
        /// `NOVA_TEST_MODEL=ruta.gguf cargo test --release a_real_model -- --ignored --nocapture`
        #[tokio::test]
        #[ignore = "necesita un modelo descargado"]
        async fn a_real_model_loads_and_answers() {
            let _ = tracing_subscriber::fmt().with_env_filter("info,llama=debug,llama_cpp_2=debug").try_init();
            let mut settings = Settings::default();
            settings.engine.model_path = std::env::var("NOVA_TEST_MODEL").expect("falta NOVA_TEST_MODEL");
            settings.engine.mmproj_path = std::env::var("NOVA_TEST_MMPROJ").unwrap_or_default();
            let engine = LocalEngine::start(Arc::new(RwLock::new(settings)), Arc::new(|| {})).unwrap();
            for round in ["primera", "segunda"] {
                let request = GenerateRequest {
                    system: "Responde en español.".into(),
                    messages: vec![EngineMessage::user("Explica en unas 150 palabras qué es una marea.")],
                    max_tokens: std::env::var("NOVA_TEST_TOKENS").map_or(400, |count| count.parse().unwrap()),
                    format: OutputFormat::Text,
                    meter: Default::default(),
                };
                let meter = request.meter.clone();
                let (sink, mut pieces) = tokio::sync::mpsc::unbounded_channel();
                let start = Instant::now();
                let answer = engine.generate(request, Some(sink), CancellationToken::new());
                let count = async {
                    let (mut first, mut count) = (None, 0);
                    while pieces.recv().await.is_some() {
                        first.get_or_insert_with(Instant::now);
                        count += 1;
                    }
                    (first.unwrap_or(start), count)
                };
                let (answer, (first, count)) = tokio::join!(answer, count);
                let answer = answer.unwrap();
                println!(
                    "{round}: primer fragmento en {:.1} s, {:.1} fragmentos/s, {:.1} tokens/s\n{answer}",
                    (first - start).as_secs_f32(),
                    count as f32 / first.elapsed().as_secs_f32(),
                    meter.tokens_per_second().unwrap()
                );
                assert!(answer.to_lowercase().contains("luna"));
                println!("{:?}", engine.memory().unwrap());
            }
            println!("{:?}", engine.status());
            // Con el modelo todavía en la GPU, llama.cpp aborta al terminar el proceso.
            engine.unload().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_vision_is_remembered_only_for_its_own_files() {
        let folder = tempfile::tempdir().unwrap();
        let file = |name: &str, kind: &str| {
            let path = folder.path().join(name);
            std::fs::write(&path, crate::gguf::testing::mmproj(kind)).unwrap();
            path.to_string_lossy().into_owned()
        };
        let mut settings = EngineSettings { model_path: "uno.gguf".into(), ..EngineSettings::default() };
        let mut check = VisionCheck::default();
        assert!(check.problem(&settings).is_none());

        settings.mmproj_path = file("nuevo.gguf", "proyector-nuevo");
        assert!(check.problem(&settings).unwrap().contains("proyector-nuevo"));

        // Lo que llama.cpp descubre al cargar vale para esa pareja y no para otra.
        settings.mmproj_path = file("bueno.gguf", "qwen3vl_merger");
        assert!(check.problem(&settings).is_none());
        check.problem = Some("no carga".into());
        assert_eq!(check.problem(&settings).as_deref(), Some("no carga"));
        settings.model_path = "dos.gguf".into();
        assert!(check.problem(&settings).is_none());
    }
}

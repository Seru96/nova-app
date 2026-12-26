//! llama.cpp dentro del iPhone o el iPad.
//!
//! Un único hilo es dueño del modelo, como en `local_engine.rs`. Aquí no hay
//! otra memoria a la que mandar capas: si no cabe, no se carga.

use crate::device_chat::DeviceRequest;
use crate::device_local::{Plan, Runner, LOW_MEMORY, STOP_ROOM};
use crate::engine::{EngineMessage, CANCELLED};
use crate::llama_text::{build_prompt, context_params, take_utf8, BATCH};
use crate::protocol::Role;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::future::BoxFuture;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::sampling::LlamaSampler;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc::UnboundedSender, oneshot};
use tokio_util::sync::CancellationToken;

/// Sin uso durante este rato, el modelo deja la memoria libre.
const IDLE: Duration = Duration::from_secs(5 * 60);
/// Todas las capas que haya.
const ALL_LAYERS: u32 = 999;

enum Job {
    Run {
        plan: Plan,
        request: DeviceRequest,
        texts: UnboundedSender<String>,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<()>>,
    },
    Unload(Option<oneshot::Sender<()>>),
}

#[derive(Clone)]
struct Loaded {
    plan: Plan,
    /// Memoria que había justo antes de cargarlo.
    room: u64,
}

pub struct Llama {
    jobs: mpsc::Sender<Job>,
    loaded: Arc<Mutex<Option<Loaded>>>,
    left: fn() -> u64,
}

impl Llama {
    /// `left` dice cuánta memoria puede ocupar todavía la app, en bytes.
    pub fn start(left: fn() -> u64) -> Result<Self> {
        let (jobs, inbox) = mpsc::channel();
        let loaded = Arc::new(Mutex::new(None));
        let shared = Arc::clone(&loaded);
        std::thread::Builder::new().name("nova-llm".into()).spawn(move || work(inbox, &shared, left))?;
        Ok(Self { jobs, loaded, left })
    }
}

impl Runner for Llama {
    fn left(&self) -> u64 {
        (self.left)()
    }

    fn room(&self) -> u64 {
        self.loaded.lock().unwrap().as_ref().map_or_else(self.left, |loaded| loaded.room)
    }

    fn loaded(&self) -> Option<Plan> {
        self.loaded.lock().unwrap().as_ref().map(|loaded| loaded.plan.clone())
    }

    fn run(
        &self,
        plan: Plan,
        request: DeviceRequest,
        texts: UnboundedSender<String>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<()>> {
        let (reply, answer) = oneshot::channel();
        let sent = self.jobs.send(Job::Run { plan, request, texts, cancel, reply });
        Box::pin(async move {
            sent.map_err(|_| anyhow!("El motor de modelos se ha detenido. Cierra Nova y vuelve a abrirla."))?;
            answer.await.map_err(|_| anyhow!("El motor de modelos se ha detenido. Cierra Nova y vuelve a abrirla."))?
        })
    }

    fn unload(&self) -> BoxFuture<'_, ()> {
        let (reply, answer) = oneshot::channel();
        // Si el hilo ya no existe, no queda nada que descargar.
        let _ = self.jobs.send(Job::Unload(Some(reply)));
        Box::pin(async move {
            let _ = answer.await;
        })
    }

    fn release(&self) {
        let _ = self.jobs.send(Job::Unload(None));
    }
}

fn evaluate_text(
    model: &LlamaModel,
    context: &mut LlamaContext<'_>,
    prompt: &str,
    cancel: &CancellationToken,
) -> Result<i32> {
    let tokens = model.vocab().tokenize(prompt.as_bytes(), true, true);
    let last = tokens.len().checked_sub(1).context("petición vacía")?;
    let mut batch = LlamaBatch::new(BATCH, 1);
    for (index, chunk) in tokens.chunks(BATCH).enumerate() {
        if cancel.is_cancelled() {
            bail!(CANCELLED);
        }
        batch.clear();
        for (offset, token) in chunk.iter().enumerate() {
            let position = index * BATCH + offset;
            batch.add(*token, position as i32, &[0], position == last)?;
        }
        context.decode(&mut batch)?;
    }
    Ok(tokens.len() as i32)
}

fn work(inbox: mpsc::Receiver<Job>, loaded: &Mutex<Option<Loaded>>, left: fn() -> u64) {
    // Arrancar el motor prepara la GPU: se deja para la primera pregunta.
    let mut backend: Option<LlamaBackend> = None;
    let mut model: Option<LlamaModel> = None;
    loop {
        let job = if model.is_some() {
            match inbox.recv_timeout(IDLE) {
                Ok(job) => job,
                Err(mpsc::RecvTimeoutError::Timeout) => Job::Unload(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match inbox.recv() {
                Ok(job) => job,
                Err(_) => return,
            }
        };
        match job {
            Job::Unload(reply) => {
                model = None;
                *loaded.lock().unwrap() = None;
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
            Job::Run { plan, request, texts, cancel, reply } => {
                let result = (|| {
                    if backend.is_none() {
                        backend = Some(LlamaBackend::init().context("El motor de modelos no arranca")?);
                    }
                    let backend = backend.as_ref().context("El motor de modelos no arranca")?;
                    if loaded.lock().unwrap().as_ref().is_none_or(|loaded| loaded.plan != plan) {
                        model = None;
                        *loaded.lock().unwrap() = None;
                        let room = left();
                        model = Some(load(backend, &plan, &cancel, left)?);
                        *loaded.lock().unwrap() = Some(Loaded { plan: plan.clone(), room });
                    }
                    let model = model.as_ref().context("El modelo no está cargado")?;
                    answer(backend, model, &plan, request, &texts, &cancel, left)
                })();
                if result.is_err() && left() < STOP_ROOM {
                    model = None;
                    *loaded.lock().unwrap() = None;
                }
                let _ = reply.send(result);
            }
        }
    }
}

fn load(backend: &LlamaBackend, plan: &Plan, cancel: &CancellationToken, left: fn() -> u64) -> Result<LlamaModel> {
    let stop = cancel.clone();
    let params = LlamaModelParams::default()
        .with_n_gpu_layers(ALL_LAYERS)
        .with_progress_callback(move |_| !stop.is_cancelled() && left() > STOP_ROOM);
    let model = LlamaModel::load_from_file(backend, &plan.path, &params);
    if cancel.is_cancelled() {
        bail!(CANCELLED);
    }
    if left() <= STOP_ROOM {
        bail!(LOW_MEMORY);
    }
    model.map_err(|error| {
        tracing::warn!(%error, "no se pudo cargar el modelo");
        anyhow!("Nova no ha podido cargar este modelo. Puede estar incompleto: prueba a descargarlo otra vez.")
    })
}

/// Lo que se enseña de `text`: sin el razonamiento con el que empiezan algunos modelos.
fn visible(text: &str) -> &str {
    let start = text.trim_start();
    if let Some(thought) = start.strip_prefix("<think>") {
        return thought.split_once("</think>").map_or("", |(_, answer)| answer.trim_start());
    }
    // La etiqueta puede estar aún a medias.
    if "<think>".starts_with(start) {
        return "";
    }
    start
}

fn answer(
    backend: &LlamaBackend,
    model: &LlamaModel,
    plan: &Plan,
    request: DeviceRequest,
    texts: &UnboundedSender<String>,
    cancel: &CancellationToken,
    left: fn() -> u64,
) -> Result<()> {
    let mut context = model.new_context(backend, context_params(plan.context)).map_err(|error| {
        tracing::warn!(%error, "no se pudo crear el contexto");
        anyhow!(LOW_MEMORY)
    })?;
    if left() <= STOP_ROOM {
        bail!(LOW_MEMORY);
    }
    let size = context.n_ctx() as usize;
    let room = size / 3;
    let prompt = fit(model, &request, size - room)?;
    let mut position = evaluate_text(model, &mut context, &prompt, cancel).map_err(|error| failed(error, cancel))?;
    let mut sampler = LlamaSampler::chain_simple([
        LlamaSampler::top_k(40),
        LlamaSampler::top_p(0.9, 1),
        LlamaSampler::temp(0.7),
        LlamaSampler::dist(rand::random()),
    ]);
    let limit = position + room as i32 - 1;
    let (mut text, mut pending, mut decoded) = (String::new(), Vec::new(), 0_u64);
    let mut batch = LlamaBatch::new(1, 1);
    // Desde el primer token: cada `decode` posterior produce uno más.
    let mut started: Option<Instant> = None;
    let outcome = loop {
        if cancel.is_cancelled() {
            break Err(anyhow!(CANCELLED));
        }
        if decoded.is_multiple_of(32) && left() <= STOP_ROOM {
            break Err(anyhow!(LOW_MEMORY));
        }
        let token = sampler.sample(&context, -1);
        started.get_or_insert_with(Instant::now);
        if model.vocab().is_eog(token) {
            break Ok(());
        }
        pending.extend(model.vocab().token_to_piece(token, false, None));
        let piece = take_utf8(&mut pending);
        if !piece.is_empty() {
            text.push_str(&piece);
            let _ = texts.send(visible(&text).to_string());
        }
        if position >= limit {
            break Ok(());
        }
        if let Err(error) = next(&mut context, &mut batch, token, position) {
            break Err(failed(error, cancel));
        }
        position += 1;
        decoded += 1;
    };
    request.meter.add(decoded, started.map_or(Duration::ZERO, |first| first.elapsed()));
    outcome?;
    if visible(&text).trim().is_empty() {
        bail!("El modelo no ha llegado a contestar. Prueba con una pregunta más corta o con otro modelo.");
    }
    Ok(())
}

fn next(
    context: &mut LlamaContext<'_>,
    batch: &mut LlamaBatch<'_>,
    token: llama_cpp_2::token::LlamaToken,
    position: i32,
) -> Result<()> {
    batch.clear();
    batch.add(token, position, &[0], true)?;
    context.decode(batch)?;
    Ok(())
}

fn failed(error: anyhow::Error, cancel: &CancellationToken) -> anyhow::Error {
    if cancel.is_cancelled() {
        return anyhow!(CANCELLED);
    }
    tracing::warn!(%error, "llama.cpp ha fallado");
    anyhow!("El modelo ha fallado a mitad. Vuelve a intentarlo o prueba con uno más pequeño.")
}

/// Olvida lo más antiguo hasta que la conversación cabe. Empieza siempre por el usuario.
fn fit(model: &LlamaModel, request: &DeviceRequest, limit: usize) -> Result<String> {
    let mut history = request.history.as_slice();
    loop {
        let mut messages: Vec<_> =
            history.iter().map(|(role, text)| EngineMessage::new(*role, text.as_str())).collect();
        messages.push(EngineMessage::user(request.prompt.as_str()));
        let prompt = build_prompt(model, "", &request.instructions, &messages)?;
        if model.vocab().tokenize(prompt.as_bytes(), true, true).len() <= limit {
            return Ok(prompt);
        }
        if history.is_empty() {
            bail!("Esto es demasiado largo para este modelo. Prueba con un mensaje más corto.");
        }
        history = &history[1..];
        let user = history.iter().position(|(role, _)| *role == Role::User).unwrap_or(history.len());
        history = &history[user..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn reasoning_is_not_shown() {
        assert_eq!(visible("<thi"), "");
        assert_eq!(visible("<think>\nveamos"), "");
        assert_eq!(visible("<think>\nveamos</think>\n\nHola"), "Hola");
        assert_eq!(visible(" Hola <b"), "Hola <b");
    }

    /// `NOVA_TEST_MODEL=/ruta.gguf cargo test real_model_on_the_device -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "necesita un modelo GGUF"]
    async fn real_model_on_the_device() {
        let plan = Plan { path: std::env::var("NOVA_TEST_MODEL").unwrap().into(), context: 2_048 };
        static LEFT: AtomicU64 = AtomicU64::new(64 << 30);
        let engine = Llama::start(|| LEFT.load(Ordering::Relaxed)).unwrap();
        let request = |prompt: &str, history| DeviceRequest {
            id: "run".into(),
            instructions: "Contesta en español.".into(),
            history,
            prompt: prompt.into(),
            meter: Default::default(),
        };
        let long = (0..200).map(|n| {
            (
                if n % 2 == 0 { Role::User } else { Role::Assistant },
                format!("Mensaje {n} de relleno, con algo de texto."),
            )
        });
        for history in [vec![], long.collect()] {
            let (texts, mut seen) = tokio::sync::mpsc::unbounded_channel();
            let request = request("Di hola.", history);
            let meter = request.meter.clone();
            engine.run(plan.clone(), request, texts, CancellationToken::new()).await.unwrap();
            let mut last = String::new();
            while let Ok(text) = seen.try_recv() {
                assert!(text.starts_with(&last), "el texto se acumula");
                last = text;
            }
            println!("{last:?} a {:?} tokens/s", meter.tokens_per_second());
            assert!(!last.is_empty() && engine.loaded() == Some(plan.clone()));
        }
        let cancel = CancellationToken::new();
        let (texts, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let work = engine.run(plan.clone(), request("Cuenta hasta mil.", vec![]), texts, cancel.clone());
        let stop = async {
            seen.recv().await;
            cancel.cancel();
        };
        let (result, ()) = tokio::join!(work, stop);
        assert_eq!(result.unwrap_err().to_string(), CANCELLED);
        engine.unload().await;
        assert!(engine.loaded().is_none());

        // Sin memoria libre, la carga se corta sola.
        LEFT.store(STOP_ROOM, Ordering::Relaxed);
        let (texts, _seen) = tokio::sync::mpsc::unbounded_channel();
        let result = engine.run(plan, request("Hola", vec![]), texts, CancellationToken::new()).await;
        assert_eq!(result.unwrap_err().to_string(), LOW_MEMORY);
        assert!(engine.loaded().is_none());
    }
}

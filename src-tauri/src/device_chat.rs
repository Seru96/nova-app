//! Conversación con el modelo que ya trae el iPhone o el iPad, sin ordenador.
//!
//! Cuenta lo que pasa con los mismos eventos que el Nodo Cerebro, así que la
//! interfaz no distingue quién contesta. Lo que se habla sin conexión se guarda
//! aquí y pasa al ordenador cuando vuelve.

use crate::client::ClientSink;
use crate::device_cloud::{CloudState, DeviceModels, Engine, Selection, CONNECTION};
use crate::device_images::{DeviceImages, ImagesState};
use crate::engine::{Meter, CANCELLED};
use crate::intent;
use crate::protocol::*;
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use chrono::Utc;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::mpsc;

const PROMPT: &str = "Eres Nova, el asistente personal del usuario. Responde en su idioma, con claridad y sin relleno.

Ahora funcionas solo con el modelo de este dispositivo, sin el ordenador del usuario. No puedes leer ni enviar correo, \
usar archivos, manejar el ordenador ni consultar internet. Si te piden algo así, di que hace falta que Nova se conecte \
al ordenador y ofrece lo que sí puedas hacer, como preparar el texto. No digas que has hecho algo que no puedes hacer. \
Si no sabes un dato, dilo.";

/// Para que el modelo que contesta describa la imagen antes de crearla.
const PICTURE_PROMPT: &str = "You write prompts for an image generator. Read the conversation and describe the image the \
user wants now, in English, in one paragraph of at most 80 words: subject, setting, style, light and colours. Keep every \
detail the user gave and any text that must appear, in quotes and in its original language. Reply only with the \
description.";
/// Si no la tiene en este rato, se usa lo que ha escrito el usuario.
const PICTURE_PROMPT_TIME: Duration = Duration::from_secs(40);
const NO_IMAGES: &str =
    "Este dispositivo aún no puede crear imágenes. Descarga el modelo en Ajustes → Crear imágenes: \
ocupa 4,3 GB, es gratis y después funciona sin internet. Cuando termine, vuelve a pedírmela.";

/// Quién contesta en el móvil.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerMode {
    /// Siempre el ordenador.
    Computer,
    /// Siempre este dispositivo, sin conectarse al ordenador.
    Device,
    /// El ordenador y, si no hay conexión, este dispositivo.
    #[default]
    Auto,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all(deserialize = "camelCase"))]
pub struct DeviceStatus {
    pub device: String,
    pub available: bool,
    pub detail: Option<String>,
    pub model: String,
    pub context_size: usize,
}

pub struct DeviceRequest {
    pub id: String,
    pub instructions: String,
    pub history: Vec<(Role, String)>,
    pub prompt: String,
    /// El modelo de Apple no dice cuántos tokens escribe.
    pub meter: Meter,
}

pub trait DeviceModel: Send + Sync + 'static {
    fn status(&self) -> BoxFuture<'_, Result<DeviceStatus>>;
    /// `texts` recibe cada vez el texto completo escrito hasta ahora.
    fn generate(&self, request: DeviceRequest, texts: mpsc::UnboundedSender<String>) -> BoxFuture<'_, Result<()>>;
    fn cancel(&self, id: &str);
}

/// En el escritorio no hace falta: allí está el Nodo Cerebro.
pub struct NoModel;

impl DeviceModel for NoModel {
    fn status(&self) -> BoxFuture<'_, Result<DeviceStatus>> {
        Box::pin(async { Ok(DeviceStatus::default()) })
    }
    fn generate(&self, _: DeviceRequest, _: mpsc::UnboundedSender<String>) -> BoxFuture<'_, Result<()>> {
        Box::pin(async { bail!("Este equipo no usa un modelo propio del dispositivo.") })
    }
    fn cancel(&self, _: &str) {}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Chat {
    #[serde(default)]
    computer: Option<String>,
    conversation: Conversation,
    messages: Vec<ChatMessage>,
    /// Imágenes creadas aquí, sin su contenido: va en un archivo aparte.
    #[serde(default)]
    pictures: Vec<Artifact>,
    /// Empezada en «Solo este dispositivo»: no pasa al ordenador hasta que el
    /// usuario la siga allí.
    private: bool,
}

impl Chat {
    /// Lo escrito aquí. El resto vino del ordenador, que ya lo tiene.
    fn own_messages(&self) -> Vec<&ChatMessage> {
        self.messages.iter().filter(|message| is_device_run(message.run_id.as_deref())).collect()
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(flatten)]
    selection: Selection,
    #[serde(default)]
    pending_cloud: Option<String>,
    #[serde(default)]
    mode: AnswerMode,
    #[serde(default)]
    chats: Vec<Chat>,
}

struct Run {
    id: String,
    conversation_id: String,
    cancelled: bool,
}

#[derive(Default)]
struct State {
    saved: Saved,
    run: Option<Run>,
}

/// Conversación del ordenador que se sigue en el dispositivo.
#[derive(Debug, Deserialize)]
pub struct Seed {
    pub conversation: Conversation,
    pub messages: Vec<ChatMessage>,
}

#[derive(Serialize)]
pub struct DeviceState {
    pub mode: AnswerMode,
    pub status: DeviceStatus,
    pub cloud: CloudState,
    /// Crear imágenes aquí mismo. En el ordenador lo lleva el Nodo Cerebro.
    pub images: Option<ImagesState>,
    pub conversations: Vec<Value>,
}

pub struct DeviceChat {
    pub(crate) model: DeviceModels,
    images: Option<Arc<DeviceImages>>,
    sink: Arc<dyn ClientSink>,
    path: PathBuf,
    state: Mutex<State>,
}

/// La interfaz tiene que saber cuáles viven aquí.
fn shown(conversation: &Conversation, on_device: bool) -> Value {
    json!({
        "id": conversation.id, "title": conversation.title, "updated_at": conversation.updated_at, "on_device": on_device,
    })
}

impl DeviceChat {
    #[cfg(test)]
    fn open(model: Arc<dyn DeviceModel>, sink: Arc<dyn ClientSink>, path: PathBuf) -> Result<Self> {
        Self::with_models(DeviceModels::new(model, Arc::new(crate::secrets::Secrets::in_memory()))?, sink, path)
    }

    pub fn with_models(model: DeviceModels, sink: Arc<dyn ClientSink>, path: PathBuf) -> Result<Self> {
        let mut saved: Saved = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                // Se aparta en vez de pisarlo: puede haber conversaciones dentro.
                tracing::error!(%error, "las conversaciones del dispositivo no se pueden leer");
                let _ = std::fs::rename(&path, path.with_extension("dañado.json"));
                Saved::default()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(error) => return Err(error).context("no se pudieron abrir las conversaciones del dispositivo"),
        };
        for chat in &mut saved.chats {
            if !chat.private && chat.computer.is_none() {
                chat.computer = Some("remote".into());
            }
        }
        for (engine, model) in Selection::default().models {
            saved.selection.models.entry(engine).or_insert(model);
        }
        let pending = saved.pending_cloud.take();
        model.configure(saved.selection.clone());
        for message in saved.chats.iter_mut().flat_map(|chat| &mut chat.messages) {
            if message.role == Role::Assistant && pending.is_some() && message.run_id == pending {
                message.error = Some(CONNECTION.into());
            } else if message.role == Role::Assistant
                && message.content.is_empty()
                && message.error.is_none()
                && is_device_run(message.run_id.as_deref())
            {
                message.error = Some("Nova se cerró antes de terminar la respuesta.".into());
            }
        }
        Ok(Self { model, images: None, sink, path, state: Mutex::new(State { saved, run: None }) })
    }

    pub fn with_images(mut self, images: DeviceImages) -> Self {
        self.images = Some(Arc::new(images));
        self
    }

    pub fn images(&self) -> Result<&Arc<DeviceImages>> {
        self.images.as_ref().context("El modelo de imágenes de este equipo está en Ajustes → Imágenes.")
    }

    fn picture_path(&self, id: &str) -> PathBuf {
        self.path.with_file_name("device-images").join(format!("{id}.png"))
    }

    /// Una imagen creada aquí, o nada si no es de este dispositivo.
    pub fn picture(&self, id: &str) -> Result<Option<Vec<u8>>> {
        let known = self.state().saved.chats.iter().any(|chat| chat.pictures.iter().any(|picture| picture.id == id));
        known.then(|| std::fs::read(self.picture_path(id)).context("No encuentro la imagen.")).transpose()
    }

    /// Con su contenido. Si el archivo ya no está, se queda fuera.
    fn filled(&self, pictures: &[Artifact]) -> Vec<Artifact> {
        let read = |picture: &Artifact| {
            let bytes = std::fs::read(self.picture_path(&picture.id)).ok()?;
            Some(Artifact { content: format!("data:image/png;base64,{}", STANDARD.encode(bytes)), ..picture.clone() })
        };
        pictures.iter().filter_map(read).collect()
    }

    fn forget_pictures(&self, pictures: &[Artifact]) {
        for picture in pictures {
            if let Err(error) = std::fs::remove_file(self.picture_path(&picture.id)) {
                tracing::warn!(%error, "no se pudo borrar una imagen");
            }
        }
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

    /// Para avisar a la interfaz desde una tarea que sigue por su cuenta.
    pub fn on_event(&self) -> Arc<dyn Fn(ServerEvent) + Send + Sync> {
        let sink = Arc::clone(&self.sink);
        Arc::new(move |event| match serde_json::to_value(event) {
            Ok(event) => sink.event(event),
            Err(error) => tracing::error!(%error, "evento sin enviar"),
        })
    }

    fn emit(&self, event: ServerEvent) {
        match serde_json::to_value(event) {
            Ok(event) => self.sink.event(event),
            Err(error) => tracing::error!(%error, "evento sin enviar"),
        }
    }

    fn emit_conversation(&self, conversation: &Conversation, on_device: bool) {
        self.sink.event(json!({ "type": "conversation_upserted", "conversation": shown(conversation, on_device) }));
    }

    pub fn mode(&self) -> AnswerMode {
        self.state().saved.mode
    }

    pub fn set_mode(&self, mode: AnswerMode) -> Result<()> {
        let mut state = self.state();
        state.saved.mode = mode;
        self.save(&state.saved)
    }

    pub fn use_computer(&self) -> Result<()> {
        if self.mode() == AnswerMode::Device {
            self.set_mode(AnswerMode::Auto)?;
        }
        Ok(())
    }

    pub fn detach(&self, id: &str) -> Result<()> {
        let mut state = self.state();
        let mut changed = false;
        for chat in &mut state.saved.chats {
            if chat.computer.as_deref() == Some(id) {
                chat.computer = None;
                chat.private = true;
                changed = true;
            }
        }
        if changed {
            self.save(&state.saved)?;
        }
        Ok(())
    }

    pub fn select(&self, engine: Engine, model: Option<String>) -> Result<()> {
        let mut state = self.state();
        if state.run.is_some() {
            bail!("Espera a que termine la respuesta o párala antes de cambiar de modelo.");
        }
        let mut next = state.saved.selection.clone();
        if let Some(model) = model {
            let model = model.trim();
            // El de un archivo es su ruta dentro de la carpeta elegida.
            let longest = if engine == Engine::Local { 1_024 } else { 256 };
            if engine == Engine::Apple || model.is_empty() || model.len() > longest {
                bail!("Revisa el nombre del modelo.");
            }
            if engine == Engine::Chatgpt && !self.model.chatgpt.account()?.models.iter().any(|m| m.slug == model) {
                bail!("Elige un modelo de tu cuenta de ChatGPT.");
            }
            next.models.insert(engine, model.into());
        } else {
            if engine == Engine::Local && next.models[&engine].is_empty() {
                bail!("Elige antes un modelo en Ajustes → Modelos en este dispositivo.");
            }
            next.engine = engine;
        }
        let old = std::mem::replace(&mut state.saved.selection, next.clone());
        if let Err(error) = self.save(&state.saved) {
            state.saved.selection = old;
            return Err(error);
        }
        self.model.configure(next);
        Ok(())
    }

    pub async fn describe(&self) -> Result<DeviceState> {
        let cloud = self.model.state().await?;
        let status = cloud.status();
        let state = self.state();
        Ok(DeviceState {
            mode: state.saved.mode,
            cloud,
            status,
            images: self.images.as_ref().map(|images| images.state()),
            conversations: state.saved.chats.iter().map(|chat| shown(&chat.conversation, true)).collect(),
        })
    }

    /// Con la misma forma que `GET conversations/{id}`.
    pub fn conversation(&self, id: &str) -> Result<Value> {
        let chat = self.state().saved.chats.iter().find(|chat| chat.conversation.id == id).cloned();
        let chat = chat.context("Esa conversación ya no está en este dispositivo.")?;
        Ok(json!({
            "conversation": shown(&chat.conversation, true), "messages": chat.messages,
            "artifacts": self.filled(&chat.pictures), "nodes": [],
        }))
    }

    /// Guarda el mensaje y arranca la respuesta. Devuelve la conversación.
    pub async fn send(
        self: &Arc<Self>,
        computer: Option<String>,
        conversation_id: Option<String>,
        seed: Option<Seed>,
        text: &str,
    ) -> Result<String> {
        let text = text.trim();
        if text.is_empty() {
            bail!("El mensaje está vacío.");
        }
        let engine = self.state().saved.selection.engine;
        let status = self.model.status().await?;
        let painting = self.images.is_some() && {
            let state = self.state();
            let chat = state.saved.chats.iter().find(|chat| Some(&chat.conversation.id) == conversation_id.as_ref());
            let after_picture = chat.is_some_and(|chat| {
                let last = chat.messages.last().map(|message| message.content.as_str()).unwrap_or_default();
                chat.pictures.iter().any(|picture| last.contains(&picture.id))
            });
            intent::wants_picture(text) || after_picture && intent::image_follow_up(text)
        };
        // Una imagen se puede crear sin ningún modelo que conteste.
        if !status.available && !painting {
            bail!(status.detail.unwrap_or_else(|| "Este dispositivo no tiene un modelo que Nova pueda usar.".into()));
        }

        let cloud = engine.is_cloud() && !painting;
        let suffix = if painting {
            "-images".into()
        } else if engine != Engine::Apple {
            format!("-{}", engine.id())
        } else {
            String::new()
        };
        let run_id = format!("{DEVICE_RUN}{}{suffix}-{}", status.device.to_lowercase(), new_id());
        let (request, conversation, messages) = {
            let mut state = self.state();
            if state.run.is_some() {
                bail!("Nova sigue con el mensaje anterior. Espera a que termine o párala.");
            }
            if state.saved.selection.engine != engine {
                bail!("Ha cambiado el modelo. Vuelve a enviar tu mensaje.");
            }
            let known = conversation_id
                .as_ref()
                .and_then(|id| state.saved.chats.iter().position(|chat| chat.conversation.id == *id));
            let index = match (known, seed) {
                (Some(index), _) => index,
                (None, Some(seed)) => {
                    let private = state.saved.mode == AnswerMode::Device || computer.is_none();
                    state.saved.chats.push(Chat {
                        conversation: seed.conversation,
                        messages: seed.messages,
                        pictures: Vec::new(),
                        private,
                        computer: if private { None } else { computer },
                    });
                    state.saved.chats.len() - 1
                }
                (None, None) if conversation_id.is_some() => bail!("Esa conversación ya no está en este dispositivo."),
                (None, None) => {
                    let private = state.saved.mode == AnswerMode::Device || computer.is_none();
                    let computer = if private { None } else { computer };
                    let conversation = Conversation {
                        project_id: None,
                        task: None,
                        main: false,
                        id: new_id(),
                        title: title_from(text),
                        updated_at: Utc::now(),
                    };
                    state.saved.chats.push(Chat {
                        conversation,
                        messages: Vec::new(),
                        pictures: Vec::new(),
                        private,
                        computer,
                    });
                    state.saved.chats.len() - 1
                }
            };
            let chat = &mut state.saved.chats[index];
            let request = DeviceRequest {
                id: run_id.clone(),
                instructions: instructions(cloud),
                history: history(&chat.messages, status.context_size),
                prompt: text.into(),
                meter: Meter::default(),
            };
            let now = Utc::now();
            chat.conversation.updated_at = now;
            let message = |role, content: &str, after| ChatMessage {
                id: new_id(),
                conversation_id: chat.conversation.id.clone(),
                role,
                content: content.into(),
                images: Vec::new(),
                files: vec![],
                run_id: Some(run_id.clone()),
                error: None,
                tokens_per_second: None,
                created_at: now + chrono::Duration::milliseconds(after),
            };
            // El ordenador los ordena por fecha: la respuesta va después.
            let messages = [message(Role::User, text, 0), message(Role::Assistant, "", 1)];
            chat.messages.extend(messages.iter().cloned());
            let conversation = chat.conversation.clone();
            state.saved.pending_cloud = cloud.then(|| run_id.clone());
            state.run = Some(Run { id: run_id.clone(), conversation_id: conversation.id.clone(), cancelled: false });
            if let Err(error) = self.save(&state.saved) {
                // Se contesta igual: peor sería perder también la respuesta.
                tracing::error!(%error, "conversación sin guardar");
            }
            (request, conversation, messages)
        };

        self.emit_conversation(&conversation, true);
        for message in messages {
            self.emit(ServerEvent::MessageStarted { message });
        }
        let (chat, id) = (Arc::clone(self), conversation.id.clone());
        tauri::async_runtime::spawn(async move { chat.answer(request, &id, painting).await });
        Ok(conversation.id)
    }

    async fn answer(&self, request: DeviceRequest, conversation_id: &str, painting: bool) {
        let run_id = request.id.clone();
        let meter = request.meter.clone();
        let outcome = if painting {
            let outcome = self.paint(request, conversation_id).await;
            if outcome.is_err() {
                // Quita el avance: debajo sale el motivo.
                self.write(conversation_id, &run_id, String::new());
            }
            outcome
        } else {
            self.reply(request, conversation_id).await
        };
        self.finish(conversation_id, run_id, meter, outcome);
    }

    async fn reply(&self, request: DeviceRequest, conversation_id: &str) -> Result<()> {
        let run_id = request.id.clone();
        let (sender, mut texts) = mpsc::unbounded_channel();
        let work = self.model.generate(request, sender);
        if self.state().run.as_ref().is_some_and(|run| run.cancelled) {
            self.model.cancel(&run_id);
        }
        tokio::pin!(work);
        let outcome = loop {
            tokio::select! {
                biased;
                Some(text) = texts.recv() => self.write(conversation_id, &run_id, text),
                outcome = &mut work => break outcome,
            }
        };
        // Lo que quedara en el canal cuando el modelo terminó.
        while let Ok(text) = texts.try_recv() {
            self.write(conversation_id, &run_id, text);
        }
        outcome
    }

    fn stopped(&self) -> bool {
        self.state().run.as_ref().is_some_and(|run| run.cancelled)
    }

    /// Lo que se le pide al modelo de imágenes, que entiende mejor el inglés.
    async fn picture_prompt(&self, request: DeviceRequest) -> String {
        let (run_id, asked) = (request.id.clone(), request.prompt.clone());
        // También entiende el español: cargar un modelo propio solo compensa si hay que mirar lo anterior.
        let engine = self.state().saved.selection.engine;
        if engine == Engine::Local && request.history.is_empty() {
            return asked;
        }
        if !self.model.status().await.is_ok_and(|status| status.available) || self.stopped() {
            return asked;
        }
        let (sender, mut texts) = mpsc::unbounded_channel();
        let request = DeviceRequest { instructions: PICTURE_PROMPT.into(), meter: Meter::default(), ..request };
        let work = self.model.generate(request, sender);
        tokio::pin!(work);
        let late = tokio::time::sleep(PICTURE_PROMPT_TIME);
        tokio::pin!(late);
        let mut waiting = true;
        let outcome = loop {
            tokio::select! {
                outcome = &mut work => break outcome,
                // Se espera a que pare: soltarlo a medias dejaría el modelo ocupado.
                () = &mut late, if waiting => {
                    waiting = false;
                    self.model.cancel(&run_id);
                }
            }
        };
        let mut described = String::new();
        while let Ok(text) = texts.try_recv() {
            described = text;
        }
        match outcome {
            Ok(()) if !described.trim().is_empty() => described.trim().into(),
            outcome => {
                tracing::warn!(error = ?outcome.err(), "la imagen se pide con el texto del usuario");
                asked
            }
        }
    }

    async fn paint(&self, request: DeviceRequest, conversation_id: &str) -> Result<()> {
        let images = self.images()?;
        let run_id = request.id.clone();
        if !images.installed() {
            self.write(conversation_id, &run_id, NO_IMAGES.into());
            return Ok(());
        }
        self.write(conversation_id, &run_id, "Preparando la imagen…".into());
        let asked = request.prompt.clone();
        let prompt = self.picture_prompt(request).await;
        ensure!(!self.stopped(), CANCELLED);
        let (sender, mut steps) = mpsc::unbounded_channel();
        let work = images.create(&run_id, &asked, prompt, sender);
        tokio::pin!(work);
        let png = loop {
            tokio::select! {
                biased;
                Some((done, all)) = steps.recv() => {
                    let text = if done < all {
                        format!("Creando la imagen… paso {} de {all}.", done + 1)
                    } else {
                        "Terminando la imagen…".into()
                    };
                    self.write(conversation_id, &run_id, text);
                }
                png = &mut work => break png?,
            }
        };

        let picture = Artifact {
            id: new_id(),
            conversation_id: conversation_id.into(),
            title: title_from(&asked),
            kind: ArtifactKind::Image,
            language: None,
            content: String::new(),
            preview: None,
            path: None,
            external: false,
            created_in: Some(run_id.clone()),
            image_sources: Vec::new(),
            from_photo: false,
            updated_at: Utc::now(),
        };
        let path = self.picture_path(&picture.id);
        path.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, png))
            .context("No se pudo guardar la imagen en este dispositivo")?;
        if let Some(chat) = self.state().saved.chats.iter_mut().find(|chat| chat.conversation.id == conversation_id) {
            chat.pictures.push(picture.clone());
        }
        for artifact in self.filled(std::slice::from_ref(&picture)) {
            self.emit(ServerEvent::ArtifactCompleted { artifact });
        }
        self.write(conversation_id, &run_id, format!("[[artifact:{}]]", picture.id));
        Ok(())
    }

    fn finish(&self, conversation_id: &str, run_id: String, meter: Meter, outcome: Result<()>) {
        let (message, status) = {
            let mut state = self.state();
            state.saved.pending_cloud = None;
            let cancelled = state.run.take().is_some_and(|run| run.cancelled);
            let (status, error) = match outcome {
                _ if cancelled => (AgentStatus::Cancelled, None),
                Ok(()) => (AgentStatus::Succeeded, None),
                Err(error) => (AgentStatus::Failed, Some(format!("{error:#}"))),
            };
            let message = reply_mut(&mut state.saved, conversation_id, &run_id).map(|message| {
                message.tokens_per_second = meter.tokens_per_second();
                message.error = error.or_else(|| {
                    message.content.trim().is_empty().then(|| {
                        if cancelled { "Respuesta parada." } else { "El modelo no ha escrito nada." }.to_string()
                    })
                });
                message.clone()
            });
            if let Err(error) = self.save(&state.saved) {
                tracing::error!(%error, "respuesta sin guardar");
            }
            (message, status)
        };
        if let Some(message) = message {
            self.emit(ServerEvent::MessageCompleted { message });
        }
        self.emit(ServerEvent::RunFinished { run_id, status });
    }

    fn write(&self, conversation_id: &str, run_id: &str, text: String) {
        let event = {
            let mut state = self.state();
            let Some(message) = reply_mut(&mut state.saved, conversation_id, run_id) else { return };
            let delta = text.strip_prefix(message.content.as_str()).map(str::to_string);
            message.content = text;
            match delta {
                Some(delta) if delta.is_empty() => return,
                Some(delta) => ServerEvent::TokenDelta {
                    conversation_id: conversation_id.into(),
                    message_id: message.id.clone(),
                    delta,
                },
                // El modelo ha corregido lo ya escrito: se manda entero.
                None => ServerEvent::MessageCompleted { message: message.clone() },
            }
        };
        self.emit(event);
    }

    pub fn cancel(&self) {
        let id = self.state().run.as_mut().map(|run| {
            run.cancelled = true;
            run.id.clone()
        });
        if let Some(id) = id {
            self.model.cancel(&id);
        }
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let pictures = {
            let mut state = self.state();
            if state.run.as_ref().is_some_and(|run| run.conversation_id == id) {
                bail!("Para la respuesta en curso antes de borrar la conversación.");
            }
            if let Some(chat) = state.saved.chats.iter().find(|chat| chat.conversation.id == id) {
                if !chat.private && chat.own_messages().len() < chat.messages.len() {
                    bail!("Esta conversación también está en tu ordenador. Bórrala cuando vuelva la conexión.");
                }
            }
            let chat = state.saved.chats.iter().find(|chat| chat.conversation.id == id);
            let pictures = chat.map(|chat| chat.pictures.clone()).unwrap_or_default();
            state.saved.chats.retain(|chat| chat.conversation.id != id);
            self.save(&state.saved)?;
            pictures
        };
        self.forget_pictures(&pictures);
        self.emit(ServerEvent::ConversationDeleted { conversation_id: id.into() });
        Ok(())
    }

    /// Pasa al ordenador lo hablado sin conexión y lo quita de aquí.
    ///
    /// Con `only` pasa esa conversación aunque sea privada: el usuario acaba de
    /// seguirla con el ordenador.
    pub async fn sync<F, W>(
        &self,
        only: Option<&str>,
        computer: &str,
        computers: &[crate::computers::Computer],
        post: F,
    ) -> Result<()>
    where
        F: Fn(String, Value) -> W,
        W: Future<Output = Result<Value>>,
    {
        let pending: Vec<Chat> = {
            let state = self.state();
            let busy = state.run.as_ref().map(|run| run.conversation_id.as_str());
            if only.is_some() && only == busy {
                bail!("Nova sigue con el mensaje anterior. Espera a que termine o párala.");
            }
            let wanted = |chat: &&Chat| match only {
                Some(id) => chat.conversation.id == id,
                None => {
                    !chat.private
                        && chat.computer.as_deref() == Some(computer)
                        && busy != Some(chat.conversation.id.as_str())
                }
            };
            state.saved.chats.iter().filter(wanted).cloned().collect()
        };
        for chat in pending {
            let id = &chat.conversation.id;
            let own = chat.own_messages();
            if own.len() != chat.messages.len() && chat.computer.as_deref() != Some(computer) {
                let Some(origin) = chat.computer.as_deref() else {
                    bail!("Esta conversación incluye mensajes de otro equipo. Continúala en este dispositivo.");
                };
                let name = computers.iter().find(|c| c.id == origin).map_or(origin, |c| c.name.as_str());
                bail!("Esta conversación sigue en «{name}». Elige ese equipo para continuarla.");
            }
            // Las imágenes, de una en una: juntas pueden ser demasiado para una sola petición.
            let pictures = self.filled(&chat.pictures);
            for one in pictures.chunks(1).chain(pictures.is_empty().then_some(&[][..])) {
                let body = json!({ "conversation": chat.conversation, "messages": own, "artifacts": one });
                let reply = post(format!("conversations/{id}/import"), body).await?;
                if !one.is_empty() && reply["artifacts"] != 1 {
                    bail!("Tu ordenador tiene una Nova anterior y no puede recibir las imágenes creadas en este dispositivo. Siguen aquí. Actualízala allí.");
                }
            }
            {
                let mut state = self.state();
                // Si se ha escrito algo mientras tanto, se vuelve a pasar luego:
                // el ordenador reconoce lo que ya tenía.
                state.saved.chats.retain(|other| {
                    other.conversation.id != *id
                        || other.computer != chat.computer
                        || other.messages.len() != chat.messages.len()
                });
                self.save(&state.saved)?;
                if state.saved.chats.iter().any(|other| other.conversation.id == *id) {
                    continue;
                }
            }
            self.forget_pictures(&chat.pictures);
            self.emit_conversation(&chat.conversation, false);
        }
        Ok(())
    }
}

fn reply_mut<'a>(saved: &'a mut Saved, conversation_id: &str, run_id: &str) -> Option<&'a mut ChatMessage> {
    let chat = saved.chats.iter_mut().find(|chat| chat.conversation.id == conversation_id)?;
    chat.messages
        .iter_mut()
        .find(|message| message.role == Role::Assistant && message.run_id.as_deref() == Some(run_id))
}

fn instructions(cloud: bool) -> String {
    let prompt = if cloud { PROMPT.replace("solo con el modelo de este dispositivo, ", "") } else { PROMPT.into() };
    format!("{prompt}\n\nFecha y hora: {}.", chrono::Local::now().format("%d/%m/%Y %H:%M"))
}

/// Lo más reciente de la conversación. El recorte exacto lo hace el modelo, que
/// sabe contar sus tokens; aquí solo se evita mandarle un historial enorme.
fn history(messages: &[ChatMessage], context_size: usize) -> Vec<(Role, String)> {
    let mut room = context_size * 4;
    let mut picked: Vec<(Role, String)> = messages
        .iter()
        .rev()
        .filter(|message| message.role != Role::System)
        .map(|message| {
            (message.role, text_or_note(&without_artifacts(&message.content), &message.images, &message.files))
        })
        .filter(|(_, text)| !text.trim().is_empty())
        .take_while(|(_, text)| {
            let fits = text.len() <= room;
            room = room.saturating_sub(text.len());
            fits
        })
        .collect();
    picked.reverse();
    let first = picked.iter().position(|(role, _)| *role == Role::User).unwrap_or(picked.len());
    picked.split_off(first)
}

/// El modelo no recibe los artefactos: aquí solo queda constancia de ellos.
fn without_artifacts(text: &str) -> String {
    let mut parts = text.split("[[artifact:");
    let mut clean = parts.next().unwrap_or_default().to_string();
    for part in parts {
        match part.split_once("]]") {
            Some((_, rest)) => {
                clean.push_str("[documento o imagen]");
                clean.push_str(rest);
            }
            None => clean.push_str(part),
        }
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ConnectionState;

    /// Contesta con textos cada vez más largos, como el modelo de Apple.
    struct Script {
        texts: Vec<&'static str>,
        fail: bool,
        seen: Mutex<Vec<Vec<(Role, String)>>>,
    }

    impl DeviceModel for Script {
        fn status(&self) -> BoxFuture<'_, Result<DeviceStatus>> {
            Box::pin(async {
                Ok(DeviceStatus {
                    device: "iPhone".into(),
                    available: true,
                    context_size: 4096,
                    ..DeviceStatus::default()
                })
            })
        }
        fn generate(&self, request: DeviceRequest, texts: mpsc::UnboundedSender<String>) -> BoxFuture<'_, Result<()>> {
            self.seen.lock().unwrap().push(request.history);
            for text in &self.texts {
                texts.send(text.to_string()).unwrap();
            }
            Box::pin(async move {
                if self.fail {
                    bail!("sin modelo")
                } else {
                    Ok(())
                }
            })
        }
        fn cancel(&self, _: &str) {}
    }

    struct Events(mpsc::UnboundedSender<Value>);

    impl ClientSink for Events {
        fn event(&self, event: Value) {
            let _ = self.0.send(event);
        }
        fn connection(&self, _: ConnectionState) {}
    }

    struct Fixture {
        chat: Arc<DeviceChat>,
        model: Arc<Script>,
        events: mpsc::UnboundedReceiver<Value>,
        folder: tempfile::TempDir,
    }

    fn fixture(texts: &[&'static str], fail: bool) -> Fixture {
        let folder = tempfile::tempdir().unwrap();
        let model = Arc::new(Script { texts: texts.to_vec(), fail, seen: Mutex::default() });
        let (sender, events) = mpsc::unbounded_channel();
        let chat = DeviceChat::open(model.clone(), Arc::new(Events(sender)), folder.path().join("chats.json")).unwrap();
        Fixture { chat: Arc::new(chat), model, events, folder }
    }

    impl Fixture {
        async fn finish(&mut self) -> Vec<Value> {
            let mut seen = Vec::new();
            loop {
                let event = self.events.recv().await.unwrap();
                let last = event["type"] == "run_finished";
                seen.push(event);
                if last {
                    return seen;
                }
            }
        }
    }

    #[tokio::test]
    async fn old_file_uses_apple_and_keeps_the_mode() {
        let test = fixture(&[], false);
        let path = test.folder.path().join("device-chats.json");
        std::fs::write(&path, r#"{"mode":"device","chats":[]}"#).unwrap();
        let chat = DeviceChat::open(test.model.clone(), test.chat.sink.clone(), path.clone()).unwrap();
        assert_eq!(chat.mode(), AnswerMode::Device);
        assert_eq!(chat.describe().await.unwrap().cloud.selection.engine, Engine::Apple);
        chat.select(Engine::Claude, Some("otro".into())).unwrap();
        chat.select(Engine::Claude, None).unwrap();
        let again = DeviceChat::open(test.model, test.chat.sink.clone(), path).unwrap();
        let state = again.describe().await.unwrap();
        assert_eq!(state.status.device, "iPhone");
        assert_eq!(state.status.model, "otro");
        assert!(!state.status.available);
        assert!(state.status.detail.unwrap().contains("Ajustes"));
    }

    #[cfg(not(target_os = "ios"))]
    #[tokio::test]
    async fn selected_engine_stays_until_the_reply_ends() {
        use axum::{
            routing::{get, post},
            Json, Router,
        };
        let gate = Arc::new(tokio::sync::Notify::new());
        let release = gate.clone();
        let routes = Router::new()
            .route("/models", get(|| async { Json(json!({"data": []})) }))
            .route("/chat/completions", post(move |Json(body): Json<Value>| async move {
                release.notified().await;
                let prompt = body["messages"][0]["content"].as_str().unwrap();
                assert!(prompt.contains("sin el ordenador del usuario"));
                assert!(!prompt.contains("solo con el modelo"));
                "data: {\"choices\":[{\"delta\":{\"content\":\"hola\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut test = fixture(&[], false);
        let chat = Arc::get_mut(&mut test.chat).unwrap();
        chat.model.set_test_base(format!("http://{}", listener.local_addr().unwrap()));
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        chat.model.set_key(Engine::Openai, "prueba").await.unwrap();
        chat.select(Engine::Openai, None).unwrap();
        let id = test.chat.send(Some("remote".into()), None, None, "Saluda").await.unwrap();
        assert!(test.chat.select(Engine::Apple, None).is_err());
        gate.notify_one();
        test.finish().await;
        let reply = test.chat.conversation(&id).unwrap()["messages"][1].clone();
        assert_eq!(reply["content"], "hola");
        assert!(reply["run_id"].as_str().unwrap().starts_with("device-iphone-openai-"));
        test.chat.select(Engine::Apple, None).unwrap();
    }

    fn computer_chat() -> Seed {
        let message = |id: &str, role, content: &str| ChatMessage {
            id: id.into(),
            conversation_id: "pc".into(),
            role,
            content: content.into(),
            images: Vec::new(),
            files: vec![],
            run_id: Some("pc-run".into()),
            error: None,
            tokens_per_second: None,
            created_at: Utc::now(),
        };
        Seed {
            conversation: Conversation {
                project_id: None,
                task: None,
                main: false,
                id: "pc".into(),
                title: "Viaje".into(),
                updated_at: Utc::now(),
            },
            messages: vec![
                message("a", Role::User, "Prepara el viaje"),
                message("b", Role::Assistant, "Listo: [[artifact:x-1]] fin"),
            ],
        }
    }

    #[tokio::test]
    async fn replies_stream_as_the_computer_would_and_survive_a_restart() {
        let mut test = fixture(&["Ho", "Hola", "Buenas"], false);
        let id = test.chat.send(Some("remote".into()), None, None, "Saluda").await.unwrap();
        let events = test.finish().await;
        let kinds: Vec<&str> = events.iter().map(|event| event["type"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "conversation_upserted",
                "message_started",
                "message_started",
                "token_delta",
                "token_delta",
                "message_completed",
                "message_completed",
                "run_finished"
            ]
        );
        assert_eq!(events[4]["delta"], "la");
        assert_eq!(events[0]["conversation"]["on_device"], true);

        let path = test.folder.path().join("chats.json");
        let again = DeviceChat::open(test.model.clone(), test.chat.sink.clone(), path).unwrap();
        let detail = again.conversation(&id).unwrap();
        assert_eq!(detail["messages"][1]["content"], "Buenas");
        assert!(detail["messages"][1]["run_id"].as_str().unwrap().starts_with("device-iphone-"));
    }

    #[tokio::test]
    async fn a_failure_is_explained_and_does_not_block_the_next_message() {
        let mut test = fixture(&[], true);
        let id = test.chat.send(Some("remote".into()), None, None, "Hola").await.unwrap();
        let events = test.finish().await;
        assert_eq!(events.last().unwrap()["status"], "failed");
        assert_eq!(test.chat.conversation(&id).unwrap()["messages"][1]["error"], "sin modelo");
        test.chat.send(Some("remote".into()), Some(id), None, "¿Y ahora?").await.unwrap();
    }

    #[tokio::test]
    async fn a_computer_chat_goes_on_here_and_only_the_new_part_returns() {
        let mut test = fixture(&["Claro"], false);
        test.chat.send(Some("remote".into()), Some("pc".into()), Some(computer_chat()), "Resume").await.unwrap();
        test.finish().await;
        let history = test.model.seen.lock().unwrap()[0].clone();
        assert_eq!(history[1].1, "Listo: [documento o imagen] fin");
        assert!(test.chat.delete("pc").is_err(), "el original está en el ordenador");

        // Si el ordenador falla, no se pierde nada.
        assert!(test.chat.sync(None, "remote", &[], |_, _| async { bail!("sin red") }).await.is_err());
        assert!(test.chat.conversation("pc").is_ok());

        let sent = Mutex::new(Vec::new());
        let post = |path: String, body: Value| {
            sent.lock().unwrap().push((path, body));
            async { Ok(Value::Null) }
        };
        test.chat.sync(None, "remote", &[], post).await.unwrap();
        let sent = sent.into_inner().unwrap();
        assert_eq!(sent[0].0, "conversations/pc/import");
        let texts: Vec<&str> =
            sent[0].1["messages"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap()).collect();
        assert_eq!(texts, ["Resume", "Claro"]);
        assert!(test.chat.conversation("pc").is_err());
        assert_eq!(test.events.recv().await.unwrap()["conversation"]["on_device"], false);
    }

    #[tokio::test]
    async fn private_chats_stay_until_the_user_takes_them_to_the_computer() {
        let mut test = fixture(&["Vale"], false);
        test.chat.set_mode(AnswerMode::Device).unwrap();
        let id = test.chat.send(Some("remote".into()), None, None, "Un secreto").await.unwrap();
        test.finish().await;
        test.chat.set_mode(AnswerMode::Auto).unwrap();

        let count = Mutex::new(0);
        let post = |_: String, _: Value| {
            *count.lock().unwrap() += 1;
            async { Ok(Value::Null) }
        };
        test.chat.sync(None, "remote", &[], post).await.unwrap();
        assert_eq!(*count.lock().unwrap(), 0);
        test.chat.sync(Some(&id), "remote", &[], post).await.unwrap();
        assert_eq!(*count.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn pending_chats_belong_to_their_computer() {
        let mut test = fixture(&["Vale"], false);
        test.chat.send(Some("a".into()), Some("pc".into()), Some(computer_chat()), "Sigue").await.unwrap();
        test.finish().await;
        let mac = crate::computers::Computer { id: "a".into(), name: "Mac".into(), url: String::new() };
        let never = |_: String, _: Value| async { bail!("No se debe enviar") };
        test.chat.sync(None, "b", &[], never).await.unwrap();
        let error = test.chat.sync(Some("pc"), "b", &[mac], never).await.unwrap_err();
        assert_eq!(error.to_string(), "Esta conversación sigue en «Mac». Elige ese equipo para continuarla.");
        test.chat.detach("a").unwrap();
        test.chat.sync(None, "a", &[], never).await.unwrap();
        assert!(test.chat.state().saved.chats[0].private);
        assert!(test.chat.state().saved.chats[0].computer.is_none());
        let error = test.chat.sync(Some("pc"), "b", &[], never).await.unwrap_err();
        assert!(error.to_string().contains("mensajes de otro equipo"));
        test.chat.delete("pc").unwrap();
    }

    #[tokio::test]
    async fn private_continuation_stays_private_after_choosing_a_computer() {
        let mut test = fixture(&["Vale"], false);
        test.chat.set_mode(AnswerMode::Device).unwrap();
        test.chat.send(Some("a".into()), Some("pc".into()), Some(computer_chat()), "Sigue").await.unwrap();
        test.finish().await;
        test.chat.use_computer().unwrap();
        assert_eq!(test.chat.mode(), AnswerMode::Auto);
        test.chat.sync(None, "a", &[], |_, _| async { bail!("Conversación privada") }).await.unwrap();
        let chat = &test.chat.state().saved.chats[0];
        assert!(chat.private && chat.computer.is_none());
    }

    #[cfg(not(target_os = "ios"))]
    #[tokio::test]
    async fn switching_during_import_keeps_the_chat_here() {
        use crate::client::computer_tests::{connected, fixture as network, server};
        let test = network();
        let client = &test.client;
        let (a, requests) = server("Mac", true).await;
        let (b, _) = server("PC", true).await;
        client.add(&a, "uno", None).await.unwrap();
        let first = connected(client).await;
        let mut local = fixture(&["Vale"], false);
        local.chat.send(Some(first.clone()), None, None, "Hola").await.unwrap();
        local.finish().await;
        let post = |path: String, body: Value| {
            let target = first.clone();
            async move { client.request_to(&target, "POST", &path, Some(body)).await }
        };
        let switch = async {
            tokio::time::timeout(std::time::Duration::from_secs(5), requests.started.notified()).await.unwrap();
            client.add(&b, "dos", None).await.unwrap();
            let second = connected(client).await;
            requests.release.notify_one();
            second
        };
        let (result, second) = tokio::join!(local.chat.sync(None, &first, &[], post), switch);
        assert_eq!(result.unwrap_err().to_string(), "Has cambiado de equipo.");
        local.chat.sync(None, &second, &[], |_, _| async { bail!("Equipo incorrecto") }).await.unwrap();
        assert_eq!(local.chat.state().saved.chats.len(), 1);
        client.pause();
    }

    #[tokio::test]
    async fn old_chats_and_interrupted_sync() {
        let mut test = fixture(&["Vale"], false);
        for text in ["Uno", "Dos"] {
            test.chat.send(Some("remote".into()), None, None, text).await.unwrap();
            test.finish().await;
        }
        let path = test.folder.path().join("chats.json");
        let mut saved = serde_json::to_value(&test.chat.state().saved).unwrap();
        for chat in saved["chats"].as_array_mut().unwrap() {
            chat.as_object_mut().unwrap().remove("computer");
        }
        std::fs::write(&path, saved.to_string()).unwrap();
        let chat = DeviceChat::open(test.model, test.chat.sink.clone(), path).unwrap();
        let count = Mutex::new(0);
        let post = |_: String, _: Value| {
            let mut sent = count.lock().unwrap();
            *sent += 1;
            let changed = *sent > 1;
            async move {
                if changed {
                    bail!("Has cambiado de equipo.");
                }
                Ok(Value::Null)
            }
        };
        assert!(chat.sync(None, "remote", &[], post).await.is_err());
        let remaining = chat.state().saved.chats.clone();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].computer.as_deref(), Some("remote"));
        chat.sync(None, "b", &[], post).await.unwrap();
        assert_eq!(*count.lock().unwrap(), 2);
        chat.sync(Some(&remaining[0].conversation.id), "b", &[], |_, _| async { Ok(Value::Null) }).await.unwrap();
        assert!(chat.state().saved.chats.is_empty());
    }

    #[test]
    fn long_histories_keep_the_latest_turns_and_start_with_the_user() {
        let mut messages = Vec::new();
        for index in 0..20 {
            let mut message = computer_chat().messages.remove(index % 2);
            message.content = format!("{index} {}", "x".repeat(100));
            messages.push(message);
        }
        let picked = history(&messages, 130);
        assert!(picked.len() < 6 && picked[0].0 == Role::User);
        assert!(picked.last().unwrap().1.starts_with("19"));
    }

    #[cfg(not(target_os = "ios"))]
    async fn painter(
        texts: &[&'static str],
        installed: bool,
        hang: bool,
    ) -> (Fixture, Arc<crate::device_images::testing::Phone>) {
        use crate::device_images::testing::{images, Phone};
        let mut test = fixture(texts, false);
        let phone = Arc::new(Phone { room: (6 << 30).into(), hang, ..Phone::default() });
        let images = images(test.folder.path(), &phone, test.chat.sink.clone(), installed);
        let secrets = Arc::new(crate::secrets::Secrets::in_memory());
        // El mismo reparto de memoria para los dos, como en el iPhone.
        let models = DeviceModels::new(test.model.clone(), secrets).unwrap().with_local(images.local.clone());
        let path = test.folder.path().join("chats.json");
        let chat = DeviceChat::with_models(models, test.chat.sink.clone(), path).unwrap();
        test.chat = Arc::new(chat.with_images(images));
        (test, phone)
    }

    #[cfg(not(target_os = "ios"))]
    #[tokio::test]
    async fn a_picture_is_made_kept_and_handed_to_the_computer() {
        let (mut test, phone) = painter(&["A white cat, oil painting"], true, false).await;
        let id = test.chat.send(Some("pc".into()), None, None, "Hazme una imagen de un gato").await.unwrap();
        let events = test.finish().await;
        let made = events.iter().find(|event| event["type"] == "artifact_completed").unwrap()["artifact"].clone();
        assert!(made["content"].as_str().unwrap().starts_with("data:image/png;base64,iVBOR"));
        assert!(made["created_in"].as_str().unwrap().starts_with("device-iphone-images-"));
        assert!(events.iter().any(|event| event["message"]["content"] == "Creando la imagen… paso 2 de 4."));
        assert_eq!(phone.orders.lock().unwrap()[0].0, "A white cat, oil painting");

        // Al abrir otra vez la conversación, la imagen sigue ahí; en el archivo no va su contenido.
        let picture = made["id"].as_str().unwrap().to_string();
        let detail = test.chat.conversation(&id).unwrap();
        assert_eq!(detail["messages"][1]["content"], format!("[[artifact:{picture}]]"));
        assert_eq!(detail["artifacts"][0], made);
        assert!(!std::fs::read_to_string(test.folder.path().join("chats.json")).unwrap().contains("iVBOR"));
        assert!(test.chat.picture(&picture).unwrap().unwrap().starts_with(b"\x89PNG"));
        assert!(test.chat.picture("otra").unwrap().is_none());

        // «Otra versión» también es una imagen, porque la anterior lo era.
        test.chat.send(Some("pc".into()), Some(id.clone()), None, "Otra versión").await.unwrap();
        test.finish().await;
        assert_eq!(phone.orders.lock().unwrap().len(), 2);

        // Un ordenador sin actualizar no confirma las imágenes: aquí no se borra nada.
        let old = test.chat.sync(None, "pc", &[], |_, _| async { Ok(json!({})) }).await.unwrap_err();
        assert!(old.to_string().contains("Siguen aquí"));
        assert!(test.chat.picture(&picture).unwrap().is_some());
        let sent = Mutex::new(Vec::new());
        let post = |_, body: Value| {
            sent.lock().unwrap().push(body["artifacts"][0]["id"].clone());
            async { Ok(json!({ "artifacts": 1 })) }
        };
        test.chat.sync(None, "pc", &[], post).await.unwrap();
        assert_eq!(sent.lock().unwrap().len(), 2);
        assert!(test.chat.picture(&picture).unwrap().is_none());
        assert_eq!(std::fs::read_dir(test.folder.path().join("device-images")).unwrap().count(), 0);
    }

    #[cfg(not(target_os = "ios"))]
    #[tokio::test]
    async fn without_the_model_it_says_how_to_get_it() {
        let (mut test, phone) = painter(&["A cat"], false, false).await;
        let id = test.chat.send(None, None, None, "Dibújame un gato").await.unwrap();
        test.finish().await;
        let reply = test.chat.conversation(&id).unwrap()["messages"][1].clone();
        assert!(reply["content"].as_str().unwrap().contains("4,3 GB") && reply["error"].is_null());
        assert!(phone.orders.lock().unwrap().is_empty());
        // Lo demás lo sigue contestando el modelo de texto.
        test.chat.send(None, Some(id), None, "Hola").await.unwrap();
        test.finish().await;
        assert_eq!(test.model.seen.lock().unwrap().len(), 1);
    }

    #[cfg(not(target_os = "ios"))]
    #[tokio::test]
    async fn stopping_a_picture_leaves_no_progress_behind() {
        let (mut test, phone) = painter(&[""], true, true).await;
        let id = test.chat.send(None, None, None, "Hazme una imagen de un gato").await.unwrap();
        while phone.orders.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        test.chat.cancel();
        test.finish().await;
        let reply = test.chat.conversation(&id).unwrap()["messages"][1].clone();
        assert_eq!((&reply["content"], &reply["error"]), (&json!(""), &json!("Respuesta parada.")));
        // El modelo de texto no escribió nada: se pidió con las palabras del usuario.
        assert_eq!(phone.orders.lock().unwrap()[0].0, "Hazme una imagen de un gato");
        test.chat.delete(&id).unwrap();
    }
}

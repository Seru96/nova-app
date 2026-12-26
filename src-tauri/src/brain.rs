//! El Nodo Cerebro: une almacén, motores, agentes, correo y pantalla, y reparte
//! los eventos a todos los clientes.

use crate::attachments::Attachments;
use crate::computer::ComputerControl;
use crate::email::EmailProvider;
use crate::builder::page::PageRunner;
use crate::launcher::Launcher;
use crate::connectors::Connectors;
use crate::mcp::McpHub;
use crate::model_engine::{EngineRouter, LocalModel, CANCELLED, ModelEngine};
use crate::oauth::{secret_name, AccountTokens, FixedToken, Login, OAuthConfig};
use crate::protocol::*;
use crate::secrets::Secrets;
use crate::settings::Settings;
use crate::store::Store;
use crate::{agent_loop, chat, email, proactive_watcher};
use anyhow::{bail, Context, Result};
use chrono::Utc;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot, watch};
use tokio_util::sync::CancellationToken;

/// Eventos que un cliente lento puede acumular antes de pedir el estado entero.
const EVENT_BUFFER: usize = 8192;

mod queue;
mod screen;
pub(crate) use screen::ScreenRequest;

struct Run {
    screen: ScreenRequest,
    simulation: bool,
    batch: Option<String>,
    waiting: usize,
    /// Ya tiene respuesta y espera sitio para seguir.
    returning: bool,
    /// El lote cuyo resultado se está escribiendo en el chat general.
    closing: Option<String>,
    conversation_id: String,
    cancel: CancellationToken,
}

/// Un objetivo que lanza la cola de un proyecto.
struct Share {
    project: String,
    /// El lote que se cierra. Sin él, es un trabajo repartido.
    closing: Option<String>,
}

struct Pending {
    intervention: Intervention,
    answer: oneshot::Sender<InterventionAnswer>,
}

pub struct Brain {
    pub data_dir: PathBuf,
    pub settings: Arc<RwLock<Settings>>,
    pub secrets: Arc<Secrets>,
    pub store: Store,
    pub images: crate::images::Images,
    pub engines: EngineRouter,
    pub computer: ComputerControl,
    pub launcher: Arc<dyn Launcher>,
    /// Donde se prueban las apps que hace Nova.
    pub pages: Arc<dyn PageRunner>,
    pub mcp: McpHub,
    /// Servicios de internet que el usuario ha conectado.
    pub connectors: Arc<Connectors>,
    pub http: reqwest::Client,
    /// Cambia de valor cada vez que se guardan ajustes, claves o cuentas.
    pub config_version: watch::Sender<u64>,
    /// Pide una revisión inmediata del correo.
    pub check_mail: tokio::sync::Notify,
    events: broadcast::Sender<ServerEvent>,
    queue: Mutex<queue::Queue>,
    slots: tokio::sync::Notify,
    runs: Mutex<HashMap<String, Run>>,
    interventions: Mutex<HashMap<String, Pending>>,
    watcher: Mutex<WatcherStatus>,
    mailboxes: Mutex<HashMap<String, Arc<dyn EmailProvider>>>,
}

pub struct BrainParts {
    pub data_dir: PathBuf,
    pub settings: Arc<RwLock<Settings>>,
    pub secrets: Arc<Secrets>,
    pub store: Store,
    pub local: Arc<dyn LocalModel>,
    pub computer: ComputerControl,
    pub launcher: Arc<dyn Launcher>,
    /// Donde se prueban las apps que hace Nova.
    pub pages: Arc<dyn PageRunner>,
}

impl Brain {
    pub fn new(parts: BrainParts) -> Result<Arc<Self>> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .user_agent(concat!("Nova/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let engines =
            EngineRouter::new(parts.local, Arc::clone(&parts.settings), Arc::clone(&parts.secrets));
        let connectors = Arc::new(Connectors::open(&parts.data_dir, Arc::clone(&parts.secrets))?);
        Ok(Arc::new(Self {
            data_dir: parts.data_dir,
            settings: parts.settings,
            secrets: parts.secrets,
            store: parts.store,
            images: Default::default(),
            engines,
            computer: parts.computer,
            launcher: parts.launcher,
            pages: parts.pages,
            mcp: McpHub::default(),
            connectors,
            http,
            config_version: watch::Sender::new(0),
            check_mail: tokio::sync::Notify::new(),
            events: broadcast::Sender::new(EVENT_BUFFER),
            queue: Mutex::default(),
            slots: tokio::sync::Notify::new(),
            runs: Mutex::default(),
            interventions: Mutex::default(),
            watcher: Mutex::default(),
            mailboxes: Mutex::default(),
        }))
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().unwrap().clone()
    }

    pub fn settings_path(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }

    pub fn save_settings(&self, new: Settings) -> Result<()> {
        new.validate()?;
        let mut new = new;
        let mut current = self.settings.write().unwrap();
        new.computer.cloud_allowed.retain(|p| current.computer.cloud_allowed.contains(p)
            && (*p != crate::settings::CloudProvider::Openai || current.engine.openai_base_url == new.engine.openai_base_url));
        crate::model_choice::remember(&current.engine, &mut new.engine, &self.data_dir);
        new.save(&self.settings_path())?;
        *current = new;
        drop(current);
        self.config_changed();
        Ok(())
    }

    /// Avisa a los servicios de que relean ajustes, claves y cuentas.
    pub fn config_changed(&self) {
        self.mailboxes.lock().unwrap().clear();
        self.config_version.send_modify(|version| *version += 1);
        self.emit(ServerEvent::EngineStatus { status: self.engine_status() });
    }

    // ------------------------------------------------------------- Eventos ---

    pub fn emit(&self, event: ServerEvent) {
        // Sin clientes conectados no hay a quién avisar, y no pasa nada.
        let _ = self.events.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.events.subscribe()
    }

    pub fn notice(&self, level: NoticeLevel, message: impl Into<String>) {
        self.emit(ServerEvent::Notice { level, message: message.into() });
    }

    pub fn engine_status(&self) -> crate::protocol::EngineStatus {
        let mut status = self.engines.status();
        status.screen = Some(ScreenStatus {
            mode: self.settings().computer.mode,
            how: if status.vision {
                ScreenHow::Vision
            } else if status.engine.is_empty() || cfg!(target_os = "linux") {
                ScreenHow::None
            } else {
                ScreenHow::Elements
            },
        });
        status.can_redesign = Some(crate::images::plan(self).is_ok());
        status
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        let settings = self.settings();
        let mut interventions: Vec<Intervention> =
            self.interventions.lock().unwrap().values().map(|pending| pending.intervention.clone()).collect();
        interventions.sort_by_key(|intervention| intervention.created_at);
        Ok(Snapshot {
            protocol_version: PROTOCOL_VERSION,
            node_name: node_name(&settings),
            projects: self.store.projects()?,
            conversations: self.store.conversations()?,
            nodes: self.store.recent_nodes(20)?,
            interventions,
            alerts: self.store.alerts()?,
            accounts: self.store.accounts()?,
            engine: self.engine_status(),
            watcher: self.watcher_status(),
            active_runs: self.runs.lock().unwrap().keys().cloned().collect(),
        })
    }

    pub fn watcher_status(&self) -> WatcherStatus {
        self.watcher.lock().unwrap().clone()
    }

    pub fn update_watcher(&self, change: impl FnOnce(&mut WatcherStatus)) {
        let status = {
            let mut status = self.watcher.lock().unwrap();
            change(&mut status);
            status.clone()
        };
        self.emit(ServerEvent::WatcherStatus { status });
    }

    // ------------------------------------------------------------ Mensajes ---

    /// Atiende lo que pide un cliente. Los trabajos largos siguen por su cuenta.
    pub async fn handle(self: &Arc<Self>, message: ClientMessage) -> Result<()> {
        match message {
            ClientMessage::Ping => self.emit(ServerEvent::Pong),
            ClientMessage::Sync => self.emit(ServerEvent::Snapshot { snapshot: Box::new(self.snapshot()?) }),
            ClientMessage::SendChat { conversation_id, project_id, text, mode, screen, images, files } => {
                let attachments = Attachments::read(images, files).await?;
                self.submit(conversation_id, project_id, &text, mode, attachments, ScreenRequest::remote(screen))?;
            }
            ClientMessage::CancelRun { run_id } => self.cancel_run(&run_id),
            ClientMessage::AnswerIntervention { intervention_id, answer } => {
                self.answer(&intervention_id, answer)?;
            }
            ClientMessage::ResolveAlert { alert_id, action, draft } => {
                proactive_watcher::resolve_alert(self, &alert_id, action, draft).await?;
            }
            ClientMessage::DeleteConversation { conversation_id } => {
                self.delete_conversation(&conversation_id)?;
            }
            ClientMessage::StopComputer => self.computer.stop(),
        }
        Ok(())
    }

    /// Guarda el mensaje y arranca la respuesta. Devuelve la conversación.
    pub fn send_chat(
        self: &Arc<Self>,
        conversation_id: Option<String>,
        text: &str,
        mode: ChatMode,
        attachments: Attachments,
    ) -> Result<String> {
        self.send_in_project(conversation_id, None, text, mode, attachments)
    }

    pub fn send_in_project(
        self: &Arc<Self>,
        conversation_id: Option<String>,
        project_id: Option<String>,
        text: &str,
        mode: ChatMode,
        attachments: Attachments,
    ) -> Result<String> {
        self.submit(conversation_id, project_id, text, mode, attachments, ScreenRequest::Normal)
    }

    /// El modelo que contesta en una conversación. En un proyecto puede haber uno
    /// para el chat general, que coordina, y otro para los hilos.
    pub fn engine_for(&self, conversation: &str) -> Result<Arc<dyn ModelEngine>> {
        let Some(chat) = self.store.conversation(conversation)? else { return self.engines.interactive() };
        let Some(project) = chat.project_id else { return self.engines.interactive() };
        let project = self.store.project(&project)?;
        self.engines.chosen(if chat.main { project.coordinator.as_ref() } else { project.agents.as_ref() })
    }

    fn is_main(&self, conversation: Option<&str>) -> Result<bool> {
        let found = conversation.map(|id| self.store.conversation(id)).transpose()?.flatten();
        Ok(found.is_some_and(|c| c.main))
    }

    pub(crate) fn submit(
        self: &Arc<Self>,
        conversation_id: Option<String>,
        project_id: Option<String>,
        text: &str,
        mode: ChatMode,
        attachments: Attachments,
        screen: ScreenRequest,
    ) -> Result<String> {
        let _guard = self.queue.lock().unwrap();
        let simulation = self.check_screen(screen)?;
        let text = text.trim();
        if text.is_empty() && attachments.is_empty() {
            bail!("El mensaje está vacío.");
        }
        let mut without_vision = false;
        if !attachments.images.is_empty() {
            self.engines.interactive()?;
            if let Err(vision) = self.engines.vision() {
                if let Err(reason) = crate::images::plan(self) {
                    bail!("{vision} {reason}");
                }
                without_vision = true;
            }
        }
        let follow_up = crate::intent::image_follow_up(text)
            && conversation_id
                .as_deref()
                .map(|id| self.store.shown_artifacts(id))
                .transpose()?
                .is_some_and(|items| items.iter().any(crate::images::generated));
        let act = screen != ScreenRequest::Normal || without_vision
            || follow_up
            || mode == ChatMode::Agent
            // Los hilos no reciben los adjuntos: con ellos no se fuerza el reparto.
            || attachments.is_empty() && crate::intent::has_parts(text) && self.is_main(conversation_id.as_deref())?
            || crate::builder::takes(self, conversation_id.as_deref(), project_id.as_deref(), text)
            || crate::intent::is_order(text, !attachments.is_empty())
            || self.connectors.is_order(text)
            || !chat::fits(self, conversation_id.as_deref(), project_id.as_deref(), text, &attachments)?;
        let named = chat::text_or_note(text, &attachments.images_info(), &attachments.files_info());
        let now = Utc::now();
        let mut conversation = match &conversation_id {
            Some(id) => self.store.conversation(id)?.context("Esa conversación ya no existe.")?,
            None => Conversation { project_id, task: None, main: false, id: new_id(), title: chat::title_from(&attachments.title(text)), updated_at: now },
        };
        if self.runs.lock().unwrap().values().any(|run| run.conversation_id == conversation.id) {
            bail!("Nova sigue con el mensaje anterior. Espera a que termine o párala.");
        }
        if conversation.task == Some(Task::Queued) {
            if conversation.project_id.is_some() {
                bail!("Empieza los trabajos del proyecto antes de escribir en esta conversación.");
            }
            self.store.claim_task(&conversation.id)?;
            conversation.task = Some(Task::Started);
        }
        conversation.updated_at = now;
        self.store.save_conversation(&conversation)?;
        self.emit(ServerEvent::ConversationUpserted { conversation: conversation.clone() });

        let message = ChatMessage {
            id: new_id(),
            conversation_id: conversation.id.clone(),
            role: Role::User,
            content: text.into(),
            images: attachments.images_info(),
            files: attachments.files_info(),
            run_id: None,
            error: None,
            tokens_per_second: None,
            created_at: now,
        };
        self.store.save_message_with(&message, &attachments)?;
        self.emit(ServerEvent::MessageCompleted { message });

        self.launch(&conversation, named, act, None, screen, simulation);
        Ok(conversation.id)
    }

    fn launch(self: &Arc<Self>, conversation: &Conversation, goal: String, act: bool, share: Option<Share>, screen: ScreenRequest, simulation: bool) {
        let (batch, closing) = share.map_or((None, None), |share| (Some(share.project), share.closing));
        let run_id = new_id();
        let cancel = CancellationToken::new();
        self.runs.lock().unwrap().insert(
            run_id.clone(),
            Run { screen, simulation, batch, closing: closing.clone(), waiting: 0, returning: false, conversation_id: conversation.id.clone(), cancel: cancel.clone() },
        );
        let (brain, conversation_id) = (Arc::clone(self), conversation.id.clone());
        tokio::spawn(async move {
            // En su propia tarea, para que un fallo interno no deje el objetivo
            // marcado como activo para siempre.
            let work = {
                let (brain, conversation_id, run_id, cancel) =
                    (Arc::clone(&brain), conversation_id.clone(), run_id.clone(), cancel.clone());
                tokio::spawn(async move {
                    if screen == ScreenRequest::Local {
                        if let Err(error) = brain.computer.begin_screen() {
                            brain.notice(NoticeLevel::Error, error.to_string());
                            return AgentStatus::Failed;
                        }
                    }
                    if let Some(batch) = closing {
                        crate::projects::close(&brain, &conversation_id, &run_id, &batch, cancel).await
                    } else if act {
                        agent_loop::start(&brain, &conversation_id, &run_id, &goal, cancel).await
                    } else {
                        chat::reply(&brain, &conversation_id, &run_id, &goal, None, cancel).await
                    }
                })
            };
            let status = work.await.unwrap_or_else(|error| {
                tracing::error!(%error, "el objetivo ha fallado por dentro");
                brain.notice(NoticeLevel::Error, "Ha habido un fallo interno. Vuelve a intentarlo.");
                AgentStatus::Failed
            });
            brain.computer.release(&run_id).await;
            brain.forget_interventions(&run_id);
            if screen == ScreenRequest::Local {
                brain.computer.show_main();
            }
            brain.finish_run(run_id, status);
        });
    }

    /// Lo que se está contestando ahora en una conversación.
    pub fn active_run(&self, conversation_id: &str) -> Option<String> {
        let runs = self.runs.lock().unwrap();
        runs.iter().find(|(_, run)| run.conversation_id == conversation_id).map(|(id, _)| id.clone())
    }

    pub fn cancel_run(&self, run_id: &str) {
        if let Some(run) = self.runs.lock().unwrap().get(run_id) {
            run.cancel.cancel();
        }
    }

    pub fn cancel_all(&self) {
        let mut queue = self.queue.lock().unwrap();
        queue.clear();
        for run in self.runs.lock().unwrap().values() {
            run.cancel.cancel();
        }
    }

    pub fn waiting(&self, id: &str) -> bool {
        self.interventions.lock().unwrap().values().any(|p| p.intervention.conversation_id == id)
    }

    pub(crate) fn with_members<T>(&self, read: impl FnOnce() -> Result<T>) -> Result<T> {
        let _guard = self.queue.lock().unwrap();
        read()
    }

    pub fn busy(&self) -> bool {
        !self.runs.lock().unwrap().is_empty()
    }

    fn delete_conversation(self: &Arc<Self>, id: &str) -> Result<()> {
        let mut queue = self.queue.lock().unwrap();
        if self.runs.lock().unwrap().values().any(|run| run.conversation_id == id) {
            bail!("Para el trabajo en curso antes de borrar la conversación.");
        }
        if self.store.conversation(id)?.is_some_and(|c| c.main) {
            bail!("El chat general se borra con su proyecto.");
        }
        self.store.delete_conversation(id)?;
        self.emit(ServerEvent::ConversationDeleted { conversation_id: id.into() });
        self.advance(&mut queue);
        Ok(())
    }

    /// Recibe lo que el móvil habló sin conexión. Repetirlo no duplica nada.
    pub fn import_conversation(
        &self,
        conversation: Conversation,
        messages: &[ChatMessage],
        pictures: &[Artifact],
    ) -> Result<()> {
        let _guard = self.queue.lock().unwrap();
        let valid = |message: &ChatMessage| {
            message.conversation_id == conversation.id
                && message.role != Role::System
                && is_device_run(message.run_id.as_deref())
        };
        if !messages.iter().all(valid) {
            bail!("Esos mensajes no son de una conversación hecha en el móvil.");
        }
        let pictures = pictures.iter().map(|picture| self.imported_picture(&conversation.id, picture));
        let pictures = pictures.collect::<Result<Vec<_>>>()?;
        let merged = match self.store.conversation(&conversation.id)? {
            Some(known) => Conversation { updated_at: known.updated_at.max(conversation.updated_at), ..known },
            None => Conversation { project_id: None, task: None, main: false, ..conversation },
        };
        self.store.save_conversation(&merged)?;
        for picture in pictures {
            self.store.save_artifact(&picture)?;
            self.emit(ServerEvent::ArtifactCompleted { artifact: picture });
        }
        for message in messages {
            self.store.save_message(message)?;
            self.emit(ServerEvent::MessageCompleted { message: message.clone() });
        }
        self.emit(ServerEvent::ConversationUpserted { conversation: merged });
        Ok(())
    }

    /// Una imagen creada en el móvil, con su archivo junto a las que crea este equipo.
    fn imported_picture(&self, conversation: &str, picture: &Artifact) -> Result<Artifact> {
        let data = picture.content.strip_prefix("data:image/png;base64,").unwrap_or_default();
        if picture.kind != ArtifactKind::Image
            || picture.conversation_id != conversation
            || !is_device_run(picture.created_in.as_deref())
            || uuid::Uuid::parse_str(&picture.id).is_err()
            || self.store.artifact(&picture.id)?.is_some_and(|known| known.conversation_id != conversation)
        {
            bail!("Esa imagen no es de una conversación hecha en el móvil.");
        }
        let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data)?;
        let shown = crate::pictures::prepare(&bytes)?;
        let folder = self.settings().workspace(&self.data_dir).join("Imágenes");
        std::fs::create_dir_all(&folder)?;
        let path = folder.join(format!("{}.png", picture.id));
        std::fs::write(&path, &bytes)?;
        Ok(Artifact { content: shown.data_url, path: Some(path.display().to_string()), preview: None, ..picture.clone() })
    }

    // ----------------------------------------------------- Intervenciones ---

    /// Pregunta al usuario y espera, en el PC, el móvil o Telegram.
    pub async fn ask(self: &Arc<Self>, intervention: Intervention, cancel: &CancellationToken) -> Result<InterventionAnswer> {
        let (sender, receiver) = oneshot::channel();
        let id = intervention.id.clone();
        self.interventions
            .lock()
            .unwrap()
            .insert(id.clone(), Pending { intervention: intervention.clone(), answer: sender });
        let run = intervention.run_id.clone();
        let local = self.screen_request(&run) == ScreenRequest::Local || self.computer.is_aside();
        let previous = local.then(|| self.computer.before_question()).flatten();
        self.emit(ServerEvent::InterventionRequested { intervention });
        self.yield_slot(&run);
        let result = tokio::select! {
            answer = receiver => answer.context(CANCELLED),
            _ = cancel.cancelled() => {
                self.interventions.lock().unwrap().remove(&id);
                self.emit(ServerEvent::InterventionResolved { intervention_id: id });
                Err(anyhow::anyhow!(CANCELLED))
            }
        };
        self.reclaim_slot(&run, cancel).await;
        if local && !self.interventions.lock().unwrap().values().any(|p| p.intervention.run_id == run) {
            if let Err(error) = self.computer.resume_screen(previous) {
                self.cancel_run(&run);
                self.notice(NoticeLevel::Error, error.to_string());
                return Err(error);
            }
        }
        result
    }

    pub fn answer(&self, id: &str, answer: InterventionAnswer) -> Result<()> {
        let pending = {
            let mut interventions = self.interventions.lock().unwrap();
            let kind = interventions.get(id).map(|pending| pending.intervention.kind);
            match (kind, &answer) {
                (None, _) => bail!("Esa pregunta ya está resuelta."),
                (Some(InterventionKind::Approval), InterventionAnswer::Text { .. }) => {
                    bail!("Hace falta aprobar o rechazar.")
                }
                (Some(InterventionKind::Question), InterventionAnswer::Approve) => {
                    bail!("Hace falta una respuesta escrita.")
                }
                _ => interventions.remove(id),
            }
        };
        if let Some(pending) = pending {
            // Si el agente ya no espera, la respuesta no cambia nada.
            let _ = pending.answer.send(answer);
        }
        self.emit(ServerEvent::InterventionResolved { intervention_id: id.into() });
        Ok(())
    }

    pub fn intervention(&self, id: &str) -> Option<Intervention> {
        self.interventions.lock().unwrap().get(id).map(|pending| pending.intervention.clone())
    }

    fn forget_interventions(&self, run_id: &str) {
        let ids: Vec<String> = {
            let mut interventions = self.interventions.lock().unwrap();
            let ids: Vec<String> = interventions
                .iter()
                .filter(|(_, pending)| pending.intervention.run_id == run_id)
                .map(|(id, _)| id.clone())
                .collect();
            for id in &ids {
                interventions.remove(id);
            }
            ids
        };
        for intervention_id in ids {
            self.emit(ServerEvent::InterventionResolved { intervention_id });
        }
    }

    // ------------------------------------------------------------- Cuentas ---

    fn oauth_config(&self, kind: EmailProviderKind) -> Result<OAuthConfig> {
        OAuthConfig::for_provider(kind, &self.settings().watcher, self.secrets.get("google_client_secret")?)
    }

    /// Abre el inicio de sesión y devuelve la dirección que hay que visitar en
    /// este mismo equipo. La cuenta aparece cuando el usuario termina.
    pub async fn connect_account(self: &Arc<Self>, kind: EmailProviderKind) -> Result<url::Url> {
        let login = Login::start(self.oauth_config(kind)?).await?;
        let url = login.url.clone();
        let brain = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(error) = brain.finish_login(kind, login).await {
                brain.notice(NoticeLevel::Error, format!("No se ha conectado la cuenta: {error:#}"));
            }
        });
        Ok(url)
    }

    async fn finish_login(&self, kind: EmailProviderKind, login: Login) -> Result<()> {
        let tokens = login.finish(&self.http).await?;
        let refresh = tokens.refresh_token.context("falta el permiso permanente")?;
        let address = email::provider(kind, self.http.clone(), Arc::new(FixedToken(tokens.access_token)))
            .address()
            .await
            .context("la cuenta no deja leer su dirección")?;
        let account = self.store.upsert_account(kind, &address)?;
        self.secrets.set(&secret_name(&account.id), &refresh)?;
        self.config_changed();
        self.emit(ServerEvent::AccountsChanged { accounts: self.store.accounts()? });
        self.notice(NoticeLevel::Info, format!("{address} conectada."));
        self.check_mail.notify_one();
        Ok(())
    }

    pub fn remove_account(&self, id: &str) -> Result<()> {
        self.store.delete_account(id)?;
        self.secrets.delete(&secret_name(id))?;
        self.config_changed();
        self.emit(ServerEvent::AccountsChanged { accounts: self.store.accounts()? });
        Ok(())
    }

    pub fn account(&self, id: &str) -> Result<EmailAccount> {
        self.store
            .accounts()?
            .into_iter()
            .find(|account| account.id == id)
            .context("Esa cuenta de correo ya no está conectada.")
    }

    pub fn mailbox(&self, account: &EmailAccount) -> Result<Arc<dyn EmailProvider>> {
        if let Some(mailbox) = self.mailboxes.lock().unwrap().get(&account.id) {
            return Ok(Arc::clone(mailbox));
        }
        let tokens = AccountTokens::new(
            self.http.clone(),
            self.oauth_config(account.provider)?,
            Arc::clone(&self.secrets),
            &account.id,
        );
        let mailbox = email::provider(account.provider, self.http.clone(), Arc::new(tokens));
        self.mailboxes.lock().unwrap().insert(account.id.clone(), Arc::clone(&mailbox));
        Ok(mailbox)
    }

    /// Recuerdos relacionados con un texto, por significado o por palabras.
    pub async fn recall(&self, query: &str, limit: usize) -> Vec<String> {
        let found = async {
            if !self.store.has_memories()? {
                return Ok(Vec::new());
            }
            let mut memories = match self.engines.embed(query).await {
                Some(vector) => self.store.search_memories_vector(&vector, limit)?,
                None => Vec::new(),
            };
            for memory in self.store.search_memories_text(query, limit as u32)? {
                if memories.len() < limit && !memories.iter().any(|known| known.id == memory.id) {
                    memories.push(memory);
                }
            }
            anyhow::Ok(memories)
        };
        match found.await {
            Ok(memories) => memories.into_iter().map(|memory| memory.text).collect(),
            Err(error) => {
                tracing::warn!(%error, "no se pudo consultar la memoria");
                Vec::new()
            }
        }
    }

    pub async fn remember(&self, text: &str) -> Result<()> {
        let text = text.trim();
        if text.is_empty() || text.chars().count() > 2000 {
            bail!("Un recuerdo debe tener entre 1 y 2000 caracteres.");
        }
        let vector = self.engines.embed(text).await;
        self.store.add_memory(text, vector.as_deref())
    }
}

pub fn node_name(settings: &Settings) -> String {
    if !settings.node_name.trim().is_empty() {
        return settings.node_name.trim().into();
    }
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Nova".into())
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use crate::computer::testing::{control, FakeDesktop};
    use crate::builder::testing::FakePages;
    use crate::launcher::testing::FakeLauncher;
    use crate::model_engine::testing::ScriptedEngine;

    pub struct TestBrain {
        pub brain: Arc<Brain>,
        pub engine: Arc<ScriptedEngine>,
        pub desktop: Arc<FakeDesktop>,
        pub launcher: Arc<FakeLauncher>,
        pub folder: tempfile::TempDir,
    }

    impl TestBrain {
        pub fn new(replies: &[&str]) -> Self {
            Self::with_vision(replies, false)
        }

        pub fn with_vision(replies: &[&str], vision: bool) -> Self {
            let engine = Arc::new(ScriptedEngine { vision, ..ScriptedEngine::new(replies) });
            Self::build(engine.clone(), engine, Arc::new(FakePages))
        }

        /// Con otro motor, por ejemplo un modelo de verdad.
        pub fn with_engine(local: Arc<dyn LocalModel>) -> Self {
            Self::build(local, Arc::default(), Arc::new(FakePages))
        }

        /// Un proyecto, siempre el mismo.
        pub fn project(&self) -> String {
            if let Some(project) = self.brain.store.projects().unwrap().pop() {
                return project.id;
            }
            let now = chrono::Utc::now();
            let project = crate::protocol::Project {
                id: crate::protocol::new_id(),
                name: "Pruebas".into(),
                created_at: now,
                updated_at: now,
                ..Default::default()
            };
            self.brain.store.save_project(&project, true).unwrap().id
        }

        /// Con un modelo y una ventana de pruebas de verdad.
        pub fn with_pages(local: Arc<dyn LocalModel>, pages: Arc<dyn PageRunner>) -> Self {
            Self::build(local, Arc::default(), pages)
        }

        fn build(local: Arc<dyn LocalModel>, engine: Arc<ScriptedEngine>, pages: Arc<dyn PageRunner>) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let desktop = Arc::new(FakeDesktop::default());
            let launcher = Arc::new(FakeLauncher::default());
            let brain = Brain::new(BrainParts {
                data_dir: folder.path().into(),
                settings: Arc::default(),
                secrets: Arc::new(Secrets::in_memory()),
                store: Store::in_memory(),
                local,
                computer: control(&desktop),
                launcher: launcher.clone(),
                pages,
            })
            .unwrap();
            Self { brain, engine, desktop, launcher, folder }
        }

        pub fn add_mailbox(&self, address: &str, mailbox: Arc<dyn EmailProvider>) -> EmailAccount {
            let account = self.brain.store.upsert_account(mailbox.kind(), address).unwrap();
            self.brain.mailboxes.lock().unwrap().insert(account.id.clone(), mailbox);
            account
        }
    }

    /// Espera un evento concreto y devuelve lo que `pick` saque de él.
    pub async fn wait_for<T>(
        events: &mut broadcast::Receiver<ServerEvent>,
        pick: impl Fn(&ServerEvent) -> Option<T>,
    ) -> T {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(found) = pick(&events.recv().await.unwrap()) {
                    return found;
                }
            }
        })
        .await
        .expect("el evento no ha llegado")
    }
}

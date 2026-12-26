//! Protocolo compartido entre el Nodo Cerebro y sus clientes.
//!
//! Todo lo que viaja por WebSocket, SSE o REST está definido aquí. El módulo
//! se compila igual en escritorio y en iOS; `src/lib/protocol.ts` es su espejo
//! en TypeScript.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// 2: los mensajes del chat admiten imágenes. 3: también archivos. 4: el modelo se
/// elige desde el chat (`models/choices`). 8: los textos y programas se editan
/// (`artifacts/{id}/text`).
pub const PROTOCOL_VERSION: u32 = 8;
pub const DEFAULT_PORT: u16 = 8787;

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

// --------------------------------------------------------------- Mensajes ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatMode {
    /// Contesta el modelo y, si hace falta actuar, sigue el agente. Es lo normal.
    Chat,
    /// El texto es un objetivo y va directo al motor recursivo.
    Agent,
}

/// Lo que un cliente pide al Nodo Cerebro.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Ping,
    /// Pide de nuevo el estado completo.
    Sync,
    SendChat {
        #[serde(default)]
        conversation_id: Option<String>,
        #[serde(default)]
        project_id: Option<String>,
        text: String,
        mode: ChatMode,
        #[serde(default)]
        screen: bool,
        /// JPEG o PNG en base64.
        #[serde(default)]
        images: Vec<String>,
        #[serde(default)]
        files: Vec<FileUpload>,
    },
    CancelRun {
        run_id: String,
    },
    AnswerIntervention {
        intervention_id: String,
        answer: InterventionAnswer,
    },
    ResolveAlert {
        alert_id: String,
        action: AlertAction,
        #[serde(default)]
        draft: Option<String>,
    },
    DeleteConversation {
        conversation_id: String,
    },
    /// Parada inmediata del control de ratón y teclado.
    StopComputer,
}

/// Lo que el Nodo Cerebro cuenta a todos los clientes conectados.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Pong,
    Snapshot { snapshot: Box<Snapshot> },
    ProjectUpserted { project: Project },
    ProjectDeleted { project_id: String },
    ConversationUpserted { conversation: Conversation },
    ConversationDeleted { conversation_id: String },
    MessageStarted { message: ChatMessage },
    TokenDelta { conversation_id: String, message_id: String, delta: String },
    MessageCompleted { message: ChatMessage },
    ArtifactStarted { artifact: Artifact },
    ArtifactDelta { artifact_id: String, delta: String },
    ArtifactCompleted { artifact: Artifact },
    AgentNodeUpdated { node: AgentNode },
    RunFinished { run_id: String, status: AgentStatus },
    InterventionRequested { intervention: Intervention },
    InterventionResolved { intervention_id: String },
    AlertUpserted { alert: ProactiveAlert },
    EngineStatus { status: EngineStatus },
    WatcherStatus { status: WatcherStatus },
    AccountsChanged { accounts: Vec<EmailAccount> },
    DownloadProgress { download: DownloadProgress },
    ComputerFrame { frame: ComputerFrame },
    Notice { level: NoticeLevel, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Error,
}

/// Estado completo que recibe un cliente al conectarse.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub protocol_version: u32,
    pub node_name: String,
    #[serde(default)]
    pub projects: Vec<Project>,
    pub conversations: Vec<Conversation>,
    pub nodes: Vec<AgentNode>,
    pub interventions: Vec<Intervention>,
    pub alerts: Vec<ProactiveAlert>,
    pub accounts: Vec<EmailAccount>,
    pub engine: EngineStatus,
    pub watcher: WatcherStatus,
    pub active_runs: Vec<String>,
}

// ------------------------------------------------------------------- Chat ---

/// Así empiezan los `run_id` de lo que contesta el modelo del iPhone o el iPad.
pub const DEVICE_RUN: &str = "device-";

pub fn is_device_run(run_id: Option<&str>) -> bool {
    run_id.is_some_and(|id| id.starts_with(DEVICE_RUN))
}

/// Un turno sin texto no lo admiten todas las API: se explica lo que hay.
pub fn text_or_note(text: &str, images: &[MessageImage], files: &[MessageFile]) -> String {
    if !text.trim().is_empty() || (images.is_empty() && files.is_empty()) {
        return text.into();
    }
    let mut parts: Vec<String> = files.iter().map(|file| format!("«{}»", file.name)).collect();
    match images.len() {
        0 => {}
        1 => parts.push("una imagen".into()),
        many => parts.push(format!("{many} imágenes")),
    }
    format!("[El usuario envía {} sin texto]", parts.join(", "))
}

pub fn title_from(text: &str) -> String {
    let line = text.lines().find(|line| !line.trim().is_empty()).unwrap_or("Conversación").trim();
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title.push('…');
    }
    title
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub goal: String,
    pub instructions: String,
    /// El modelo del chat general, que planifica, reparte y repasa. Sin él, el de Nova.
    #[serde(default)]
    pub coordinator: Option<ProjectModel>,
    /// El de los hilos y el de quien programa.
    #[serde(default)]
    pub agents: Option<ProjectModel>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Un modelo elegido para un proyecto. Lleva su nombre para poder decir cuál
/// falta si ya no está.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectModel {
    /// Como en el selector de modelos: `local:<ruta>` o `cloud:<proveedor>`.
    pub id: String,
    pub name: String,
    pub mmproj: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectNote {
    pub id: String,
    pub project_id: String,
    pub text: String,
    pub author: String,
    pub exposed: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Task {
    Queued,
    Started,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub task: Option<Task>,
    /// El chat general de un proyecto. Hay uno por proyecto.
    #[serde(default)]
    pub main: bool,
    pub id: String,
    pub title: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    User,
    Assistant,
}

/// Imagen adjunta a un mensaje. El contenido se pide aparte, en `images/{id}`,
/// para no repetirlo en cada evento.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageImage {
    pub id: String,
    pub width: u32,
    pub height: u32,
}

/// Archivo tal como lo envía un cliente.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileUpload {
    pub name: String,
    pub base64: String,
}

/// Archivo adjunto a un mensaje. Su contenido solo lo usa el Nodo Cerebro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageFile {
    pub id: String,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub conversation_id: String,
    pub role: Role,
    /// Los artefactos aparecen como `[[artifact:ID]]` dentro del texto.
    pub content: String,
    #[serde(default)]
    pub images: Vec<MessageImage>,
    #[serde(default)]
    pub files: Vec<MessageFile>,
    pub run_id: Option<String>,
    pub error: Option<String>,
    /// Velocidad al escribir la respuesta. Falta si el modelo no da el dato.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_second: Option<f32>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Code,
    Document,
    Html,
    Email,
    Diagram,
    /// `content` es una dirección `data:` ya preparada por Nova.
    Image,
    /// Archivo guardado en el Nodo Cerebro. `content` es su texto en Markdown.
    Word,
    Pdf,
    /// Archivo guardado en el Nodo Cerebro. `content` son sus celdas, en JSON.
    Sheet,
}

impl ArtifactKind {
    pub fn is_file(self) -> bool {
        matches!(self, Self::Word | Self::Pdf | Self::Sheet)
    }

    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "code" | "codigo" | "código" => Self::Code,
            "html" => Self::Html,
            "email" | "correo" => Self::Email,
            "diagram" | "diagrama" | "svg" | "esquema" => Self::Diagram,
            "image" | "imagen" | "picture" | "photo" | "foto" => Self::Image,
            _ => Self::Document,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    pub id: String,
    pub conversation_id: String,
    pub title: String,
    pub kind: ArtifactKind,
    pub language: Option<String>,
    pub content: String,
    /// Una página con sus estilos, programas e imágenes ya dentro, si los tiene en archivos aparte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// Dónde está en el Nodo Cerebro, si se enseña un archivo del disco.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// El archivo no lo ha escrito Nova: su texto es de otros.
    #[serde(default)]
    pub external: bool,
    /// Imagen que ha creado Nova: el `run_id` de la petición. Quien la hizo la guarda en su app Fotos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_in: Option<String>,
    /// Imágenes de la conversación de las que parte esta.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_sources: Vec<String>,
    /// Alguna de ellas, o una anterior, es una foto del usuario.
    #[serde(default)]
    pub from_photo: bool,
    pub updated_at: DateTime<Utc>,
}

/// Cómo estaba un texto o un Word antes de cambiarlo.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactVersion {
    pub id: i64,
    pub saved_at: DateTime<Utc>,
    /// Vacío si es un Word.
    pub content: String,
}

impl Artifact {
    /// Es la vista de un archivo, no algo escrito solo para el panel.
    pub fn on_disk(&self) -> bool {
        self.kind.is_file() || self.path.is_some()
    }
}

// ----------------------------------------------------------------- Agentes ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Running,
    WaitingUser,
    Succeeded,
    Failed,
    Cancelled,
}

impl AgentStatus {
    pub fn is_final(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

/// Un nodo del árbol recursivo: un objetivo y los pasos dados para cumplirlo.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentNode {
    pub id: String,
    pub run_id: String,
    pub parent_id: Option<String>,
    pub conversation_id: String,
    pub depth: u32,
    pub goal: String,
    pub status: AgentStatus,
    pub engine: String,
    pub steps: Vec<AgentStep>,
    pub result: Option<String>,
    /// Lo que hace ahora, si no es una herramienta.
    #[serde(default)]
    pub activity: Option<AgentActivity>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentActivity {
    pub text: String,
    pub since: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentStep {
    pub thought: String,
    pub tool: String,
    /// Argumentos en una línea, listos para mostrar.
    pub input: String,
    /// Salida recortada. `None` mientras la herramienta sigue en marcha.
    pub output: Option<String>,
    pub ok: Option<bool>,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterventionKind {
    /// El agente tiene una duda y espera texto.
    Question,
    /// El agente quiere hacer algo delicado y espera un sí o un no.
    Approval,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Intervention {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub conversation_id: String,
    pub kind: InterventionKind,
    pub question: String,
    /// Comando, correo o acción exacta que se va a ejecutar.
    pub detail: Option<String>,
    pub options: Vec<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InterventionAnswer {
    Approve,
    Reject {
        #[serde(default)]
        reason: Option<String>,
    },
    Text {
        text: String,
    },
}

// --------------------------------------------------------------- Proactivo ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailProviderKind {
    Gmail,
    Outlook,
}

impl EmailProviderKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gmail => "gmail",
            Self::Outlook => "outlook",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailAccount {
    pub id: String,
    pub provider: EmailProviderKind,
    pub email: String,
    pub last_sync: Option<DateTime<Utc>>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    Unanswered,
    Critical,
    Delivery,
    Promotion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertStatus {
    Pending,
    Sending,
    Sent,
    Drafted,
    Ignored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertAction {
    /// Envía el borrador tal cual (o con el texto editado).
    ApproveAndSend,
    /// Guarda el borrador en el buzón sin enviarlo.
    SaveDraft,
    Ignore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProactiveAlert {
    pub id: String,
    pub kind: AlertKind,
    pub status: AlertStatus,
    pub title: String,
    pub summary: String,
    pub account_id: String,
    pub account_email: String,
    pub from: String,
    pub reply_to: String,
    pub subject: String,
    pub message_id: String,
    pub thread_id: String,
    pub draft: Option<String>,
    pub error: Option<String>,
    pub received_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

// ------------------------------------------------------------------ Estado ---

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineState {
    /// No hay modelo local ni API configurada.
    #[default]
    Unconfigured,
    /// Configurado, sin ocupar memoria.
    Idle,
    Loading,
    Ready,
    Generating,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenStatus {
    pub mode: ComputerMode,
    pub how: ScreenHow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenHow {
    Vision,
    Elements,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerMode {
    Off,
    DryRun,
    Live,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EngineStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<ScreenStatus>,
    pub state: EngineState,
    pub engine: String,
    pub vision: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Puede rediseñar fotos aunque el modelo del chat no las vea.
    pub can_redesign: Option<bool>,
    pub detail: Option<String>,
    /// Por qué el modelo no va en la gráfica, si es que no va.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_notice: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WatcherStatus {
    pub enabled: bool,
    pub running: bool,
    pub last_run: Option<DateTime<Utc>>,
    pub pending_triage: u32,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub id: String,
    pub file: String,
    pub received: u64,
    pub total: Option<u64>,
    pub done: bool,
    pub error: Option<String>,
}

/// Última captura vista por el agente, reducida para los clientes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComputerFrame {
    pub run_id: String,
    pub jpeg_base64: String,
    /// Punto de la acción en la rejilla 0–1000, si la hubo.
    pub mark: Option<(i32, i32)>,
    pub action: String,
    pub dry_run: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_messages_use_the_shape_the_frontend_sends() {
        let message: ClientMessage =
            serde_json::from_str(r#"{"type":"send_chat","text":"hola","mode":"agent"}"#).unwrap();
        assert!(matches!(
            message,
            ClientMessage::SendChat { conversation_id: None, mode: ChatMode::Agent, screen: false, images, .. } if images.is_empty()
        ));
        let answer: ClientMessage =
            serde_json::from_str(r#"{"type":"answer_intervention","intervention_id":"x","answer":{"kind":"reject"}}"#)
                .unwrap();
        assert!(matches!(
            answer,
            ClientMessage::AnswerIntervention { answer: InterventionAnswer::Reject { reason: None }, .. }
        ));
    }

    #[test]
    fn screen_is_optional_in_protocol_six() {
        let old: EngineStatus = serde_json::from_str(r#"{"state":"ready","engine":"local","vision":false}"#).unwrap();
        assert!(old.screen.is_none());
        assert!(serde_json::to_value(old).unwrap().get("screen").is_none());
        let message: ClientMessage =
            serde_json::from_str(r#"{"type":"send_chat","mode":"chat","text":"Mira","screen":true}"#).unwrap();
        assert!(matches!(message, ClientMessage::SendChat { screen: true, mode: ChatMode::Chat, .. }));
        let status = ScreenStatus { mode: ComputerMode::DryRun, how: ScreenHow::Elements };
        assert_eq!(serde_json::to_value(status).unwrap(), serde_json::json!({"mode":"dry_run","how":"elements"}));
    }

    #[test]
    fn events_are_tagged() {
        let json =
            serde_json::to_value(ServerEvent::RunFinished { run_id: "r".into(), status: AgentStatus::Succeeded })
                .unwrap();
        assert_eq!(json["type"], "run_finished");
        assert_eq!(json["status"], "succeeded");
    }
}

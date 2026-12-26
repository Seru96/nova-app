/** Espejo de `src-tauri/src/protocol.rs` y `settings.rs`. */

export type ChatMode = "chat" | "agent";
export type Role = "system" | "user" | "assistant";
export type ArtifactKind = "code" | "document" | "html" | "email" | "diagram" | "image" | "word" | "pdf" | "sheet";
export type AgentStatus = "running" | "waiting_user" | "succeeded" | "failed" | "cancelled";
export type AlertKind = "unanswered" | "critical" | "delivery" | "promotion";
export type AlertStatus = "pending" | "sending" | "sent" | "drafted" | "ignored";
export type AlertAction = "approve_and_send" | "save_draft" | "ignore";
export type EmailProvider = "gmail" | "outlook";
export type EngineState = "unconfigured" | "idle" | "loading" | "ready" | "generating" | "error";

export interface Project {
  id: string;
  name: string;
  goal: string;
  instructions: string;
  /** El modelo del chat general. Sin él, el de Nova. */
  coordinator?: ProjectModel | null;
  /** El de los hilos y el de quien programa. */
  agents?: ProjectModel | null;
  created_at: string;
  updated_at: string;
}

export interface ProjectModel {
  id: string;
  name: string;
}

/** Una app que hace Nova en un proyecto. */
export interface ProjectApp {
  name: string;
  folder: string;
  tests: number;
  tasks: { title: string; state: "pending" | "done" | "blocked" }[];
}

/** Una guía que Nova lee cuando le hace falta. */
export type Permission = "allow" | "ask" | "block";

export interface ConnectorTool {
  name: string;
  title: string;
  description: string;
  kind: "read" | "write" | "danger";
  permission: Permission;
}

/** Un servicio de internet que Nova puede usar. */
export interface Connector {
  id: string;
  name: string;
  about: string;
  url: string;
  custom: boolean;
  connected: boolean;
  account: string;
  problem: string;
  /** El inicio de sesión en marcha. */
  waiting: { code: string | null; url: string } | null;
  /** Basta con iniciar sesión, sin claves ni registros. */
  ready: boolean;
  register: string | null;
  client_id: string;
  redirect: string | null;
  tools: ConnectorTool[];
}

export interface ConnectorCredentials {
  key?: string;
  client_id?: string;
  client_secret?: string;
}

export interface Skill {
  name: string;
  description: string;
  content: string;
  /** Las demás vienen con Nova. */
  mine: boolean;
}

export interface ProjectNote {
  id: string;
  project_id: string;
  text: string;
  author: "user" | "nova";
  exposed: boolean;
  created_at: string;
}

export interface ProjectDetail {
  project: Project;
  main: Conversation;
  notes: ProjectNote[];
  files: MessageFile[];
  /** No lo mandan los ordenadores con una versión anterior. */
  apps?: ProjectApp[];
}

export interface Conversation {
  project_id?: string | null;
  task?: "queued" | "started" | null;
  /** El chat general de un proyecto. */
  main?: boolean;
  id: string;
  title: string;
  updated_at: string;
  /** Guardada en este iPhone o iPad y aún sin pasar al ordenador. */
  on_device?: boolean;
}

/** El contenido se pide aparte con `api.image`. */
export interface MessageImage {
  id: string;
  width: number;
  height: number;
}

export interface MessageFile {
  id: string;
  name: string;
  size: number;
}

export interface FileUpload {
  name: string;
  base64: string;
}

export interface ChatMessage {
  id: string;
  conversation_id: string;
  role: Role;
  /** Los artefactos aparecen como `[[artifact:ID]]`. */
  content: string;
  /** Falta en los mensajes de un Nodo Cerebro sin actualizar. */
  images?: MessageImage[];
  files?: MessageFile[];
  run_id: string | null;
  error: string | null;
  /** Falta si el modelo no da el dato o si el Nodo Cerebro no está actualizado. */
  tokens_per_second?: number;
  created_at: string;
}

export interface Artifact {
  id: string;
  conversation_id: string;
  title: string;
  kind: ArtifactKind;
  language: string | null;
  content: string;
  /** La página con sus estilos, programas e imágenes dentro, si estaban en archivos aparte. */
  preview?: string;
  /** Dónde está en el Nodo Cerebro, si es un archivo del disco. */
  path?: string;
  /** Imagen creada por Nova: la petición de la que sale. */
  created_in?: string;
  image_sources?: string[];
  /** Parte de una foto del usuario. */
  from_photo?: boolean;
  updated_at: string;
}

/** Cómo estaba un texto o un Word antes de cambiarlo. */
export interface ArtifactVersion {
  id: number;
  saved_at: string;
  /** Vacío si es un Word. */
  content: string;
}

export interface AgentStep {
  thought: string;
  tool: string;
  input: string;
  output: string | null;
  ok: boolean | null;
  at: string;
}

export interface AgentNode {
  id: string;
  run_id: string;
  parent_id: string | null;
  conversation_id: string;
  depth: number;
  goal: string;
  status: AgentStatus;
  engine: string;
  steps: AgentStep[];
  result: string | null;
  /** Lo que hace ahora, si no es una herramienta. */
  activity?: { text: string; since: string } | null;
  started_at: string;
  finished_at: string | null;
}

export interface Intervention {
  id: string;
  run_id: string;
  node_id: string;
  conversation_id: string;
  kind: "question" | "approval";
  question: string;
  detail: string | null;
  options: string[];
  created_at: string;
}

export type InterventionAnswer =
  | { kind: "approve" }
  | { kind: "reject"; reason?: string }
  | { kind: "text"; text: string };

export interface EmailAccount {
  id: string;
  provider: EmailProvider;
  email: string;
  last_sync: string | null;
  error: string | null;
}

export interface ProactiveAlert {
  id: string;
  kind: AlertKind;
  status: AlertStatus;
  title: string;
  summary: string;
  account_id: string;
  account_email: string;
  from: string;
  reply_to: string;
  subject: string;
  message_id: string;
  thread_id: string;
  draft: string | null;
  error: string | null;
  received_at: string;
  created_at: string;
}

export interface ScreenStatus {
  mode: "off" | "dry_run" | "live";
  how: "vision" | "elements" | "none";
}

export interface EngineStatus {
  screen?: ScreenStatus;
  can_redesign?: boolean;
  state: EngineState;
  engine: string;
  vision: boolean;
  detail: string | null;
  /** Por qué el modelo no va en la gráfica, si es que no va. */
  cpu_notice?: string;
}

export interface WatcherStatus {
  enabled: boolean;
  running: boolean;
  last_run: string | null;
  pending_triage: number;
  error: string | null;
}

export interface DownloadProgress {
  id: string;
  file: string;
  received: number;
  total: number | null;
  done: boolean;
  error: string | null;
}

export interface ComputerFrame {
  run_id: string;
  jpeg_base64: string;
  mark: [number, number] | null;
  action: string;
  dry_run: boolean;
}

export interface Snapshot {
  protocol_version: number;
  node_name: string;
  projects?: Project[];
  conversations: Conversation[];
  nodes: AgentNode[];
  interventions: Intervention[];
  alerts: ProactiveAlert[];
  accounts: EmailAccount[];
  engine: EngineStatus;
  watcher: WatcherStatus;
  active_runs: string[];
}

export type NoticeLevel = "info" | "error";

export type ServerEvent =
  | { type: "pong" }
  | { type: "snapshot"; snapshot: Snapshot }
  | { type: "project_upserted"; project: Project }
  | { type: "project_deleted"; project_id: string }
  | { type: "conversation_upserted"; conversation: Conversation }
  | { type: "conversation_deleted"; conversation_id: string }
  | { type: "message_started"; message: ChatMessage }
  | { type: "token_delta"; conversation_id: string; message_id: string; delta: string }
  | { type: "message_completed"; message: ChatMessage }
  | { type: "artifact_started"; artifact: Artifact }
  | { type: "artifact_delta"; artifact_id: string; delta: string }
  | { type: "artifact_completed"; artifact: Artifact }
  | { type: "agent_node_updated"; node: AgentNode }
  | { type: "run_finished"; run_id: string; status: AgentStatus }
  | { type: "intervention_requested"; intervention: Intervention }
  | { type: "intervention_resolved"; intervention_id: string }
  | { type: "alert_upserted"; alert: ProactiveAlert }
  | { type: "engine_status"; status: EngineStatus }
  | { type: "watcher_status"; status: WatcherStatus }
  | { type: "accounts_changed"; accounts: EmailAccount[] }
  | { type: "download_progress"; download: DownloadProgress }
  | { type: "computer_frame"; frame: ComputerFrame }
  | { type: "notice"; level: NoticeLevel; message: string };

export type ClientMessage =
  | { type: "sync" }
  | { type: "send_chat"; screen?: boolean; project_id?: string | null; conversation_id?: string; text: string; mode: ChatMode; images?: string[]; files?: FileUpload[] }
  | { type: "cancel_run"; run_id: string }
  | { type: "answer_intervention"; intervention_id: string; answer: InterventionAnswer }
  | { type: "resolve_alert"; alert_id: string; action: AlertAction; draft?: string }
  | { type: "delete_conversation"; conversation_id: string }
  | { type: "stop_computer" };

export type ConnectionMode = "local" | "remote";

export interface Computer {
  id: string;
  name: string;
  url: string;
}

export interface ComputerProfile {
  mode: ConnectionMode;
  selected: string | null;
  computers: Computer[];
}

export type ConnectionState = { computer?: string | null } & (
  | { state: "disconnected" }
  | { state: "connecting" }
  | { state: "connected"; mode: ConnectionMode; url: string }
  | { state: "reconnecting"; error: string }
  | { state: "rejected" });

export interface AppInfo {
  platform: string;
  can_host: boolean;
  remote_url: string | null;
  version: string;
}

/** Quién contesta en el iPhone o el iPad. */
export type AnswerMode = "computer" | "device" | "auto";

/** `local` es un modelo GGUF guardado en el propio dispositivo. */
export type DeviceEngine = "apple" | "chatgpt" | "claude" | "gemini" | "openai" | "local";
export type KeyProvider = Exclude<DeviceEngine, "apple" | "chatgpt" | "local">;

export interface LocalModel {
  id: string;
  name: string;
  size_bytes: number;
  room: "fits" | "tight" | "too_big" | null;
  /** Tokens de conversación con los que se cargaría. */
  context: number;
  /** Por qué no se puede usar. */
  problem: string | null;
  /** Lo que hay que saber antes de usarlo. */
  warning: string | null;
  /** Está en la nube, sin descargar aquí. */
  away: boolean;
  /** Lo descargó Nova y se puede borrar desde aquí. */
  own: boolean;
}

export interface LocalModels {
  /** Memoria que Nova puede ocupar ahora, en bytes. */
  room: number;
  sources: { id: string; name: string; file: boolean; problem: string | null; models: LocalModel[] }[];
  /** Descargas en marcha (`active`) o a medias. */
  pending: { id: string; name: string; size_bytes: number; received: number; active: boolean }[];
  /** Modelos ligeros para empezar que aún no tiene. */
  light: { repo: string; variant: string; name: string; description: string; size_bytes: number }[];
}

export interface DeviceCloudState {
  engine: DeviceEngine;
  models: Record<Exclude<DeviceEngine, "apple">, string>;
  configured: Exclude<DeviceEngine, "apple" | "local">[];
  apple: DeviceState["status"];
  local?: LocalModels | null;
  account: { email: string | null; enabled: boolean; paused: boolean; models: { slug: string; display_name: string }[] };
}

/** El modelo de imágenes del iPhone o el iPad. */
export interface DeviceImages {
  installed: boolean;
  downloading: boolean;
  size_bytes: number;
  saved_bytes: number;
  warning: string | null;
}

export interface DeviceState {
  cloud?: DeviceCloudState;
  images?: DeviceImages | null;
  mode: AnswerMode;
  status: {
    /** «iPhone» o «iPad». */
    device: string;
    available: boolean;
    /** Por qué no se puede usar. */
    detail: string | null;
    model: string;
    context_size: number;
  };
  conversations: Conversation[];
}

export interface PairingInfo {
  token: string;
  urls: string[];
  tailscale: boolean;
  autostart: boolean;
}

export type PairingStatus = "waiting" | "used" | "expired";

export interface QrImage {
  size: number;
  /** Trazado SVG de los cuadros negros. */
  path: string;
}

// ---------------------------------------------------------------- Ajustes ---

export interface SharedFolder {
  path: string;
  /** Puede cambiar lo que hay dentro sin preguntar cada vez. */
  write: boolean;
}

export interface McpServer {
  name: string;
  command: string;
  args: string[];
  enabled: boolean;
  trusted: boolean;
}

export interface ImageSettings {
  source: "auto" | "local" | "openai" | "gemini";
  openai_model: string;
  gemini_model: string;
  cloud_without_asking: boolean;
}

export interface ImageStatus {
  local: { supported: boolean; installed: boolean; downloading: boolean; size_mb: number };
  ready: Exclude<ImageSettings["source"], "auto"> | null;
  problem: string | null;
}

export interface Settings {
  images?: ImageSettings;
  node_name: string;
  engine: {
    policy: "local" | "hybrid" | "cloud";
    local_policy: Settings["engine"]["policy"];
    custom_models: { path: string; mmproj: string }[];
    /** Falta en ordenadores con una versión anterior. */
    model_folders?: string[];
    model_path: string;
    mmproj_path: string;
    embedding_model_path: string;
    context_size: number;
    gpu_layers: number;
    idle_unload_secs: number;
    cloud_provider: "claude" | "openai" | "gemini";
    claude_model: string;
    openai_model: string;
    openai_base_url: string;
    gemini_model: string;
  };
  agent: {
    max_depth: number;
    max_steps: number;
    workspace: string;
    folders: SharedFolder[];
    shell_timeout_secs: number;
    approve_all_commands: boolean;
    auto_mode: boolean;
    mcp_servers: McpServer[];
  };
  computer: {
    mode: ScreenStatus["mode"];
    cloud_allowed?: KeyProvider[];
    shortcut?: boolean;
    overlay: boolean;
    max_actions: number;
    hide_password_managers: boolean;
  };
  watcher: {
    enabled: boolean;
    interval_minutes: number;
    unanswered_hours: number;
    interests: string[];
    vip_senders: string[];
    rules: string[];
    allow_cloud_email: boolean;
    gmail_client_id: string;
    outlook_client_id: string;
    outlook_tenant: string;
  };
  bridge: {
    telegram_enabled: boolean;
    telegram_chat_id: number | null;
    ntfy_enabled: boolean;
    ntfy_url: string;
    ntfy_topic: string;
  };
  server: { port: number; expose_tailscale: boolean; expose_lan: boolean };
}

export type SecretName =
  | "claude_api_key"
  | "openai_api_key"
  | "gemini_api_key"
  | "google_client_secret"
  | "telegram_bot_token"
  | "ntfy_token";

export interface SettingsReply {
  settings: Settings;
  secrets: Record<SecretName, boolean>;
  workspace: string;
  platform: string;
  public_url: string | null;
  local_engine: boolean;
}

export interface ModelChoice {
  id: string;
  name: string;
  place: "local" | "cloud";
  provider: string | null;
  active: boolean;
}

/** Carpeta del usuario donde Nova busca modelos. */
export interface ModelFolder {
  path: string;
  models: {
    name: string;
    path: string;
    /** Su archivo de visión, o vacío. */
    mmproj: string;
    size_bytes: number;
    /** Por qué no se puede usar. */
    problem: string | null;
  }[];
  problem: string | null;
}

export interface ModelInfo {
  id: string;
  name: string;
  description: string;
  memory_gb: number;
  size_mb: number;
  installed: boolean;
  active: boolean;
  downloading: boolean;
  /** Ve imágenes en esta versión de Nova. */
  vision: boolean;
  /** Lo que ocupan ahora sus archivos, también a medio descargar. */
  disk_bytes: number;
  removable: boolean;
}

/** Entero en la gráfica, repartido con la RAM o solo con el procesador. */
export type ModelFit = "gpu" | "shared" | "cpu" | "too_big";
export type ModelSort = "trending" | "downloads" | "newest";

/** Cuántos parámetros puede tener el modelo. */
export interface ModelRange {
  min?: number;
  max?: number;
}

export interface Hardware {
  gpu_total: number;
  gpu_free: number;
  ram_total: number;
  disk_free: number;
  unified: boolean;
}

export interface FoundModel {
  repo: string;
  name: string;
  author: string;
  parameters: number | null;
  context_length: number | null;
  mixture: boolean;
  vision: boolean;
  downloads: number;
  likes: number;
  created_at: string | null;
  fit: ModelFit | null;
}

export interface ModelSearch {
  hardware: Hardware;
  results: FoundModel[];
  unsupported: number;
  too_big: number;
}

export interface ModelVariant {
  id: string;
  name: string;
  size_bytes: number;
  /** Se lee del SSD según hace falta, sin ocupar memoria. */
  on_disk_bytes: number;
  fit: ModelFit;
  no_space: boolean;
  recommended: boolean;
}

export interface ModelDetails {
  repo: string;
  name: string;
  vision: boolean;
  mixture: boolean;
  context_length: number | null;
  hardware: Hardware;
  problem: string | null;
  /** Por qué se descargaría sin visión, si el modelo la ofrece. */
  vision_problem: string | null;
  variants: ModelVariant[];
}

export interface Memory {
  id: number;
  text: string;
  created_at: string;
}

export interface ConversationDetail {
  conversation: Conversation;
  messages: ChatMessage[];
  artifacts: Artifact[];
  nodes: AgentNode[];
}

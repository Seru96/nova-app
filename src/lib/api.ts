import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import type { DocumentFormat } from "./documents";
import type {
  AnswerMode,
  Artifact,
  ArtifactVersion,
  AppInfo,
  ChatMessage,
  ClientMessage,
  ConnectionState,
  ComputerProfile,
  Conversation,
  ConversationDetail,
  DeviceState,
  DeviceEngine,
  KeyProvider,
  DeviceCloudState,
  EmailProvider,
  ImageStatus,
  Memory,
  ModelChoice,
  ModelFolder,
  ModelDetails,
  ModelInfo,
  ModelRange,
  ModelSearch,
  ModelSort,
  PairingInfo,
  PairingStatus,
  QrImage,
  Project,
  ProjectDetail,
  Skill,
  Connector,
  ConnectorCredentials,
  Permission,
  FileUpload,
  SecretName,
  Settings,
  SettingsReply,
} from "./protocol";

/** Petición al Nodo Cerebro. La red y el token viven en Rust. */
function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  return invoke<T>("brain_request", { method, path, body: body ?? null });
}

export const api = {
  readDocument: (id: string, format?: "docx") => invoke<ArrayBuffer>("read_document", { id, format }),
  screenShortcutError: () => invoke<string | null>("screen_shortcut_error"),
  setEditing: (editing: boolean) => invoke<void>("set_editing", { editing }),
  updateWord: (id: string, base: string, base64: string, copy: boolean) =>
    request<Artifact>("PUT", `artifacts/${id}/file`, { base, base64, copy }),
  /** `base` es el `updated_at` de lo que se abrió. Con `replace`, se guarda aunque haya cambiado. */
  updateText: (id: string, base: string, content: string, replace: boolean) =>
    request<Artifact>("PUT", `artifacts/${id}/text`, { base, content, replace }),
  versions: (id: string) => request<ArtifactVersion[]>("GET", `artifacts/${id}/versions`),
  /** Solo documentos: un texto se recupera en su editor. */
  restoreVersion: (id: string, version: number) => request<Artifact>("POST", `artifacts/${id}/versions/${version}`),
  // Este dispositivo
  appInfo: () => invoke<AppInfo>("app_info"),
  connectionState: () => invoke<ConnectionState>("connection_state"),
  connectLocal: () => invoke<void>("connect_local"),
  computers: () => invoke<ComputerProfile>("computers"),
  addComputer: (url: string, token: string, id?: string) => invoke<void>("add_computer", { url, token, id: id ?? null }),
  chooseComputer: (id: string) => invoke<void>("choose_computer", { id }),
  removeComputer: (id: string) => invoke<void>("remove_computer", { id }),
  probeComputers: () => invoke<Record<string, boolean>>("probe_computers"),
  wake: () => invoke<void>("wake_connection"),
  takeLink: () => invoke<string | null>("take_link"),
  pairingInfo: () => invoke<PairingInfo>("pairing_info"),
  startPairing: () => invoke<QrImage>("start_pairing"),
  pairingStatus: () => invoke<PairingStatus>("pairing_status"),
  stopPairing: () => invoke<void>("stop_pairing"),
  /** `false` si se cierra la cámara sin escanear. */
  scanComputer: () => invoke<boolean>("scan_computer"),
  pairComputer: (link: string) => invoke<void>("pair_computer", { link }),
  rotateToken: () => invoke<void>("rotate_token"),
  setAutostart: (enabled: boolean) => invoke<void>("set_autostart", { enabled }),
  /** `null` vuelve a seguir al sistema. */
  setTheme: (theme: "light" | "dark" | null) => invoke<void>("set_theme", { theme }),
  openExternal: (url: string) => invoke<void>("open_external", { url }),
  /** Dirección aislada en la que ver una página generada. */
  previewPage: async (html: string) => convertFileSrc(await invoke<string>("preview_page", { html }), "artifact"),
  /** Cierra Nova y la vuelve a abrir. Solo en el ordenador. */
  reopenApp: () => invoke<void>("reopen_app"),
  /** Selector del sistema. Solo existe en el propio Nodo Cerebro. */
  pickPaths: (folders: boolean) => invoke<string[]>("pick_paths", { folders }),
  pickModel: () => invoke<string[]>("pick_paths", { folders: false, models: true }),
  /** Devuelve el nombre con el que se ha guardado. */
  saveArtifact: (name: string, content: string) => invoke<string>("save_artifact", { name, content }),
  /** Igual, con un documento del Nodo Cerebro. Con `format`, lo convierte antes. */
  saveDocument: (id: string, name: string, format?: DocumentFormat) =>
    invoke<string>("save_document", { id, name, format: format ?? null }),

  /** Añade una imagen a la app Fotos de este Mac, iPhone o iPad. */
  savePhoto: (id: string, name: string) => invoke<void>("save_photo", { id, name }),

  // Modelo de este iPhone o iPad
  deviceCloudState: () => invoke<DeviceCloudState>("device_cloud_state"),
  deviceSetKey: (provider: KeyProvider, key: string) => invoke<void>("device_cloud_set_key", { provider, key }),
  deviceSetModel: (engine: DeviceEngine, model: string) => invoke<void>("device_cloud_set_model", { engine, model }),
  deviceChoose: (engine: DeviceEngine) => invoke<void>("device_cloud_choose", { engine }),
  /** Abre Archivos. Devuelve el modelo, si se ha elegido un archivo que Nova puede usar. */
  deviceLocalPick: (folder: boolean) => invoke<string | null>("device_local_pick", { folder }),
  deviceLocalRemove: (id: string) => invoke<void>("device_local_remove", { id }),
  deviceLocalDownload: (id: string) => invoke<void>("device_local_download", { id }),
  deviceImagesInstall: () => invoke<void>("device_images_install"),
  deviceImagesPause: () => invoke<void>("device_images_pause"),
  deviceImagesDelete: () => invoke<void>("device_images_delete"),
  deviceSearchModels: (text: string, sort: ModelSort, range: ModelRange) =>
    invoke<ModelSearch>("device_models_search", { text, sort, range }),
  deviceModelDetails: (repo: string) => invoke<ModelDetails>("device_models_details", { repo }),
  deviceInstallModel: (repo: string, variant: string) => invoke<void>("device_models_install", { repo, variant }),
  deviceResumeModel: (id: string) => invoke<void>("device_models_resume", { id }),
  devicePauseModel: (id: string) => invoke<void>("device_models_pause", { id }),
  deviceDeleteModel: (id: string) => invoke<void>("device_models_delete", { id }),
  chatgptLogin: () => invoke<void>("chatgpt_login"),
  chatgptCancelLogin: () => invoke<void>("chatgpt_cancel_login"),
  chatgptLogout: () => invoke<void>("chatgpt_logout"),
  chatgptModels: () => invoke<DeviceCloudState["account"]["models"]>("chatgpt_models"),
  deviceState: () => invoke<DeviceState>("device_state"),
  setAnswerMode: (mode: AnswerMode) => invoke<void>("set_answer_mode", { mode }),
  /** `seed` es la conversación del ordenador que se sigue aquí. */
  deviceSend: (text: string, conversationId: string | null, seed: { conversation: Conversation; messages: ChatMessage[] } | null) =>
    invoke<string>("device_send", { text, conversationId, seed }),
  deviceConversation: (id: string) => invoke<ConversationDetail>("device_conversation", { id }),
  deviceCancel: () => invoke<void>("device_cancel"),
  deviceDelete: (id: string) => invoke<void>("device_delete", { id }),
  /** Pasa al ordenador lo hablado aquí. Sin `id`, todo lo que no sea privado. */
  deviceSync: (id?: string) => invoke<void>("device_sync", { id: id ?? null }),

  projects: () => request<Project[]>("GET", "projects"),
  project: (id: string) => request<ProjectDetail>("GET", `projects/${id}`),
  createProject: (name: string, goal: string) => request<Project>("POST", "projects", { name, goal }),
  /** Los modelos van por su id. Vacío es el de Nova. */
  updateProject: (id: string, changes: Partial<Record<"name" | "goal" | "instructions" | "coordinator" | "agents", string>>) =>
    request<Project>("PUT", `projects/${id}`, changes),
  deleteProject: (id: string, chats: boolean) =>
    request("DELETE", `projects/${id}${chats ? "?conversations=true" : ""}`),
  projectQueue: (id: string, action: "resume" | "stop") => request("POST", `projects/${id}/${action}`),
  addNote: (id: string, text: string) => request<Project>("POST", `projects/${id}/notes`, { text }),
  addProjectFile: (id: string, file: FileUpload) => request<Project>("POST", `projects/${id}/files`, file),
  removeItem: (id: string, kind: "notes" | "files", item: string) =>
    request<Project>("DELETE", `projects/${id}/${kind}/${item}`),
  moveConversation: (id: string, project_id: string | null) =>
    request<Conversation>("PUT", `conversations/${id}/project`, { project_id }),

  // Nodo Cerebro
  send: (message: ClientMessage) => invoke<void>("brain_send", { message }),
  conversation: (id: string) => request<ConversationDetail>("GET", `conversations/${id}`),
  sendChat: (message: Extract<ClientMessage, { type: "send_chat" }>) =>
    request<{ conversation_id: string; run_id?: string | null }>("POST", "messages", message),
  image: (id: string) => request<{ jpeg_base64: string }>("GET", `images/${id}`),
  post: (message: ClientMessage) => request<void>("POST", "messages", message),
  openDocument: (id: string) => request<void>("POST", `artifacts/${id}/open`),
  settings: () => request<SettingsReply>("GET", "settings"),
  saveSettings: (settings: Settings) => request<SettingsReply>("PUT", "settings", settings),
  saveSecret: (name: SecretName, value: string) => request<void>("PUT", `secrets/${name}`, { value }),
  connectAccount: (provider: EmailProvider) => request<void>("POST", `accounts/${provider}/connect`),
  deleteAccount: (id: string) => request<void>("DELETE", `accounts/${id}`),
  skills: () => request<Skill[]>("GET", "skills"),
  saveSkill: ({ name, description, content }: Skill) => request<Skill>("PUT", `skills/${name}`, { description, content }),
  deleteSkill: (name: string) => request<void>("DELETE", `skills/${name}`),
  connectors: () => request<Connector[]>("GET", "connectors"),
  addConnector: (name: string, url: string) => request<{ id: string }>("POST", "connectors", { name, url }),
  connectConnector: (id: string, credentials: ConnectorCredentials) => request<Connector[]>("POST", `connectors/${id}/connect`, credentials),
  cancelConnector: (id: string) => request<void>("DELETE", `connectors/${id}/connect`),
  removeConnector: (id: string) => request<void>("DELETE", `connectors/${id}`),
  setPermission: (id: string, tools: string[], permission: Permission) =>
    request<void>("PUT", `connectors/${id}/permissions`, { tools, permission }),
  /** Los que están apagados en un proyecto. */
  connectorsOff: (project: string) => request<string[]>("GET", `connectors/off/${project}`),
  setConnectorsOff: (project: string, off: string[]) => request<void>("PUT", `connectors/off/${project}`, off),
  modelChoices: () => request<ModelChoice[]>("GET", "models/choices"),
  chooseModel: (id: string) => request<ModelChoice[]>("POST", "models/choices", { id }),
  images: () => request<ImageStatus>("GET", "images"),
  installImages: () => request<void>("POST", "images/local"),
  pauseImages: () => request<void>("DELETE", "images/local"),
  deleteImages: () => request<void>("DELETE", "images/local/files"),
  models: () => request<ModelInfo[]>("GET", "models"),
  searchModels: (text: string, sort: ModelSort, range: ModelRange) => {
    const query = new URLSearchParams({ text, sort });
    for (const [name, value] of Object.entries(range)) query.set(name, String(value));
    return request<ModelSearch>("GET", `models/search?${query}`);
  },
  modelDetails: (repo: string) => request<ModelDetails>("GET", `models/details?${new URLSearchParams({ repo })}`),
  installFoundModel: (repo: string, variant: string) => request<{ id: string }>("POST", "models", { repo, variant }),
  installModel: (id: string) => request<void>("POST", `models/${id}`),
  /** Quita de la lista un modelo de otra carpeta, sin borrar su archivo. */
  modelFolders: () => request<ModelFolder[]>("GET", "models/folders"),
  addModelFolder: (path: string) => request<void>("POST", "models/folders", { path }),
  removeModelFolder: (path: string) => request<void>("POST", "models/folders/remove", { path }),
  addModelFile: (path: string) => request<void>("POST", "models/file", { path }),
  forgetModel: (path: string) => request<void>("POST", "models/forget", { path }),
  deleteModel: (id: string) => request<void>("DELETE", `models/${id}/files`),
  cancelModel: (id: string) => request<void>("DELETE", `models/${id}`),
  memories: () => request<Memory[]>("GET", "memories"),
  addMemory: (text: string) => request<void>("POST", "memories", { text }),
  deleteMemory: (id: number) => request<void>("DELETE", `memories/${id}`),
  pairTelegram: () => request<{ bot: string; code: string; url: string }>("POST", "telegram/pair"),
  testNotifications: () => request<void>("POST", "notifications/test"),
  runWatcher: () => request<void>("POST", "watcher/run"),
  previewScreen: () => request<{ jpeg_base64: string }>("POST", "computer/preview"),
};

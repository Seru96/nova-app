import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";
import { api } from "./lib/api";
import type {
  AlertAction,
  AnswerMode,
  AppInfo,
  ChatMode,
  ConnectionState,
  ComputerProfile,
  DeviceState,
  FileUpload,
  InterventionAnswer,
  NoticeLevel,
  ServerEvent,
} from "./lib/protocol";
import { answerer, isDeviceRun, neverSent, onlyDevice } from "./lib/device";
import { askedHere, hasPhotos, keepPhoto, settlePhotos, settleRun } from "./lib/photos";
import { viewerOf } from "./lib/preview";
import { type BrainState, byDate, byId, emptyBrain, reduce } from "./lib/state";

export type View = "chat" | "proactive" | "settings";

export interface Toast {
  id: number;
  level: NoticeLevel;
  message: string;
}

export function mayEdit(protocol: number, deviceOnly: boolean) {
  return protocol >= 5 && !deviceOnly;
}

interface Store {
  leaveEditor: null | ((next: () => void) => void);
  navigate: (next: () => void) => void;
  profile: ComputerProfile | null;
  refreshComputers: () => Promise<void>;
  info: AppInfo | null;
  connection: ConnectionState | null;
  /** Recuperando la conexión guardada, al abrir la app. */
  resuming: boolean;
  /** Modelo propio del iPhone o el iPad. En el escritorio no hay. */
  device: DeviceState | null;
  brain: BrainState;
  view: View;
  conversationId: string | null;
  artifactId: string | null;
  highlightedAlert: string | null;
  /** Ajustes debe abrirse en el buscador de modelos. */
  findingModels: boolean;
  toasts: Toast[];

  start: () => Promise<() => void>;
  setView: (view: View) => void;
  openConversation: (id: string | null) => void;
  openArtifact: (id: string | null) => void;
  loadConversation: (id: string, fromDevice?: boolean) => Promise<void>;
  refreshDevice: () => Promise<void>;
  setAnswerMode: (mode: AnswerMode) => Promise<void>;
  sendChat: (text: string, images?: string[], files?: FileUpload[], mode?: ChatMode) => Promise<boolean>;
  deleteConversation: (id: string) => Promise<void>;
  cancelRun: (runId: string) => Promise<void>;
  answer: (interventionId: string, answer: InterventionAnswer) => Promise<void>;
  resolveAlert: (alertId: string, action: AlertAction, draft?: string) => Promise<void>;
  /** Ejecuta una acción y enseña su error, si lo hay. */
  attempt: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  notify: (level: NoticeLevel, message: string) => void;
  dismiss: (id: number) => void;
}

let toastId = 0;

export function errorText(error: unknown): string {
  if (typeof error === "string") return error;
  return error instanceof Error ? error.message : "Ha ocurrido un error inesperado.";
}

export const useStore = create<Store>((set, get) => {
  // Los tokens llegan muy seguidos: se aplican juntos, una vez por fotograma.
  let queue: ServerEvent[] = [];
  let scheduled = false;
  let generation = 0;
  let profileRequest = 0;

  const flush = () => {
    scheduled = false;
    const events = queue;
    queue = [];
    if (events.length) set((state) => ({ brain: events.reduce(reduce, state.brain) }));
  };

  const photos = {
    connected: () => get().connection?.state === "connected",
    saved: () => get().notify("info", "Imagen guardada en Fotos."),
    failed: (error: unknown) => get().notify("error", `La imagen sigue en el chat, pero no en Fotos. ${errorText(error)}`),
  };

  const receive = (event: ServerEvent) => {
    if (event.type === "notice") {
      get().notify(event.level, event.message);
      return;
    }
    queue.push(event);
    if (event.type === "conversation_deleted" && event.conversation_id === get().conversationId) {
      get().openConversation(null);
    }
    if (event.type === "artifact_started" && event.artifact.conversation_id === get().conversationId) {
      // En el móvil taparía el chat: allí se abre desde el mensaje.
      // Un archivo de código no quita de la vista la página que se está mirando.
      const aside = event.artifact.path && viewerOf(event.artifact) === "code" && get().artifactId;
      if (!get().leaveEditor && !aside && window.matchMedia("(min-width: 1024px)").matches) set({ artifactId: event.artifact.id });
    }
    if (event.type === "run_finished" && isDeviceRun(event.run_id) && get().device?.cloud?.engine === "chatgpt") {
      void get().attempt(refreshDevice);
    }
    if (event.type === "run_finished" && isDeviceRun(event.run_id) && get().connection?.state === "connected") {
      // La conexión volvió mientras contestaba este dispositivo.
      void catchUp();
    }
    if (event.type === "artifact_completed") void keepPhoto(event.artifact, photos);
    if (event.type === "run_finished") void settleRun(event.run_id, photos);
    if (event.type === "snapshot") {
      const { connection, profile } = get();
      if (profile?.computers.some((c) => c.id === connection?.computer && c.name !== event.snapshot.node_name)) {
        void get().refreshComputers();
      }
      flush();
      void settlePhotos(event.snapshot.active_runs, photos);
      const { conversationId } = get();
      if (conversationId) void get().loadConversation(conversationId);
      return;
    }
    if (!scheduled) {
      scheduled = true;
      // Oculta, la ventana no pinta fotogramas.
      if (document.hidden) setTimeout(flush, 100);
      else requestAnimationFrame(flush);
    }
  };

  // Los avisos de un ordenador sin actualizar se enseñan una sola vez.
  let syncError = "";
  /** Pasa al ordenador lo hablado sin conexión y pide su estado completo. */
  const catchUp = async () => {
    const started = generation;
    if (get().device) {
      try {
        await api.deviceSync();
      } catch (error) {
        if (started !== generation || errorText(error) === "Has cambiado de equipo.") return;
        if (syncError !== errorText(error)) get().notify("error", (syncError = errorText(error)));
      }
      if (started !== generation) return;
      flush();
    }
    await get().attempt(() => api.send({ type: "sync" }));
  };

  const refreshDevice = async () => {
    const device = await api.deviceState();
    set((state) => ({
      // El modo lo cambia la interfaz: aquí puede ir por detrás.
      device: { ...device, mode: state.device?.mode ?? device.mode },
      brain: state.device
        ? state.brain
        : { ...state.brain, conversations: byDate([...device.conversations, ...state.brain.conversations]) },
    }));
  };

  const sendToDevice = async (text: string) => {
    const { conversationId, brain } = get();
    const conversation = brain.conversations.find((item) => item.id === conversationId);
    const seed =
      conversation && !conversation.on_device
        ? { conversation, messages: brain.messages[conversation.id] ?? [] }
        : null;
    const id = await get().attempt(() => api.deviceSend(text, conversationId, seed));
    if (!id) return false;
    if (get().conversationId === conversationId) {
      if (!conversationId) set({ conversationId: id, artifactId: null, view: "chat" });
      await get().loadConversation(id, true);
    }
    return true;
  };

  const followLink = async () => {
    const link = await api.takeLink();
    const match = link?.match(/^nova:\/\/(alert|conversation)\/([\w-]+)/);
    if (!match) return;
    if (match[1] === "alert") get().navigate(() => set({ view: "proactive", highlightedAlert: match[2]! }));
    else get().openConversation(match[2]!);
  };

  return {
    leaveEditor: null,
    navigate: (next) => {
      const guard = get().leaveEditor;
      if (guard) guard(next);
      else next();
    },
    profile: null,
    refreshComputers: async () => {
      const request = ++profileRequest;
      const profile = await get().attempt(api.computers);
      if (profile && request === profileRequest) set({ profile });
    },
    info: null,
    connection: null,
    resuming: false,
    device: null,
    brain: emptyBrain,
    view: "chat",
    conversationId: null,
    artifactId: null,
    highlightedAlert: null,
    findingModels: false,
    toasts: [],

    start: async () => {
      const connect = (connection: ConnectionState) => {
        const previous = get().connection;
        const before = previous?.state;
        const changed = (previous?.computer ?? null) !== (connection.computer ?? null);
        if (changed || connection.state === "connecting") void get().refreshComputers();
        const reset = changed || connection.state === "disconnected";
        if (reset) {
          generation++;
          queue = [];
          syncError = "";
        }
        set((state) => {
          const device = connection.state === "connecting" && connection.computer && state.device?.mode === "device"
            ? { ...state.device, mode: "auto" as const }
            : state.device;
          const resuming = connection.state === "connecting" && (before === undefined || state.resuming);
          const next = { connection, device, resuming };
          if (!reset) return next;
          const { conversationId, view } = state;
          const brain = onlyDevice(state.brain, !changed && device?.mode === "device" ? conversationId : null);
          return {
            ...next,
            brain,
            conversationId: brain.conversations.some((item) => item.id === conversationId) ? conversationId : null,
            artifactId: null,
            highlightedAlert: null,
            view: connection.state === "disconnected" && device?.mode !== "device" ? "chat" : view,
          };
        });
        if (connection.state === "connected" && (changed || before !== "connected")) void catchUp();
      };
      const stops = await Promise.all([
        listen<ServerEvent>("nova-event", ({ payload }) => receive(payload)),
        listen<ConnectionState>("nova-connection", ({ payload }) => connect(payload)),
        listen("nova-close", () => get().navigate(() => {
          void import("@tauri-apps/api/window").then(({ getCurrentWindow }) => getCurrentWindow().hide());
        })),
        listen("nova-link", () => void followLink()),
      ]);
      const wake = () => {
        if (document.hidden) return;
        void api.wake();
        // El modelo puede haber terminado de descargarse mientras tanto.
        if (get().device) void get().attempt(refreshDevice);
      };
      document.addEventListener("visibilitychange", wake);
      const info = await api.appInfo();
      if (info.platform === "ios") await get().attempt(refreshDevice);
      await get().refreshComputers();
      set({ info });
      const previous = get().connection;
      const current = await api.connectionState();
      if (previous === get().connection) connect(current);
      await followLink();
      return () => {
        stops.forEach((stop) => stop());
        document.removeEventListener("visibilitychange", wake);
      };
    },

    setView: (view) => get().navigate(() => set({ view })),
    openArtifact: (artifactId) => get().navigate(() => set({ artifactId })),
    openConversation: (id) => get().navigate(() => {
      set({ conversationId: id, artifactId: null, view: "chat" });
      if (id) void get().loadConversation(id);
    }),

    refreshDevice,
    setAnswerMode: async (mode) => {
      const { device } = get();
      if (!device || device.mode === mode) return;
      set({ device: { ...device, mode } });
      const done = await get().attempt(async () => {
        await api.setAnswerMode(mode);
        return true;
      });
      if (!done) set((state) => ({ device: state.device && { ...state.device, mode: device.mode } }));
    },

    loadConversation: async (id, fromDevice) => {
      const local = fromDevice || get().brain.conversations.some((item) => item.id === id && item.on_device);
      // Está en el ordenador: se cargará al volver la conexión.
      if (!local && get().device && get().connection?.state !== "connected") return;
      const started = generation;
      const detail = await get().attempt(() => (local ? api.deviceConversation(id) : api.conversation(id)));
      if (!detail || (!local && started !== generation)) return;
      flush();
      set(({ brain }) => {
        const live = brain.messages[id] ?? [];
        // Mientras se escribe, la copia en curso va por delante de la guardada.
        const messages = detail.messages.map((message) => {
          const known = live.find((other) => other.id === message.id);
          return known && known.content.length > message.content.length ? known : message;
        });
        const saved = new Set(messages.map((message) => message.id));
        const pending = live.filter(
          (message) => !saved.has(message.id) && message.run_id && brain.activeRuns.includes(message.run_id),
        );
        const artifacts = detail.artifacts.filter((artifact) => !brain.writing.includes(artifact.id));
        return {
          brain: {
            ...brain,
            messages: { ...brain.messages, [id]: [...messages, ...pending] },
            artifacts: { ...brain.artifacts, ...byId(artifacts) },
            nodes: { ...brain.nodes, ...byId(detail.nodes) },
          },
        };
      });
    },

    sendChat: async (text, images = [], files = [], mode: ChatMode = "chat") => {
      const { conversationId, device, connection, brain } = get();
      if (answerer(connection, device) === "device") return sendToDevice(text);
      const started = generation;
      let offline = false;
      const reply = await get().attempt(async () => {
        try {
          // El ordenador necesita lo hablado aquí antes de seguir la conversación.
          if (conversationId && brain.conversations.some((item) => item.id === conversationId && item.on_device)) {
            await api.deviceSync(conversationId);
            if (started !== generation) return undefined;
            flush();
          }
          return await api.sendChat({ type: "send_chat", text, mode, images, files, ...(conversationId && { conversation_id: conversationId }) });
        } catch (error) {
          // La conexión se ha perdido y aún no había aviso de ello.
          // El modelo del móvil no lee adjuntos: con ellos, el mensaje se queda sin enviar.
          offline = images.length + files.length === 0 && device?.mode === "auto" && device.status.available && mode === "chat" && neverSent(error);
          if (offline || started !== generation) return undefined;
          throw error;
        }
      });
      if (started !== generation) return false;
      if (offline) return sendToDevice(text);
      if (!reply) return false;
      if (reply.run_id && hasPhotos(get().info)) askedHere(reply.run_id, reply.conversation_id);
      if (!conversationId && !get().conversationId) get().openConversation(reply.conversation_id);
      return true;
    },

    deleteConversation: async (id) => {
      const local = get().brain.conversations.some((item) => item.id === id && item.on_device);
      await get().attempt(() =>
        local ? api.deviceDelete(id) : api.post({ type: "delete_conversation", conversation_id: id }),
      );
    },
    cancelRun: async (runId) => {
      await get().attempt(() =>
        isDeviceRun(runId) ? api.deviceCancel() : api.post({ type: "cancel_run", run_id: runId }),
      );
    },
    answer: async (interventionId, answer) => {
      await get().attempt(() =>
        api.post({ type: "answer_intervention", intervention_id: interventionId, answer }),
      );
    },
    resolveAlert: async (alertId, action, draft) => {
      await get().attempt(() =>
        api.post({ type: "resolve_alert", alert_id: alertId, action, ...(draft !== undefined && { draft }) }),
      );
    },

    attempt: async (action) => {
      try {
        return await action();
      } catch (error) {
        if (errorText(error) !== "Has cambiado de equipo.") get().notify("error", errorText(error));
        return undefined;
      }
    },
    notify: (level, message) => {
      const id = ++toastId;
      set((state) => ({ toasts: [...state.toasts.slice(-3), { id, level, message }] }));
      setTimeout(() => get().dismiss(id), level === "error" ? 9000 : 5000);
    },
    dismiss: (id) => set((state) => ({ toasts: state.toasts.filter((toast) => toast.id !== id) })),
  };
});

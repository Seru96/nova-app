import { listen } from "@tauri-apps/api/event";
import { create } from "zustand";
import { api } from "./lib/api";
import type {
  AlertAction,
  AppInfo,
  ChatMode,
  ConnectionState,
  FileUpload,
  InterventionAnswer,
  NoticeLevel,
  ServerEvent,
} from "./lib/protocol";
import { type BrainState, byId, emptyBrain, reduce } from "./lib/state";

export type View = "chat" | "proactive" | "settings";

export interface Toast {
  id: number;
  level: NoticeLevel;
  message: string;
}

interface Store {
  info: AppInfo | null;
  connection: ConnectionState | null;
  brain: BrainState;
  view: View;
  conversationId: string | null;
  mode: ChatMode;
  artifactId: string | null;
  highlightedAlert: string | null;
  /** Ajustes debe abrirse en el buscador de modelos. */
  findingModels: boolean;
  toasts: Toast[];

  start: () => Promise<() => void>;
  setView: (view: View) => void;
  setMode: (mode: ChatMode) => void;
  openConversation: (id: string | null) => void;
  openArtifact: (id: string | null) => void;
  loadConversation: (id: string) => Promise<void>;
  sendChat: (text: string, images?: string[], files?: FileUpload[]) => Promise<boolean>;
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

  const flush = () => {
    scheduled = false;
    const events = queue;
    queue = [];
    if (events.length) set((state) => ({ brain: events.reduce(reduce, state.brain) }));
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
      if (window.matchMedia("(min-width: 1024px)").matches) set({ artifactId: event.artifact.id });
    }
    if (event.type === "snapshot") {
      flush();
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

  const followLink = async () => {
    const link = await api.takeLink();
    const match = link?.match(/^nova:\/\/(alert|conversation)\/([\w-]+)/);
    if (!match) return;
    if (match[1] === "alert") set({ view: "proactive", highlightedAlert: match[2]! });
    else get().openConversation(match[2]!);
  };

  return {
    info: null,
    connection: null,
    brain: emptyBrain,
    view: "chat",
    conversationId: null,
    mode: "chat",
    artifactId: null,
    highlightedAlert: null,
    findingModels: false,
    toasts: [],

    start: async () => {
      const connect = (connection: ConnectionState) => {
        const before = get().connection?.state;
        set({ connection });
        if (connection.state === "connected" && before !== "connected") {
          void get().attempt(() => api.send({ type: "sync" }));
        }
        if (connection.state === "disconnected") {
          queue = [];
          set({ brain: emptyBrain, conversationId: null, artifactId: null, view: "chat" });
        }
      };
      const stops = await Promise.all([
        listen<ServerEvent>("nova-event", ({ payload }) => receive(payload)),
        listen<ConnectionState>("nova-connection", ({ payload }) => connect(payload)),
        listen("nova-link", () => void followLink()),
      ]);
      const wake = () => {
        if (!document.hidden) void api.wake();
      };
      document.addEventListener("visibilitychange", wake);
      set({ info: await api.appInfo() });
      connect(await api.connectionState());
      await followLink();
      return () => {
        stops.forEach((stop) => stop());
        document.removeEventListener("visibilitychange", wake);
      };
    },

    setView: (view) => set({ view }),
    setMode: (mode) => set({ mode }),
    openArtifact: (artifactId) => set({ artifactId }),
    openConversation: (id) => {
      set({ conversationId: id, artifactId: null, view: "chat" });
      if (id) void get().loadConversation(id);
    },

    loadConversation: async (id) => {
      const detail = await get().attempt(() => api.conversation(id));
      if (!detail) return;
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

    sendChat: async (text, images = [], files = []) => {
      const { conversationId, mode } = get();
      const reply = await get().attempt(() =>
        api.sendChat({ type: "send_chat", text, mode, images, files, ...(conversationId && { conversation_id: conversationId }) }),
      );
      if (!reply) return false;
      if (!conversationId && !get().conversationId) get().openConversation(reply.conversation_id);
      return true;
    },

    deleteConversation: async (id) => {
      await get().attempt(() => api.post({ type: "delete_conversation", conversation_id: id }));
    },
    cancelRun: async (runId) => {
      await get().attempt(() => api.post({ type: "cancel_run", run_id: runId }));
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
        get().notify("error", errorText(error));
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

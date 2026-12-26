import type {
  AgentNode,
  Artifact,
  ChatMessage,
  ComputerFrame,
  Conversation,
  DownloadProgress,
  EmailAccount,
  EngineStatus,
  Intervention,
  ProactiveAlert,
  Project,
  ServerEvent,
  WatcherStatus,
} from "./protocol";

/** Todo lo que cuenta el Nodo Cerebro. Se modifica solo con `reduce`. */
export interface BrainState {
  nodeName: string;
  /** Versión del protocolo del ordenador, que puede ir por detrás del móvil. */
  protocol: number;
  /** Aumenta con cada estado completo: señal de que hay que releer lo abierto. */
  revision: number;
  projects: Project[];
  conversations: Conversation[];
  messages: Record<string, ChatMessage[]>;
  artifacts: Record<string, Artifact>;
  /** Artefactos que se están escribiendo ahora mismo. */
  writing: string[];
  nodes: Record<string, AgentNode>;
  interventions: Intervention[];
  alerts: ProactiveAlert[];
  accounts: EmailAccount[];
  engine: EngineStatus;
  watcher: WatcherStatus;
  activeRuns: string[];
  downloads: Record<string, DownloadProgress>;
  frame: ComputerFrame | null;
}

export const emptyBrain: BrainState = {
  nodeName: "",
  protocol: 0,
  revision: 0,
  projects: [],
  conversations: [],
  messages: {},
  artifacts: {},
  writing: [],
  nodes: {},
  interventions: [],
  alerts: [],
  accounts: [],
  engine: { state: "unconfigured", engine: "", vision: false, detail: null },
  watcher: { enabled: false, running: false, last_run: null, pending_triage: 0, error: null },
  activeRuns: [],
  downloads: {},
  frame: null,
};

function upsert<T extends { id: string }>(list: T[], item: T): T[] {
  const index = list.findIndex((other) => other.id === item.id);
  return index < 0 ? [...list, item] : list.with(index, item);
}

const without = <T,>(list: T[], item: T) => list.filter((other) => other !== item);

export function byId<T extends { id: string }>(items: T[]): Record<string, T> {
  return Object.fromEntries(items.map((item) => [item.id, item]));
}

export function byDate<T extends { updated_at: string }>(conversations: T[]): T[] {
  return [...conversations].sort((a, b) => Date.parse(b.updated_at) - Date.parse(a.updated_at));
}

export function reduce(state: BrainState, event: ServerEvent): BrainState {
  switch (event.type) {
    case "pong":
    case "notice":
      return state;
    case "snapshot": {
      const { snapshot } = event;
      // Lo que aún no ha pasado del móvil al ordenador no viene en su estado.
      const here = state.conversations.filter((conversation) => conversation.on_device);
      const there = snapshot.conversations.filter((item) => !here.some((other) => other.id === item.id));
      return {
        ...state,
        projects: byDate(snapshot.projects ?? []),
        nodeName: snapshot.node_name,
        protocol: snapshot.protocol_version,
        revision: state.revision + 1,
        conversations: here.length ? byDate([...here, ...there]) : there,
        nodes: { ...state.nodes, ...byId(snapshot.nodes) },
        interventions: snapshot.interventions,
        alerts: snapshot.alerts,
        accounts: snapshot.accounts,
        engine: snapshot.engine,
        watcher: snapshot.watcher,
        activeRuns: [...snapshot.active_runs, ...state.activeRuns.filter((id) => id.startsWith("device-"))],
        writing: snapshot.active_runs.length ? state.writing : [],
      };
    }
    case "project_upserted":
      return { ...state, projects: byDate(upsert(state.projects, event.project)) };
    case "project_deleted":
      return {
        ...state,
        projects: state.projects.filter((item) => item.id !== event.project_id),
        conversations: state.conversations.map((c) =>
          c.project_id === event.project_id ? { ...c, project_id: null } : c),
      };
    case "conversation_upserted":
      return {
        ...state,
        conversations: [
          event.conversation,
          ...state.conversations.filter((other) => other.id !== event.conversation.id),
        ],
      };
    case "conversation_deleted": {
      const { [event.conversation_id]: _, ...messages } = state.messages;
      return {
        ...state,
        messages,
        conversations: state.conversations.filter((other) => other.id !== event.conversation_id),
      };
    }
    case "message_started":
    case "message_completed": {
      const { message } = event;
      const started = event.type === "message_started" && message.run_id;
      return {
        ...state,
        activeRuns: started ? [...without(state.activeRuns, message.run_id!), message.run_id!] : state.activeRuns,
        messages: {
          ...state.messages,
          [message.conversation_id]: upsert(state.messages[message.conversation_id] ?? [], message),
        },
      };
    }
    case "token_delta": {
      const list = state.messages[event.conversation_id];
      const index = list?.findIndex((message) => message.id === event.message_id) ?? -1;
      const message = list?.[index];
      if (!list || !message) return state;
      return {
        ...state,
        messages: {
          ...state.messages,
          [event.conversation_id]: list.with(index, { ...message, content: message.content + event.delta }),
        },
      };
    }
    case "artifact_started":
      return {
        ...state,
        artifacts: { ...state.artifacts, [event.artifact.id]: event.artifact },
        writing: [...without(state.writing, event.artifact.id), event.artifact.id],
      };
    case "artifact_delta": {
      const artifact = state.artifacts[event.artifact_id];
      if (!artifact) return state;
      return {
        ...state,
        artifacts: {
          ...state.artifacts,
          [artifact.id]: { ...artifact, content: artifact.content + event.delta },
        },
      };
    }
    case "artifact_completed":
      return {
        ...state,
        artifacts: { ...state.artifacts, [event.artifact.id]: event.artifact },
        writing: without(state.writing, event.artifact.id),
      };
    case "agent_node_updated":
      return { ...state, nodes: { ...state.nodes, [event.node.id]: event.node } };
    case "run_finished":
      return {
        ...state,
        activeRuns: without(state.activeRuns, event.run_id),
        frame: state.frame?.run_id === event.run_id ? null : state.frame,
      };
    case "intervention_requested":
      return { ...state, interventions: upsert(state.interventions, event.intervention) };
    case "intervention_resolved":
      return {
        ...state,
        interventions: state.interventions.filter((other) => other.id !== event.intervention_id),
      };
    case "alert_upserted": {
      const known = state.alerts.some((other) => other.id === event.alert.id);
      return {
        ...state,
        alerts: known ? upsert(state.alerts, event.alert) : [event.alert, ...state.alerts],
      };
    }
    case "engine_status":
      return { ...state, engine: event.status };
    case "watcher_status":
      return { ...state, watcher: event.status };
    case "accounts_changed":
      return { ...state, accounts: event.accounts };
    case "download_progress":
      return { ...state, downloads: { ...state.downloads, [event.download.id]: event.download } };
    case "computer_frame":
      return { ...state, frame: event.frame };
    default:
      return state;
  }
}

export interface TreeNode {
  node: AgentNode;
  children: TreeNode[];
}

/** Árbol de cada objetivo de una conversación, del más reciente al más antiguo. */
export function buildTrees(nodes: AgentNode[]): TreeNode[] {
  const sorted = [...nodes].sort((a, b) => a.started_at.localeCompare(b.started_at));
  const entries = new Map(sorted.map((node) => [node.id, { node, children: [] as TreeNode[] }]));
  const roots: TreeNode[] = [];
  for (const entry of entries.values()) {
    const parent = entry.node.parent_id ? entries.get(entry.node.parent_id) : undefined;
    (parent?.children ?? roots).push(entry);
  }
  return roots.reverse();
}

export type Segment = { kind: "text"; text: string } | { kind: "artifact"; id: string };

const LOCAL_IMAGE =
  /(```[\s\S]*?(?:```|$)|`[^`\n]*`)|!\[[^\]\n]*\]\((?!\s*<?(?:https?|data):)(?:[^\n]*?\.(?:png|jpe?g|webp|gif)>?(?:\s+"[^"\n]*")?\s*\)|[^\n)]*$)/gi;

/** El modelo a veces repite, con la ruta de su archivo, la imagen que ya se ve. En el código no se toca. */
export function withoutLocalImages(text: string): string {
  return text.replace(LOCAL_IMAGE, (_, code?: string) => code ?? "");
}

/** Separa el texto de un mensaje de sus marcas `[[artifact:ID]]`. */
export function segments(content: string): Segment[] {
  return content
    .split(/\[\[artifact:([\w-]+)\]\]/)
    .map((part, index): Segment =>
      index % 2 ? { kind: "artifact", id: part } : { kind: "text", text: withoutLocalImages(part) },
    )
    .filter((segment) => segment.kind === "artifact" || segment.text.trim() !== "");
}

/** La respuesta tal como la escribió el modelo, para copiarla: sin las marcas de los archivos. */
export function answerText(content: string): string {
  return segments(content).flatMap((part) => (part.kind === "text" ? [part.text.trim()] : [])).join("\n\n");
}

export type MessagePart = { kind: "text"; text: string } | { kind: "artifacts"; ids: string[] };

/** Junta los artefactos que van seguidos. */
export function grouped(parts: Segment[]): MessagePart[] {
  const groups: MessagePart[] = [];
  for (const part of parts) {
    const last = groups.at(-1);
    if (part.kind === "text") groups.push(part);
    else if (last?.kind === "artifacts") last.ids.push(part.id);
    else groups.push({ kind: "artifacts", ids: [part.id] });
  }
  return groups;
}

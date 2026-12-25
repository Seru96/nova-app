import type { Conversation } from "./protocol";
import type { BrainState } from "./state";

const priority = ["Te espera", "Trabajando", "Sin empezar", "Ha fallado", "Hecho"] as const;
type Status = typeof priority[number];

export function chatStatus(brain: BrainState, chat: Conversation): Status | undefined {
  if (brain.interventions.some((i) => i.conversation_id === chat.id)) return "Te espera";
  if (chat.task === "queued") return "Sin empezar";
  const root = Object.values(brain.nodes)
    .filter((n) => n.conversation_id === chat.id && !n.parent_id)
    .sort((a, b) => b.started_at.localeCompare(a.started_at))[0];
  const messages = brain.messages[chat.id] ?? [];
  if (root?.status === "waiting_user") return "Te espera";
  if ((root && brain.activeRuns.includes(root.run_id)) ||
      messages.some((m) => m.run_id && brain.activeRuns.includes(m.run_id))) return "Trabajando";
  const last = messages.at(-1);
  if (last?.role === "assistant" && (!root || last.created_at > root.started_at && last.run_id !== root.run_id)) {
    return last.error ? "Ha fallado" : "Hecho";
  }
  if (root?.status === "failed") return "Ha fallado";
  if (root?.status === "succeeded") return "Hecho";
  if (root?.status === "running") return "Trabajando";
}

export function projectSummary(brain: BrainState, id: string) {
  const all = brain.conversations.filter((c) => c.project_id === id)
    .map((chat) => ({ chat, status: chatStatus(brain, chat) }));
  const has = (value: Status) => all.some(({ status }) => status === value);
  return {
    threads: all.filter(({ chat }) => !chat.main),
    status: priority.find(has),
    active: has("Trabajando") || has("Te espera"),
    queued: has("Sin empezar"),
  };
}

export const mainChat = (brain: BrainState, project: string | null) =>
  project ? brain.conversations.find((c) => c.project_id === project && c.main) : undefined;

/** Proyectos con chat general. */
export const PROJECTS_PROTOCOL = 7;

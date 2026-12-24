import { ComputerPicker } from "./Computers";
import { Compass, Quill, Smartphone, Temple, Trash2 } from "./icons";
import { type ReactNode, useState } from "react";
import { projectSummary } from "../lib/projects";
import { answerer } from "../lib/device";
import type { EngineStatus } from "../lib/protocol";
import { useStore } from "../store";
import { Logo } from "./Logo";
import { Button, IconButton } from "./ui";

export function engineText(engine: EngineStatus): string {
  switch (engine.state) {
    case "unconfigured":
      return "Sin modelo: elige uno en Ajustes";
    case "loading":
      return `Cargando ${engine.engine}…`;
    case "generating":
      return `${engine.engine}, escribiendo`;
    case "error":
      return engine.detail ?? "El modelo ha fallado";
    default:
      return engine.engine;
  }
}

export function Sidebar({ onNavigate }: { onNavigate: () => void }) {
  const view = useStore((state) => state.view);
  const setView = useStore((state) => state.setView);
  const brain = useStore((state) => state.brain);
  const projectId = useStore((state) => state.projectId);
  const openProject = useStore((state) => state.openProject);
  const conversationId = useStore((state) => state.conversationId);
  const openConversation = useStore((state) => state.openConversation);
  const deleteConversation = useStore((state) => state.deleteConversation);
  const engine = useStore((state) => state.brain.engine);
  // El propio dispositivo, cuando es él quien contesta.
  const device = useStore((state) => (answerer(state.connection, state.device) === "device" ? state.device?.status : undefined));
  const pending = useStore((state) => state.brain.alerts.filter((alert) => alert.status === "pending").length);
  const [deleting, setDeleting] = useState<string | null>(null);

  const go = (action: () => void) => () => {
    action();
    onNavigate();
  };

  return (
    <nav aria-label="Principal" className="safe-top safe-bottom flex h-full flex-col border-r border-line bg-side">
      <div className="space-y-0.5 p-3">
        <p className="flex items-center gap-3 px-3 pt-2 pb-5 font-serif text-2xl tracking-[0.16em] uppercase">
          <Logo stroke={18} className="size-8 text-accent" />
          Nova
        </p>
        <Item icon={<Quill size={20} aria-hidden />} active={view === "chat" && !conversationId && !projectId} onClick={go(() => openConversation(null))}>
          Nueva conversación
        </Item>
        <Item icon={<Temple size={20} aria-hidden />} active={view === "projects"} onClick={go(() => setView("projects"))}>
          Proyectos
        </Item>
        <Item icon={<Compass size={20} aria-hidden />} active={view === "settings" || view === "proactive"} onClick={go(() => setView("settings"))}>
          Ajustes
          {pending > 0 && (
            <span className="ml-auto rounded-full bg-fill px-2 text-xs leading-5 font-semibold text-fill-ink" aria-label={`${pending} avisos pendientes`}>
              {pending}
            </span>
          )}
        </Item>
      </div>
      <ul className="min-h-0 flex-1 space-y-0.5 overflow-y-auto px-3 pb-3">
        {brain.projects.slice(0, 5).map((p) => {
          const { active, status } = projectSummary(brain, p.id);
          return (
            <li key={p.id}>
              <Item active={projectId === p.id && (view === "project" || view === "chat")} onClick={go(() => openProject(p.id))}>
                <Temple size={16} className="shrink-0 text-soft" aria-hidden />
                <span className="truncate">{p.name}</span>
                {active && <span className="ml-auto size-2 shrink-0 rounded-full bg-fill"><span className="sr-only">{status}</span></span>}
              </Item>
            </li>
          );
        })}
        {brain.projects.length > 0 && <li aria-hidden className="my-3 border-t border-line" />}
        {brain.conversations.filter((c) => !c.project_id).map((conversation) =>
          deleting === conversation.id ? (
            <li key={conversation.id} className="space-y-2 rounded-lg bg-hover p-3 text-sm">
              <p className="break-words">¿Borrar «{conversation.title}»?</p>
              <div className="flex gap-2">
                <Button variant="danger" onClick={() => deleteConversation(conversation.id).then(() => setDeleting(null))}>Borrar</Button>
                <Button variant="ghost" onClick={() => setDeleting(null)}>Cancelar</Button>
              </div>
            </li>
          ) : (
            <li key={conversation.id} className="group flex items-center">
              <Item active={view === "chat" && conversation.id === conversationId} onClick={go(() => openConversation(conversation.id))}>
                <span className="truncate">{conversation.title}</span>
                {conversation.on_device && <Smartphone size={14} className="ml-auto shrink-0 text-soft" aria-label="Guardada en este dispositivo" />}
              </Item>
              <IconButton
                label={`Borrar ${conversation.title}`}
                className="focus-visible:opacity-100 pointer-fine:opacity-0 pointer-fine:group-hover:opacity-100"
                onClick={() => setDeleting(conversation.id)}
              >
                <Trash2 size={16} />
              </IconButton>
            </li>
          ),
        )}
      </ul>
      <div className="border-t border-line px-6 py-3 text-xs text-soft">
        <ComputerPicker onNavigate={onNavigate} />
        <p className={`line-clamp-2 break-words ${!device && engine.state === "error" ? "text-bad" : ""}`}>
          {device ? (device.available ? device.model : "Modelo no disponible") : engineText(engine)}
        </p>
      </div>
    </nav>
  );
}

function Item({ icon, active, onClick, children }: { icon?: ReactNode; active: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      aria-current={active ? "page" : undefined}
      onClick={onClick}
      className={`flex min-h-11 w-full min-w-0 items-center gap-3 rounded-lg px-3 text-left text-sm hover:bg-hover ${active ? "bg-hover font-medium" : ""}`}
    >
      {icon}
      {children}
    </button>
  );
}

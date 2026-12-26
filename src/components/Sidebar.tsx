import { ComputerPicker } from "./Computers";
import { Chats, Compass, Monitor, PanelLeft, Quill, Search, Smartphone, Temple, Trash2 } from "./icons";
import { type ReactNode, useState } from "react";
import { matches } from "../lib/names";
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

/** Avisos del Centro Proactivo, que está dentro de Ajustes. */
const usePending = () => useStore((state) => state.brain.alerts.filter((alert) => alert.status === "pending").length);

/** El panel plegado: solo los iconos. */
export function Rail({ onOpen }: { onOpen: (search?: boolean) => void }) {
  const view = useStore((state) => state.view);
  const conversationId = useStore((state) => state.conversationId);
  const projectId = useStore((state) => state.projectId);
  const online = useStore((state) => state.connection?.state === "connected");
  const alone = useStore((state) => state.device?.mode === "device");
  const { openConversation, setView } = useStore.getState();
  const pending = usePending();
  const blank = view === "chat" && !conversationId && !projectId;
  return (
    <nav aria-label="Principal" className="safe-top safe-bottom h-full w-17 border-r border-line">
      <div className="flex h-full flex-col items-center gap-1.5 py-2">
        <button type="button" aria-label="Abrir el panel" title="Abrir el panel" onClick={() => onOpen()} className="mb-2.5 grid size-11 place-items-center rounded-lg text-accent hover:bg-hover">
          <Logo stroke={19} className="size-8" />
        </button>
        <RailItem label="Nueva conversación" active={blank} onClick={() => openConversation(null)}><Quill size={23} /></RailItem>
        <RailItem label="Buscar" onClick={() => onOpen(true)}><Search size={23} /></RailItem>
        <RailItem label="Conversaciones" active={view === "chat" && !blank && !projectId} onClick={() => onOpen()}><Chats size={23} /></RailItem>
        <RailItem label="Proyectos" active={view === "projects" || (view === "chat" && !!projectId)} onClick={() => setView("projects")}><Temple size={23} /></RailItem>
        <span className="flex-1" />
        <RailItem
          label={pending ? `Ajustes, ${pending === 1 ? "1 aviso pendiente" : `${pending} avisos pendientes`}` : "Ajustes"}
          active={view === "settings" || view === "proactive"}
          dot={pending > 0 ? "bg-fill" : undefined}
          onClick={() => setView("settings")}
        >
          <Compass size={23} />
        </RailItem>
        <RailItem label={alone ? "Solo este dispositivo" : online ? "Ordenador en línea" : "Ordenador sin conexión"} dot={alone ? undefined : online ? "bg-good" : "bg-soft"} onClick={() => onOpen()}>
          <Monitor size={23} />
        </RailItem>
      </div>
    </nav>
  );
}

function RailItem({ label, active = false, dot, onClick, children }: { label: string; active?: boolean; dot?: string; onClick: () => void; children: ReactNode }) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      aria-current={active ? "page" : undefined}
      onClick={onClick}
      className={`relative grid size-11 shrink-0 place-items-center rounded-lg hover:bg-hover ${active ? "bg-hover" : ""}`}
    >
      {children}
      {dot && <span aria-hidden className={`absolute top-1.5 right-1.5 size-2.5 rounded-full ring-2 ring-page ${dot}`} />}
    </button>
  );
}

export function Sidebar({ onNavigate, onClose, searching = false }: {
  onNavigate: () => void;
  onClose: () => void;
  /** Se ha abierto para buscar. */
  searching?: boolean;
}) {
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
  const pending = usePending();
  const [search, setSearch] = useState("");
  const projects = brain.projects.filter((p) => matches(p.name, search));
  const conversations = brain.conversations.filter((c) => (search.trim() || !c.project_id) && !c.main && matches(c.title, search));
  const [deleting, setDeleting] = useState<string | null>(null);

  const go = (action: () => void) => () => {
    action();
    onNavigate();
  };

  return (
    <nav aria-label="Principal" className="safe-top safe-bottom flex h-full flex-col border-r border-line bg-side">
      <div className="space-y-0.5 p-3 pt-2">
        <div className="flex items-center gap-2.5 pb-2 pl-1.5">
          <Logo stroke={19} className="size-8 text-accent" />
          <span className="flex-1 font-serif text-2xl tracking-[0.05em]">Nova</span>
          <IconButton label="Plegar el panel" className="min-h-11 min-w-11" onClick={onClose}>
            <PanelLeft size={22} />
          </IconButton>
        </div>
        <Item icon={<Quill size={20} aria-hidden />} active={view === "chat" && !conversationId && !projectId} onClick={go(() => openConversation(null))}>
          Nueva conversación
        </Item>
        <label className="flex min-h-11 cursor-text items-center gap-3 rounded-lg px-3 text-sm focus-within:bg-hover hover:bg-hover">
          <Search size={20} className="shrink-0" aria-hidden />
          <input
            type="search"
            autoFocus={searching}
            aria-label="Buscar en tus conversaciones y proyectos"
            placeholder="Buscar"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
            onKeyDown={(event) => event.key === "Escape" && setSearch("")}
            className="min-h-11 w-full min-w-0 bg-transparent outline-none placeholder:text-soft [&::-webkit-search-cancel-button]:hidden"
          />
        </label>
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
      <ul className="min-h-0 flex-1 space-y-0.5 overflow-y-auto overscroll-contain px-3 pb-3 [scrollbar-width:thin]">
        {projects.slice(0, 5).map((p) => {
          const { active, status } = projectSummary(brain, p.id);
          return (
            <li key={p.id}>
              <Item active={projectId === p.id && view === "chat"} onClick={go(() => openProject(p.id))}>
                <Temple size={16} className="shrink-0 text-soft" aria-hidden />
                <span className="truncate">{p.name}</span>
                {active && <span className="ml-auto size-2 shrink-0 rounded-full bg-fill"><span className="sr-only">{status}</span></span>}
              </Item>
            </li>
          );
        })}
        {projects.length > 0 && conversations.length > 0 && <li aria-hidden className="my-3 border-t border-line" />}
        {conversations.map((conversation) =>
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
        {search.trim() && projects.length + conversations.length === 0 && (
          <li role="status" className="px-3 py-2 text-sm text-soft">Nada con «{search.trim()}» en el título.</li>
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

import { type ReactNode, useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { MAX_FILES_BYTES, prepareFile, sizeText } from "../lib/attachments";
import { projectSummary } from "../lib/projects";
import type { Project, ProjectDetail } from "../lib/protocol";
import { useStore } from "../store";
import { Plus, Temple, Trash2 } from "./icons";
import { Button, Field, IconButton, inputClass, timeAgo } from "./ui";

const distribute = "Reparte la meta de este proyecto en trabajos independientes y ponlos en marcha.";
const heading = "font-serif text-xl";
const row = "flex min-h-11 w-full min-w-0 items-center justify-between gap-3 rounded-lg px-3 py-3 text-left hover:bg-hover";

export function ProjectHeader() {
  const chat = useStore((s) => s.brain.conversations.find((c) => c.id === s.conversationId));
  const projects = useStore((s) => s.brain.projects);
  const project = useStore((s) => s.brain.projects.find((p) => p.id === s.projectId));
  const supported = useStore((s) => s.brain.protocol >= 6);
  const { openProject, setView, attempt } = useStore.getState();
  return (
    <div className="flex min-w-0 flex-1 items-center gap-2 font-serif text-lg">
      {project && <>
        <button className="min-h-11 max-w-[42%] truncate hover:underline" onClick={() => openProject(project.id)}>{project.name}</button>
        <span aria-hidden>›</span>
      </>}
      <span className="min-w-0 flex-1 truncate">{chat?.title ?? "Nueva conversación"}</span>
      {supported && chat && !chat.on_device && (
        <label className="relative grid size-11 shrink-0 place-items-center rounded-lg hover:bg-hover focus-within:ring">
          <Temple aria-hidden size={20} />
          <select className="absolute inset-0 size-full cursor-pointer opacity-0" aria-label="Mover a un proyecto"
            value="" onChange={(e) => {
              const id = e.target.value;
              if (id === "new") setView("projects");
              else if (id) void attempt(() => api.moveConversation(chat.id, id === "out" ? null : id));
            }}>
            <option value="" disabled>Mover a un proyecto</option>
            {projects.filter((p) => p.id !== project?.id).map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
            {project && <option value="out">Sacar del proyecto</option>}
            {!projects.length && <option value="new">Nuevo proyecto…</option>}
          </select>
        </label>
      )}
    </div>
  );
}

export function Projects() {
  const protocol = useStore((s) => s.brain.protocol);
  const connected = useStore((s) => s.connection?.state === "connected");
  const project = useStore((s) => s.view === "project" && s.brain.projects.find((p) => p.id === s.projectId));
  return (
    <div className="safe-bottom h-full overflow-y-auto wrap-anywhere [&_button]:min-h-11 [&_button]:min-w-11">
      <div className="mx-auto max-w-6xl px-4 py-6 sm:px-8">
        {protocol < 6 ? <p>{!connected || !protocol ? "Conéctate al ordenador para usar Proyectos." :
          "Actualiza Nova en tu ordenador para usar Proyectos."}</p> :
          project ? <Workspace key={project.id} project={project} /> : <ProjectList />}
      </div>
    </div>
  );
}

function ProjectList() {
  const brain = useStore((s) => s.brain);
  const { openProject, createProject } = useStore.getState();
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState("");
  const [goal, setGoal] = useState("");
  const create = () => createProject(name.trim(), goal.trim());
  return (
    <div className="mx-auto max-w-3xl space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h1 className="font-serif text-3xl">Proyectos</h1>
        {!creating && <Button variant="primary" icon={<Plus size={16} />} onClick={() => setCreating(true)}>Nuevo proyecto</Button>}
      </div>
      {!brain.projects.length && <p className="text-soft">Reúne conversaciones, apuntes y archivos para que varios agentes trabajen juntos en una misma meta.</p>}
      {creating && <div className="space-y-4 rounded-xl border border-line p-4">
        <Field label="Nombre"><input autoFocus className={inputClass} maxLength={80} value={name} onChange={(e) => setName(e.target.value)} /></Field>
        <Field label="Meta"><textarea className={inputClass} maxLength={1000} value={goal} onChange={(e) => setGoal(e.target.value)} /></Field>
        <div className="flex gap-2">
          <Button variant="primary" disabled={!name.trim() || !goal.trim()} onClick={create}>Crear proyecto</Button>
          <Button variant="ghost" onClick={() => setCreating(false)}>Cancelar</Button>
        </div>
      </div>}
      <ul className="divide-y divide-line">
        {brain.projects.map((p) => {
          const { chats, status } = projectSummary(brain, p.id);
          return <li key={p.id}>
            <button className={row} onClick={() => openProject(p.id)}>
              <div className="min-w-0 space-y-1">
                <h2 className={heading}>{p.name}</h2>
                <p className="line-clamp-2 text-sm">{p.goal}</p>
                <p className="text-sm text-soft">{chats.length === 1 ? "1 conversación" : `${chats.length} conversaciones`} · {status ?? timeAgo(p.updated_at)}</p>
              </div>
              <span aria-hidden>›</span>
            </button>
          </li>;
        })}
      </ul>
    </div>
  );
}

const fields = { name: ["Nombre", 80], goal: ["Meta", 1000], instructions: ["Instrucciones", 4000] } as const;

function Editable({ project, field }: { project: Project; field: keyof typeof fields }) {
  const [draft, setDraft] = useState<string>();
  const [saving, setSaving] = useState(false);
  const [label, maxLength] = fields[field];
  const save = async () => {
    if (saving || draft === undefined || draft === project[field]) return;
    setSaving(true);
    const saved = await useStore.getState().attempt(() => api.updateProject(project.id, { [field]: draft }));
    setSaving(false);
    if (saved) setDraft(undefined);
  };
  const props = { maxLength, readOnly: saving, value: draft ?? project[field], onBlur: save,
    className: inputClass + " min-h-11", onChange: (e: React.ChangeEvent<HTMLInputElement | HTMLTextAreaElement>) =>
      setDraft(e.target.value === project[field] ? undefined : e.target.value) };
  if (field === "name") return <h1>
    <input {...props} aria-label={label} className="min-h-11 w-full rounded-lg bg-page font-serif text-3xl hover:bg-hover" />
  </h1>;
  if (field === "instructions") return <textarea {...props} aria-label={label} rows={5} />;
  return <Field label={label}>
    <textarea {...props} rows={3} />
  </Field>;
}

function Workspace({ project }: { project: Project }) {
  const { id } = project;
  const brain = useStore((s) => s.brain);
  const { chats, queued, active } = projectSummary(brain, id);
  const { setView, openConversation, deleteConversation, sendChat, attempt } = useStore.getState();
  const [deleting, setDeleting] = useState(false);
  const [deletingChat, setDeletingChat] = useState<string>();
  const [removeChats, setRemoveChats] = useState(false);
  const start = () => {
    openConversation(null, id);
    return sendChat(distribute, [], [], "agent");
  };
  return <>
    <button className="mb-3 text-sm text-soft hover:text-ink" onClick={() => setView("projects")}>‹ Proyectos</button>
    <div className="grid gap-8 lg:grid-cols-[minmax(0,1fr)_minmax(18rem,36%)]">
      <section className="min-w-0 space-y-4">
        <Editable project={project} field="name" />
        <Editable project={project} field="goal" />
        <div className="flex flex-wrap gap-2">
          <Button variant="primary" onClick={() => openConversation(null, id)}>Nueva conversación</Button>
          <Button onClick={start}>Repartir el trabajo</Button>
        </div>
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-5">
          <h2 className={heading}>Conversaciones</h2>
          {queued && !chats.some(({ chat, status }) => chat.task === "started" && status === "Trabajando") &&
            <Button onClick={() => attempt(() => api.projectQueue(id, "resume"))}>Empezar</Button>}
          {active && <Button onClick={() => attempt(() => api.projectQueue(id, "stop"))}>Parar todo</Button>}
        </div>
        {!chats.length && <p className="text-sm text-soft">Abre una conversación o deja que Nova reparta la meta entre varios agentes.</p>}
        <ul className="divide-y divide-line">
          {chats.map(({ chat, status }) => deletingChat === chat.id ? <li key={chat.id} className="space-y-2 p-3 text-sm">
            <p>¿Borrar «{chat.title}»?</p>
            <Button variant="danger" onClick={() => deleteConversation(chat.id).then(() => setDeletingChat(undefined))}>Borrar</Button>
            <Button variant="ghost" onClick={() => setDeletingChat(undefined)}>Cancelar</Button>
          </li> : <li key={chat.id} className="flex items-center">
            <button className={row} onClick={() => openConversation(chat.id)}>
              <span className="min-w-0">{chat.title}</span>
              <span className="shrink-0 text-sm text-soft">{status ?? timeAgo(chat.updated_at)}</span>
            </button>
            <IconButton label={`Borrar ${chat.title}`} onClick={() => setDeletingChat(chat.id)}>
              <Trash2 size={16} />
            </IconButton>
          </li>)}
        </ul>
        {deleting ? <div className="space-y-2 rounded-lg border border-line p-4">
          <p>¿Borrar «{project.name}» con sus apuntes y archivos?</p>
          <label className="flex min-h-11 items-center gap-2 text-sm">
            <input type="checkbox" checked={removeChats} onChange={(e) => setRemoveChats(e.target.checked)} />
            Borrar también sus conversaciones
          </label>
          <Button variant="danger" onClick={() => attempt(() => api.deleteProject(id, removeChats))}>Borrar proyecto</Button>
          <Button variant="ghost" onClick={() => { setDeleting(false); setRemoveChats(false); }}>Cancelar</Button>
        </div> : <Button variant="ghost" onClick={() => setDeleting(true)}>Borrar proyecto</Button>}
      </section>
      <Shared project={project} revision={brain.revision} />
    </div>
  </>;
}

function Panel({ title, children }: { title: string; children: ReactNode }) {
  const [open, setOpen] = useState(() => window.matchMedia("(min-width: 1024px)").matches);
  useEffect(() => {
    const wide = window.matchMedia("(min-width: 1024px)");
    const resize = () => setOpen(wide.matches);
    wide.addEventListener("change", resize);
    return () => wide.removeEventListener("change", resize);
  }, []);
  return <details open={open} onToggle={(e) => setOpen(e.currentTarget.open)} className="border-t border-line py-2">
    <summary className="min-h-11 py-2 font-serif text-xl">{title}</summary>
    <div className="space-y-3 pb-3">{children}</div>
  </details>;
}

function Shared({ project, revision }: { project: Project; revision: number }) {
  const { id } = project;
  const [detail, setDetail] = useState<ProjectDetail>();
  const [text, setText] = useState("");
  const [uploading, setUploading] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const attempt = useStore((s) => s.attempt);
  useEffect(() => {
    let current = true;
    void attempt(() => api.project(id)).then((result) => {
      if (current && result) setDetail(result);
    });
    return () => { current = false; };
  }, [project, id, revision, attempt]);

  const upload = async (file: File) => {
    const computer = useStore.getState().connection?.computer;
    setUploading(true);
    await attempt(async () => {
      if (file.size > MAX_FILES_BYTES) throw new Error("Cada archivo puede ocupar hasta 20 MB.");
      const { name, base64 } = await prepareFile(file);
      if (computer === useStore.getState().connection?.computer) await api.addProjectFile(id, { name, base64 });
    });
    setUploading(false);
  };
  const remove = (kind: "notes" | "files", item: string, label: string) =>
    <IconButton className="min-w-11" label={`Borrar ${label}`} onClick={() => void attempt(() => api.removeItem(id, kind, item))}>
      <Trash2 size={16} />
    </IconButton>;
  return <aside className="min-w-0 lg:border-l lg:border-line lg:pl-6">
    <Panel title="Instrucciones"><Editable project={project} field="instructions" /></Panel>
    <Panel title={`Apuntes · ${detail?.notes.length ?? 0}`}>
      <textarea className={inputClass} aria-label="Nuevo apunte" maxLength={1000} placeholder="¿Qué deben recordar todos?"
        value={text} onChange={(e) => setText(e.target.value)} />
      <Button disabled={!text.trim()} onClick={async () => {
        if (await attempt(() => api.addNote(id, text.trim()))) setText((now) => now === text ? "" : now);
      }}>Añadir apunte</Button>
      {detail?.notes.map((n) => <div key={n.id} className="flex items-start gap-2 border-t border-line pt-2 text-sm">
        <div className="min-w-0 flex-1">
          <p className="text-xs text-soft">{n.author === "nova" ? "Nova" : "Tú"} · {timeAgo(n.created_at)}</p>
          <p className="whitespace-pre-wrap">{n.text}</p>
        </div>
        {remove("notes", n.id, `apunte: ${n.text.slice(0, 40)}`)}
      </div>)}
    </Panel>
    <Panel title={`Archivos · ${detail?.files.length ?? 0}`}>
      <p className="text-sm text-soft">Hasta 20 archivos y 50 MB en total.</p>
      <input hidden ref={picker} type="file" onChange={(e) => {
        const file = e.target.files?.[0];
        e.target.value = "";
        if (file) void upload(file);
      }} />
      <Button disabled={uploading} onClick={() => picker.current?.click()}>{uploading ? "Subiendo…" : "Añadir archivo"}</Button>
      {detail?.files.map((f) => <div key={f.id} className="flex items-center gap-2 text-sm">
        <p className="min-w-0 flex-1">{f.name} · {sizeText(f.size)}</p>
        {remove("files", f.id, f.name)}
      </div>)}
    </Panel>
  </aside>;
}

import { ProjectConnectors } from "./ConnectorsSection";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { MAX_FILES_BYTES, prepareFile, sizeText } from "../lib/attachments";
import { projectSummary, PROJECTS_PROTOCOL } from "../lib/projects";
import type { ModelChoice, Project, ProjectApp, ProjectDetail } from "../lib/protocol";
import { useStore } from "../store";
import { Plus, Quill, Temple, Trash2 } from "./icons";
import { Button, Field, IconButton, inputClass, timeAgo } from "./ui";

const distribute = "Reparte la meta de este proyecto en trabajos independientes y ponlos en marcha.";
const heading = "font-serif text-xl";
const row = "flex min-h-11 w-full min-w-0 items-center justify-between gap-3 rounded-lg px-3 py-3 text-left hover:bg-hover";

export function ProjectHeader() {
  const chat = useStore((s) => s.brain.conversations.find((c) => c.id === s.conversationId));
  const projects = useStore((s) => s.brain.projects);
  const project = useStore((s) => s.brain.projects.find((p) => p.id === s.projectId));
  const supported = useStore((s) => s.brain.protocol >= PROJECTS_PROTOCOL);
  const { openProject, openConversation, setView, attempt } = useStore.getState();
  return (
    <div className="flex min-w-0 flex-1 items-center gap-1">
      <h1 className="sr-only">{chat?.title ?? (project ? "Nuevo hilo" : "Nueva conversación")}</h1>
      {project && (
        <button className="min-h-11 min-w-0 truncate rounded-lg px-2 text-soft hover:bg-hover hover:text-ink" onClick={() => openProject(project.id)}>
          {project.name}
        </button>
      )}
      {project && !chat?.main && <span aria-hidden className="hidden min-w-0 truncate text-soft lg:block">› {chat?.title ?? "Nuevo hilo"}</span>}
      <span className="flex-1" />
      {supported && chat && !chat.main && !chat.on_device && (
        <label className="relative grid size-11 shrink-0 place-items-center rounded-lg hover:bg-hover focus-within:ring">
          <Temple aria-hidden size={22} className="text-soft" />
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
      {chat && !project && (
        <IconButton label="Nueva conversación" className="min-h-11 min-w-11 md:hidden" onClick={() => openConversation(null)}>
          <Quill size={22} />
        </IconButton>
      )}
    </div>
  );
}

export function Projects() {
  const protocol = useStore((s) => s.brain.protocol);
  const connected = useStore((s) => s.connection?.state === "connected");
  return (
    <div className="safe-bottom h-full overflow-y-auto wrap-anywhere [&_button]:min-h-11 [&_button]:min-w-11">
      <div className="mx-auto max-w-6xl px-4 py-6 sm:px-8">
        {protocol < PROJECTS_PROTOCOL ? <p>{!connected || !protocol ? "Conéctate al ordenador para usar Proyectos." :
          "Actualiza Nova en tu ordenador para usar Proyectos."}</p> : <ProjectList />}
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
      {!brain.projects.length && <p className="text-soft">Pide algo en el chat de un proyecto. Nova reparte el trabajo en hilos y te responde ahí con el resultado.</p>}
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
          const { threads, status } = projectSummary(brain, p.id);
          return <li key={p.id}>
            <button className={row} onClick={() => openProject(p.id)}>
              <div className="min-w-0 space-y-1">
                <h2 className={heading}>{p.name}</h2>
                <p className="line-clamp-2 text-sm">{p.goal}</p>
                <p className="text-sm text-soft">{threads.length === 1 ? "1 hilo" : `${threads.length} hilos`} · {status ?? timeAgo(p.updated_at)}</p>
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
    <input {...props} aria-label={label} className="min-h-11 w-full rounded-lg bg-page font-serif text-2xl hover:bg-hover" />
  </h1>;
  if (field === "instructions") return <textarea {...props} aria-label={label} rows={5} />;
  return <Field label={label}>
    <textarea {...props} rows={3} />
  </Field>;
}

/** Lo que falta por terminar en los hilos, encima del campo de escribir. */
export function ThreadStrip({ project }: { project: Project }) {
  const brain = useStore((s) => s.brain);
  const { threads } = projectSummary(brain, project.id);
  const pending = threads.filter(({ status }) => status === "Trabajando" || status === "Te espera" || status === "Sin empezar");
  if (!pending.length) return null;
  const waiting = pending.filter(({ status }) => status === "Te espera").length;
  const count = pending.length === 1 ? "1 hilo sin terminar" : `${pending.length} hilos sin terminar`;
  return <div className="mx-auto w-full max-w-3xl px-5">
    <div className="mb-2 flex items-start gap-2 rounded-xl border border-line bg-card py-1 pr-1 pl-3 text-sm">
      <details className="min-w-0 flex-1">
        <summary className="min-h-11 content-center">{count}{waiting > 0 && ` · ${waiting === 1 ? "1 te espera" : `${waiting} te esperan`}`}</summary>
        <ul className="max-h-40 overflow-y-auto pb-1">
          {pending.map(({ chat, status }) => <ThreadRow key={chat.id} id={chat.id} title={chat.title} detail={status!} />)}
        </ul>
      </details>
      <QueueButtons id={project.id} />
    </div>
  </div>;
}

function ThreadRow({ id, title, detail }: { id: string; title: string; detail: string }) {
  return <li><button className={row} onClick={() => useStore.getState().openConversation(id)}>
    <span className="min-w-0 truncate">{title}</span>
    <span className="shrink-0 text-sm text-soft">{detail}</span>
  </button></li>;
}

function QueueButtons({ id }: { id: string }) {
  const brain = useStore((s) => s.brain);
  const attempt = useStore((s) => s.attempt);
  const { threads, queued } = projectSummary(brain, id);
  const working = threads.some(({ chat, status }) => chat.task === "started" && status === "Trabajando");
  const active = threads.some(({ status }) => status === "Trabajando" || status === "Te espera");
  return <>
    {queued && !working && <Button className="min-h-11 shrink-0" onClick={() => attempt(() => api.projectQueue(id, "resume"))}>Empezar</Button>}
    {active && <Button className="min-h-11 shrink-0" onClick={() => attempt(() => api.projectQueue(id, "stop"))}>Parar todo</Button>}
  </>;
}

/** El chat general, antes del primer mensaje. */
export function ProjectStart() {
  const sendChat = useStore((s) => s.sendChat);
  return <div className="mt-4 space-y-3 text-center">
    <p className="text-soft">Pide aquí lo que quieras. Nova lo reparte en hilos si hace falta y te responde aquí.</p>
    <Button className="min-h-11" onClick={() => sendChat(distribute, [], [], "agent")}>Repartir el trabajo</Button>
  </div>;
}

export function ProjectPanel({ project }: { project: Project }) {
  const { id } = project;
  const brain = useStore((s) => s.brain);
  const { threads } = projectSummary(brain, id);
  const { openConversation, deleteConversation, setView, attempt } = useStore.getState();
  const [deleting, setDeleting] = useState(false);
  const [deletingChat, setDeletingChat] = useState<string>();
  const [removeChats, setRemoveChats] = useState(false);
  return <aside aria-label="Proyecto" className="space-y-4 px-4 py-4 wrap-anywhere [&_button]:min-h-11 [&_button]:min-w-11">
    <Editable project={project} field="name" />
    <Editable project={project} field="goal" />
    <section className="space-y-2 border-t border-line pt-4">
      <h2 className={heading}>Hilos</h2>
      <div className="flex flex-wrap gap-2">
        <Button icon={<Plus size={16} />} onClick={() => openConversation(null, id)}>Nuevo hilo</Button>
        <QueueButtons id={id} />
      </div>
      {!threads.length && <p className="text-sm text-soft">Nova abre un hilo por cada parte del trabajo que reparte.</p>}
      <ul className="divide-y divide-line">
        {threads.map(({ chat, status }) => deletingChat === chat.id ? <li key={chat.id} className="space-y-2 p-3 text-sm">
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
    </section>
    <Shared project={project} revision={brain.revision} />
    {deleting ? <div className="space-y-2 rounded-lg border border-line p-4">
      <p>¿Borrar «{project.name}» con sus apuntes y archivos?</p>
      <label className="flex min-h-11 items-center gap-2 text-sm">
        <input type="checkbox" checked={removeChats} onChange={(e) => setRemoveChats(e.target.checked)} />
        Borrar también sus conversaciones
      </label>
      <Button variant="danger" onClick={async () => {
        if (await attempt(() => api.deleteProject(id, removeChats))) setView("projects");
      }}>Borrar proyecto</Button>
      <Button variant="ghost" onClick={() => { setDeleting(false); setRemoveChats(false); }}>Cancelar</Button>
    </div> : <Button variant="ghost" onClick={() => setDeleting(true)}>Borrar proyecto</Button>}
  </aside>;
}

function Panel({ title, children }: { title: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return <details open={open} onToggle={(e) => setOpen(e.currentTarget.open)} className="border-t border-line py-2">
    <summary className="min-h-11 py-2 font-serif text-xl">{title}</summary>
    <div className="space-y-3 pb-3">{children}</div>
  </details>;
}

const taskMarks = { done: ["✓", "Hecha"], blocked: ["!", "No ha salido"], pending: ["○", "Pendiente"] } as const;

/** Por dónde va una app, y dónde está. */
function AppProgress({ app }: { app: ProjectApp }) {
  const done = app.tasks.filter((task) => task.state === "done").length;
  const tests = app.tests === 1 ? "1 prueba pasada" : `${app.tests} pruebas pasadas`;
  return <details className="rounded-lg border border-line px-3 text-sm">
    <summary className="min-h-11 content-center">{app.name}
      <span className="text-soft"> · {done} de {app.tasks.length} tareas{app.tests > 0 && ` · ${tests}`}</span>
    </summary>
    <ul className="space-y-1 pb-3">
      {app.tasks.map((task, index) => <li key={index} className={task.state === "blocked" ? "text-warn" : undefined}>
        <span aria-hidden>{taskMarks[task.state][0]} </span>
        <span className="sr-only">{taskMarks[task.state][1]}: </span>
        {task.title}
      </li>)}
      <li className="pt-1 text-xs break-all text-soft">{app.folder}</li>
    </ul>
  </details>;
}

/** Quién coordina y quién hace el trabajo. */
function Models({ project }: { project: Project }) {
  const [choices, setChoices] = useState<ModelChoice[]>();
  const [saving, setSaving] = useState(false);
  const attempt = useStore((s) => s.attempt);
  useEffect(() => {
    let current = true;
    void attempt(() => api.modelChoices()).then((list) => {
      if (current && list) setChoices(list);
    });
    return () => { current = false; };
  }, [attempt]);

  const nova = choices?.find((choice) => choice.active);
  const picker = (role: "coordinator" | "agents", label: string, hint: string) => {
    const chosen = project[role];
    const missing = chosen && choices && !choices.some((choice) => choice.id === chosen.id);
    return <Field label={label} hint={hint}>
      <select className={inputClass + " min-h-11"} value={chosen?.id ?? ""} disabled={saving || !choices} onChange={async (e) => {
        const id = e.target.value;
        setSaving(true);
        await attempt(() => api.updateProject(project.id, { [role]: id }));
        setSaving(false);
      }}>
        <option value="">El de Nova{nova ? ` (${nova.name})` : ""}</option>
        {chosen && !choices?.some((choice) => choice.id === chosen.id) &&
          <option value={chosen.id}>{chosen.name}{missing ? " (ya no está)" : ""}</option>}
        {(["local", "cloud"] as const).map((place) => {
          const options = choices?.filter((choice) => choice.place === place) ?? [];
          return options.length > 0 && <optgroup key={place} label={place === "local" ? "En tu ordenador" : "En la nube"}>
            {options.map((choice) => <option key={choice.id} value={choice.id}>{choice.name}</option>)}
          </optgroup>;
        })}
      </select>
    </Field>;
  };
  const find = (role: "coordinator" | "agents") =>
    project[role] ? choices?.find((choice) => choice.id === project[role]?.id) : nova;
  const [first, second] = [find("coordinator"), find("agents")];
  const swaps = first?.place === "local" && second?.place === "local" && first.id !== second.id;
  return <>
    {picker("coordinator", "Coordinador", "Habla contigo en el chat general, planifica, reparte y repasa.")}
    {picker("agents", "Agentes", "Hacen los hilos y programan las apps (en pruebas).")}
    {swaps && <p className="text-sm text-soft">Los dos están en tu ordenador. Nova los carga por turnos para no llenar la memoria, y cada cambio tarda un poco.</p>}
  </>;
}

function Shared({ project, revision }: { project: Project; revision: number }) {
  const { id } = project;
  const [detail, setDetail] = useState<ProjectDetail>();
  const [text, setText] = useState("");
  const [uploading, setUploading] = useState(false);
  const [hasConnectors, setHasConnectors] = useState(false);
  useEffect(() => {
    let current = true;
    // Un ordenador con una versión anterior no los tiene.
    api.connectors().then(() => current && setHasConnectors(true), () => {});
    return () => { current = false; };
  }, []);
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
  return <div className="min-w-0">
    {!!detail?.apps?.length && <section className="space-y-3 border-t border-line py-4">
      <h2 className={heading}>Aplicaciones <span className="text-sm font-normal text-soft">· en pruebas</span></h2>
      {detail.apps.map((app) => <AppProgress key={app.folder} app={app} />)}
    </section>}
    {detail?.apps && <Panel title="Modelos"><Models project={project} /></Panel>}
    {hasConnectors && <Panel title="Conectores"><ProjectConnectors id={id} /></Panel>}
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
  </div>;
}

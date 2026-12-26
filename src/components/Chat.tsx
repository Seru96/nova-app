import {
  ArrowDown, ArrowUp, File as FileIcon, FileCode, FileSpreadsheet, FileText, Folder, Globe, Image as ImageIcon, LoaderCircle, OctagonX, Paperclip,
  Plus, Square, Workflow, X,
} from "./icons";
import { type DragEvent, type ReactNode, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api } from "../lib/api";
import { type Attachment, isImage, MAX_ATTACHMENTS, MAX_FILES_BYTES, prepare } from "../lib/attachments";
import { answerer, deviceOfRun, engineOfRun, isDeviceImage, isDeviceRun, providers } from "../lib/device";
import { type Viewer, viewerOf } from "../lib/preview";
import type { ChatMessage, ComputerFrame } from "../lib/protocol";
import { answerText, buildTrees, grouped, segments, type TreeNode } from "../lib/state";
import { speedText } from "../lib/speed";
import { useStore } from "../store";
import { AgentTree } from "./AgentTree";
import { imageSource, kindName } from "./Artifact";
import { Colonnade } from "./Colonnade";
import { FileCard, MessageImages } from "./Attachments";
import { Answering } from "./DeviceModel";
import { InterventionCard } from "./Interventions";
import { Logo } from "./Logo";
import { Markdown } from "./Markdown";
import { ProjectStart, ThreadStrip } from "./Projects";
import { ScreenButton } from "./ScreenButton";
import { screenStatus } from "../lib/screen";
import { Button, CopyButton, IconButton, ReopenButton } from "./ui";

const NO_MESSAGES: ChatMessage[] = [];

export function Chat() {
  const project = useStore((s) => s.brain.projects.find((p) => p.id === s.projectId));
  const conversationId = useStore((state) => state.conversationId);
  const loaded = useStore((state) => (conversationId ? state.brain.messages[conversationId] : undefined));
  const messages = loaded ?? NO_MESSAGES;
  const main = useStore((s) => s.brain.conversations.some((c) => c.id === conversationId && c.main));
  const starting = !conversationId || (main && loaded !== undefined);
  const nodes = useStore((state) => state.brain.nodes);
  const interventions = useStore((state) => state.brain.interventions);
  const activeRuns = useStore((state) => state.brain.activeRuns);
  const frame = useStore((state) => state.brain.frame);
  const scroller = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  const { attachments, preparing, add, remove, clear } = useAttachments();
  const [dropping, setDropping] = useState(false);
  const [far, setFar] = useState(false);
  const hasFiles = (event: DragEvent) => event.dataTransfer.types.includes("Files");

  const trees = useMemo(
    () => new Map(buildTrees(Object.values(nodes).filter((node) => node.conversation_id === conversationId)).map((tree) => [tree.node.run_id, tree])),
    [nodes, conversationId],
  );
  const waiting = interventions.filter((item) => item.conversation_id === conversationId);
  const onDevice = useStore((state) => answerer(state.connection, state.device) === "device");
  const away = useStore(
    (state) =>
      state.device !== null &&
      state.connection?.state !== "connected" &&
      !state.brain.conversations.some((item) => item.id === conversationId && item.on_device),
  );
  // Lo que el ordenador dejó a medias no impide seguir con este dispositivo.
  const blocks = (runId: string) => activeRuns.includes(runId) && (!onDevice || isDeviceRun(runId));
  const running = messages.findLast((message) => message.run_id && blocks(message.run_id))?.run_id ?? null;

  useEffect(() => {
    following.current = true;
  }, [conversationId]);
  useLayoutEffect(() => {
    const box = scroller.current;
    if (!box) return;
    if (following.current) box.scrollTop = box.scrollHeight;
    setFar(!nearEnd(box));
  }, [messages, trees, waiting.length, frame]);
  // Al empezar, la barra de escribir va en el centro; en pantallas estrechas, abajo, junto al pulgar.
  const blank = messages.length === 0;
  const centered = blank && starting;

  return (
    <div
      className={`relative flex h-full min-w-0 flex-col ${centered ? "md:justify-center" : ""}`}
      onDragOver={(event) => {
        if (!hasFiles(event)) return;
        event.preventDefault();
        setDropping(true);
      }}
      onDragLeave={(event) => {
        // Pasar por encima de un elemento interior no es salir.
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDropping(false);
      }}
      onDrop={(event) => {
        if (!hasFiles(event)) return;
        event.preventDefault();
        setDropping(false);
        void add([...event.dataTransfer.files]);
      }}
    >
      {dropping && (
        <div className="pointer-events-none absolute inset-3 z-10 grid place-items-center rounded-2xl border-2 border-dashed border-accent bg-page/90">
          <p className="font-medium">Suelta aquí las imágenes o los archivos</p>
        </div>
      )}
      <div
        ref={scroller}
        onScroll={({ currentTarget: box }) => {
          following.current = nearEnd(box);
          setFar(!following.current);
        }}
        className={`min-h-0 flex-1 overflow-y-auto [scrollbar-gutter:stable_both-edges] [scrollbar-width:thin] ${
          centered ? "md:flex-initial" : "[mask-image:linear-gradient(#000_calc(100%-1.75rem),transparent)]"}`}
      >
        {blank ? (
          <div className="mx-auto flex min-h-full max-w-2xl flex-col items-center justify-center px-5 pb-6">
            {starting && <Colonnade className="mb-6 w-full max-w-lg" />}
            <h1 className="wrap-anywhere text-center font-serif text-3xl text-balance">{starting ? project ? `¿Qué hacemos en «${project.name}»?` : "¿En qué trabajamos?" : away ? "Esta conversación está en tu ordenador" : "Cargando la conversación…"}</h1>
            {main && starting && <ProjectStart />}
          </div>
        ) : (
          <div className="mx-auto max-w-3xl space-y-7 px-4 pt-3 pb-9 md:px-5">
            {messages.map((message, index) => (
              <Message
                key={message.id}
                last={index === messages.length - 1}
                message={message}
                live={message.run_id !== null && activeRuns.includes(message.run_id)}
                tree={message.role === "assistant" && message.run_id ? trees.get(message.run_id) : undefined}
              />
            ))}
            {frame && frame.run_id === running && <Screen frame={frame} />}
            {waiting.map((item) => (
              <InterventionCard key={item.id} item={item} />
            ))}
          </div>
        )}
      </div>
      {far && !blank && (
        <div className="relative z-10 h-0">
          <button
            type="button"
            aria-label="Ir al final"
            onClick={() => scroller.current?.scrollTo({ top: scroller.current.scrollHeight, behavior: "smooth" })}
            className="absolute bottom-3 left-1/2 grid size-11 -translate-x-1/2 place-items-center rounded-full border border-line bg-card shadow-lift hover:bg-hover"
          >
            <ArrowDown size={20} aria-hidden />
          </button>
        </div>
      )}
      {main && project && <ThreadStrip project={project} />}
      <Composer runId={running} attachments={attachments} preparing={preparing} onAdd={add} onRemove={remove} onSent={clear} />
      {centered && <div className="hidden shrink-0 md:block md:h-[9vh]" />}
    </div>
  );
}

const nearEnd = (box: HTMLElement) => box.scrollHeight - box.scrollTop - box.clientHeight < 80;

function Message({ message, last, live, tree }: { message: ChatMessage; last: boolean; live: boolean; tree?: TreeNode }) {
  const parts = useMemo(() => grouped(segments(message.content)), [message.content]);
  if (message.role === "user") {
    return (
      <div className="ml-auto flex w-fit max-w-[85%] flex-col items-end gap-2">
        {message.images && message.images.length > 0 && <MessageImages images={message.images} />}
        {message.files?.map((file) => <FileCard key={file.id} name={file.name} size={file.size} />)}
        {message.content && <div className="max-w-full rounded-2xl bg-bubble px-4.5 py-2.5 break-words whitespace-pre-wrap">{message.content}</div>}
      </div>
    );
  }
  const text = answerText(message.content);
  const footer = [
    isDeviceRun(message.run_id) && answeredBy(message.run_id),
    speedText(message.tokens_per_second),
  ].filter(Boolean).join(" · ");
  return (
    <article className="space-y-4">
      {tree && (
        <AgentTree tree={tree} />
      )}
      {parts.map((part, index) =>
        part.kind === "text" ? <Markdown key={index} text={part.text} /> : <ArtifactLinks key={index} ids={part.ids} />,
      )}
      {live && parts.length === 0 && !tree && (
        <p role="status" className="flex items-center gap-2 text-soft">
          <Logo stroke={19} drawing className="size-8 text-accent" /> Pensando…
        </p>
      )}
      {message.error && <p role="alert" className="text-sm text-bad">{message.error}</p>}
      {last && message.error?.includes("«Reabrir Nova»") && <ReopenButton />}
      {!live && (text || footer) && (
        <div className="-ml-3 flex min-h-11 items-center text-xs text-soft">
          {text && <CopyButton label="Copiar la respuesta" text={text} />}
          {footer && <span className={text ? "" : "pl-3"}>{footer}</span>}
        </div>
      )}
    </article>
  );
}

function answeredBy(runId: string): string {
  if (isDeviceImage(runId)) return `Hecho en el ${deviceOfRun(runId)}`;
  const engine = engineOfRun(runId);
  if (engine === "local") return `Contestado por tu modelo en el ${deviceOfRun(runId)}`;
  return `Contestado por ${engine === "apple" ? "el modelo de Apple" : providers[engine]} en el ${deviceOfRun(runId)}`;
}

const MANY = 4;

/** Con muchos archivos seguidos, los de código quedan recogidos y lo que se ve va primero. */
function ArtifactLinks({ ids }: { ids: string[] }) {
  const artifacts = useStore((state) => state.brain.artifacts);
  const links = (some: string[]) => some.map((id) => <ArtifactLink key={id} id={id} />);
  if (ids.length <= MANY) return <div className="space-y-2">{links(ids)}</div>;
  const visible = ids.filter((id) => artifacts[id] && viewerOf(artifacts[id]) !== "code");
  const first = visible.length > 0 ? visible : ids.slice(0, MANY - 1);
  const rest = ids.filter((id) => !first.includes(id));
  return (
    <div className="space-y-2">
      {links(first)}
      {rest.length > 0 && (
        <details>
          <summary className="flex min-h-11 w-fit items-center text-sm text-soft hover:text-ink">
            Ver {rest.length === 1 ? "1 archivo más" : `${rest.length} archivos más`}
          </summary>
          <div className="space-y-2 pt-1">{links(rest)}</div>
        </details>
      )}
    </div>
  );
}

const icons: Partial<Record<Viewer, typeof FileText>> = {
  page: Globe, svg: ImageIcon, mermaid: Workflow, table: FileSpreadsheet, sheet: FileSpreadsheet, code: FileCode,
};

function ArtifactLink({ id }: { id: string }) {
  const artifact = useStore((state) => state.brain.artifacts[id]);
  const writing = useStore((state) => state.brain.writing.includes(id));
  const openArtifact = useStore((state) => state.openArtifact);
  if (!artifact) return null;
  const Icon = icons[viewerOf(artifact)] ?? FileText;
  const image = imageSource(artifact);
  if (image) {
    return (
      <figure className="w-fit max-w-full space-y-1.5">
        <button type="button" aria-label={`Ampliar ${artifact.title}`} onClick={() => openArtifact(id)} className="block max-w-full">
          <img src={image} alt={artifact.title} className="max-h-96 max-w-full rounded-xl border border-line" />
        </button>
        <figcaption className="text-sm text-soft">{artifact.title}{artifact.from_photo && " · A partir de tu foto"}</figcaption>
      </figure>
    );
  }
  return (
    <button
      type="button"
      onClick={() => openArtifact(id)}
      className="flex w-full max-w-md items-center gap-3.5 rounded-xl border border-line px-4 py-3 text-left hover:bg-hover"
    >
      {writing ? <LoaderCircle size={24} className="shrink-0 animate-spin text-accent" aria-hidden /> : <Icon size={24} className="shrink-0 text-accent" aria-hidden />}
      <span className="min-w-0 flex-1">
        <span className="block truncate font-medium">{artifact.title}</span>
        <span className="block text-sm text-soft">{writing ? "Escribiendo…" : kindName(artifact)}</span>
      </span>
      <span className="shrink-0 text-sm font-medium">{writing ? "Ver" : "Abrir"}</span>
    </button>
  );
}

/** Lo que ve el agente cuando maneja la pantalla del ordenador. */
function Screen({ frame }: { frame: ComputerFrame }) {
  const attempt = useStore((state) => state.attempt);
  return (
    <figure className="space-y-2">
      <div className="relative overflow-hidden rounded-xl border border-line">
        <img src={`data:image/jpeg;base64,${frame.jpeg_base64}`} alt="Pantalla del ordenador" className="block w-full" />
        {frame.mark && (
          <span
            className="absolute size-6 -translate-1/2 rounded-full border-2 border-white bg-fill/50"
            style={{ left: `${frame.mark[0] / 10}%`, top: `${frame.mark[1] / 10}%` }}
          />
        )}
      </div>
      <figcaption className="flex items-center justify-between gap-3 text-sm text-soft">
        <span>{frame.dry_run ? `Simulación: ${frame.action}` : frame.action}</span>
        <Button variant="danger" icon={<OctagonX size={16} aria-hidden />} onClick={() => attempt(() => api.send({ type: "stop_computer" }))}>
          Soltar la pantalla
        </Button>
      </figcaption>
    </figure>
  );
}

/** Las rutas van escritas en el mensaje: el agente las lee con sus herramientas. */
export function withPaths(text: string, paths: string[]): string {
  if (paths.length === 0) return text;
  const intro = text || "Mira lo que te doy y dime qué contiene.";
  return `${intro}\n\nArchivos y carpetas que te doy:\n${paths.map((path) => `- ${path}`).join("\n")}`;
}

function useAttachments() {
  const notify = useStore((state) => state.notify);
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  const [preparing, setPreparing] = useState(0);
  // Cuenta también las que se están preparando: se puede pegar varias veces seguidas.
  const total = useRef(0);

  const add = useCallback(
    async (files: File[]) => {
      const room = MAX_ATTACHMENTS - total.current;
      if (files.length > room) notify("error", `Se pueden adjuntar hasta ${MAX_ATTACHMENTS} archivos o imágenes por mensaje.`);
      const accepted = files.slice(0, Math.max(room, 0));
      total.current += accepted.length;
      setPreparing((count) => count + accepted.length);
      for (const file of accepted) {
        const image = isImage(file);
        try {
          if (!image && file.size > MAX_FILES_BYTES) throw new Error("demasiado grande");
          const attachment = await prepare(file);
          setAttachments((list) => [...list, attachment]);
        } catch {
          total.current -= 1;
          const reason = image
            ? "Prueba con un JPG o un PNG."
            : file.size > MAX_FILES_BYTES
              ? `Ocupa más de ${MAX_FILES_BYTES / 1_000_000} MB.`
              : "Está vacío o es una carpeta.";
          notify("error", `No se puede adjuntar «${file.name}». ${reason}`);
        }
        setPreparing((count) => count - 1);
      }
    },
    [notify],
  );
  const remove = (id: string) => {
    total.current -= 1;
    setAttachments((list) => list.filter((item) => item.id !== id));
  };
  const clear = (sent: Attachment[]) => {
    total.current -= sent.length;
    setAttachments((list) => list.filter((item) => !sent.includes(item)));
  };
  return { attachments, preparing, add, remove, clear };
}

function Composer({ runId, attachments, preparing, onAdd, onRemove, onSent }: {
  runId: string | null;
  attachments: Attachment[];
  preparing: number;
  onAdd: (files: File[]) => Promise<void>;
  onRemove: (id: string) => void;
  onSent: (sent: Attachment[]) => void;
}) {
  const setView = useStore((state) => state.setView);
  const canRedesign = useStore((state) => state.brain.engine.can_redesign);
  const sees = useStore((state) => state.brain.engine.vision);
  const cpuNotice = useStore((state) => state.brain.engine.cpu_notice);
  const protocol = useStore((state) => state.brain.protocol);
  const images = attachments.filter((item) => item.kind === "image");
  const files = attachments.filter((item) => item.kind === "file");
  const tooHeavy = files.reduce((sum, item) => sum + item.size, 0) > MAX_FILES_BYTES;
  const picker = useRef<HTMLInputElement>(null);
  const onDevice = useStore((state) => answerer(state.connection, state.device) === "device");
  // El modelo del iPhone y el iPad solo lee texto.
  const problem =
    attachments.length > 0 && onDevice
      ? "El modelo de este dispositivo no puede leer adjuntos. Quítalos o espera a conectarte a tu ordenador."
      : (images.length > 0 && protocol < 2) || (files.length > 0 && protocol < 3)
        ? "El Nova de tu ordenador es una versión anterior y no admite estos adjuntos. Actualízalo para enviarlos."
        : tooHeavy
          ? `Los archivos de un mensaje pueden ocupar hasta ${MAX_FILES_BYTES / 1_000_000} MB en total. Quita alguno.`
          : null;
  const sendChat = useStore((state) => state.sendChat);
  const cancelRun = useStore((state) => state.cancelRun);
  const attempt = useStore((state) => state.attempt);
  // Desde otro dispositivo, el selector enseñaría los archivos equivocados.
  const here = useStore((state) => state.connection?.state === "connected" && state.connection.mode === "local");
  const [paths, setPaths] = useState<string[]>([]);
  // Hasta que llega el estado del Nodo Cerebro no se sabe si hay modelo.
  const noModel = useStore((state) => !onDevice && state.brain.nodeName !== "" && state.brain.engine.state === "unconfigured");
  const downloading = useStore((state) => Object.values(state.brain.downloads).some((item) => !item.done));
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const box = useRef<HTMLTextAreaElement>(null);
  const screenHow = useStore((state) => (state.screen ? screenStatus(state.connection, state.device, state.brain.engine)?.how : undefined));

  useLayoutEffect(() => {
    if (!box.current) return;
    box.current.style.height = "auto";
    box.current.style.height = `${Math.min(box.current.scrollHeight, 220)}px`;
  }, [text]);

  const send = async () => {
    const message = text.trim();
    if ((!message && attachments.length === 0 && paths.length === 0) || preparing > 0 || sending || runId || noModel || problem) return;
    setSending(true);
    const sent = await sendChat(
      withPaths(message, paths),
      images.map((item) => item.base64),
      files.map(({ name, base64 }) => ({ name, base64 })),
      paths.length > 0 ? "agent" : "chat",
      screenHow !== undefined,
    );
    if (sent) {
      setText("");
      setPaths([]);
      onSent(attachments);
    }
    setSending(false);
  };

  const pick = (folders: boolean) =>
    attempt(async () => {
      const chosen = await api.pickPaths(folders);
      if (chosen.length === 0) return;
      setPaths((known) => [...new Set([...known, ...chosen])]);
    });

  return (
    <form
      className="safe-bottom px-3 lg:px-5"
      onSubmit={(event) => {
        event.preventDefault();
        void send();
      }}
    >
      {noModel && (
        <div role="status" className="mx-auto mb-2 flex max-w-3xl flex-wrap items-center justify-between gap-x-3 gap-y-2 px-2 text-sm">
          <p className="min-w-0 flex-1 basis-60 text-warn">
            {downloading
              ? "Nova podrá responderte cuando termine de descargar el modelo."
              : "Nova necesita un modelo para responderte. Descarga uno o añade una clave de API."}
          </p>
          <Button onClick={() => useStore.getState().navigate(() => useStore.setState({ view: "settings", findingModels: downloading ? null : "computer" }))}>
            {downloading ? "Ver la descarga" : "Elegir modelo"}
          </Button>
        </div>
      )}
      <Answering />
      {!onDevice && cpuNotice && (
        <p role="status" className="mx-auto max-w-3xl px-2 pt-1.5 text-center text-xs text-warn">{cpuNotice}</p>
      )}
      <div className="mx-auto mt-1.5 mb-3 max-w-3xl rounded-3xl border border-line bg-card p-1.5 shadow-lift focus-within:border-soft md:mb-4">
        {(attachments.length > 0 || preparing > 0) && (
          <ul aria-label="Adjuntos" className="flex flex-wrap gap-2 px-1 pt-1 pb-2">
            {attachments.map((item) => (
              <li key={item.id} className="relative">
                {item.kind === "image" ? (
                  <img src={`data:image/jpeg;base64,${item.base64}`} alt={item.name} className="size-20 rounded-lg border border-line object-cover" />
                ) : (
                  <FileCard name={item.name} size={item.size} />
                )}
                <button
                  type="button"
                  aria-label={`Quitar ${item.name}`}
                  disabled={sending}
                  onClick={() => onRemove(item.id)}
                  className="absolute -top-2 -right-2 grid size-7 place-items-center rounded-full border border-line bg-card hover:bg-hover"
                >
                  <X size={14} aria-hidden />
                </button>
              </li>
            ))}
            {preparing > 0 && (
              <li role="status" aria-label="Preparando el adjunto" className="grid size-20 place-items-center rounded-lg border border-line text-soft">
                <LoaderCircle size={18} className="animate-spin" aria-hidden />
              </li>
            )}
          </ul>
        )}
        {(problem || (images.length > 0 && !sees)) && (
          <p role="alert" className="px-2 pb-2 text-sm text-warn">
            {problem ?? (canRedesign ? "El modelo no puede ver la foto, pero Nova sí puede rediseñarla" :
              <>
                El modelo que usa Nova no entiende imágenes.{" "}
                <button type="button" className="underline" onClick={() => setView("settings")}>
                  Cambiarlo en Ajustes
                </button>
              </>
            )}
          </p>
        )}
        {paths.length > 0 && (
          <ul aria-label="Archivos y carpetas" className="flex flex-wrap gap-2 px-1 pt-1 pb-2">
            {paths.map((path) => (
              <li key={path} title={path} className="flex max-w-full items-center rounded-lg border border-line pl-3 text-sm">
                <span className="truncate">{path.split(/[\\/]/).filter(Boolean).at(-1) ?? path}</span>
                <IconButton label={`Quitar ${path}`} onClick={() => setPaths(paths.filter((other) => other !== path))}>
                  <X size={16} />
                </IconButton>
              </li>
            ))}
          </ul>
        )}
        {(screenHow === "elements" || screenHow === "none") && (
          <p role="status" className="px-2 pb-2 text-sm text-soft">
            {screenHow === "elements"
              ? "Tu modelo no ve imágenes: Nova le leerá los botones y textos. En algunos programas no funciona."
              : "Para manejar la pantalla hace falta un modelo que vea imágenes."}
          </p>
        )}
        <div className="flex items-end gap-0.5">
          <input
            ref={picker}
            type="file"
            multiple
            hidden
            onChange={({ currentTarget: input }) => {
              const files = [...(input.files ?? [])];
              // Permite volver a elegir el mismo archivo.
              input.value = "";
              void onAdd(files);
            }}
          />
          <AttachMenu
            here={here}
            full={attachments.length + preparing >= MAX_ATTACHMENTS}
            onAttach={() => picker.current?.click()}
            onPick={(folders) => void pick(folders)}
          />
          <textarea
            ref={box}
            rows={1}
            value={text}
            aria-label="Mensaje"
            placeholder={screenHow ? "¿Qué hago en la pantalla?" : "Escribe a Nova"}
            onChange={(event) => setText(event.target.value)}
            onPaste={(event) => {
              const files = [...event.clipboardData.files];
              const { types } = event.clipboardData;
              // Word y Excel copian el texto con formato y además una imagen de él.
              if (files.length === 0 || (types.includes("text/plain") && types.includes("text/html"))) return;
              event.preventDefault();
              void onAdd(files);
            }}
            onKeyDown={(event) => {
              const touch = window.matchMedia("(pointer: coarse)").matches;
              if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing && !touch) {
                event.preventDefault();
                void send();
              }
            }}
            className="block min-w-0 flex-1 resize-none bg-transparent px-2 py-2.5 leading-6 outline-none placeholder:text-soft"
          />
          <ScreenButton onReady={() => box.current?.focus()} />
          {runId ? (
            <Button className="min-h-11 rounded-full" icon={<Square size={14} fill="currentColor" aria-hidden />} onClick={() => cancelRun(runId)}>
              Parar
            </Button>
          ) : (
            <button
              type="submit"
              aria-label="Enviar"
              disabled={(!text.trim() && attachments.length === 0 && paths.length === 0) || preparing > 0 || sending || noModel || problem !== null}
              className="grid size-11 shrink-0 place-items-center rounded-full bg-fill text-fill-ink hover:opacity-90 disabled:bg-hover disabled:text-soft"
            >
              {sending ? <LoaderCircle size={20} className="animate-spin" /> : <ArrowUp size={20} />}
            </button>
          )}
        </div>
      </div>
    </form>
  );
}

/** Un solo sitio para adjuntar. En otro dispositivo solo hay una opción y se abre directamente. */
function AttachMenu({ here, full, onAttach, onPick }: {
  here: boolean;
  full: boolean;
  onAttach: () => void;
  onPick: (folders: boolean) => void;
}) {
  const [open, setOpen] = useState(false);
  const area = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const outside = (event: PointerEvent) => !area.current?.contains(event.target as Node) && setOpen(false);
    const escape = (event: KeyboardEvent) => event.key === "Escape" && setOpen(false);
    window.addEventListener("pointerdown", outside);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("pointerdown", outside);
      window.removeEventListener("keydown", escape);
    };
  }, [open]);

  const option = (icon: ReactNode, title: string, hint: string, action: () => void, disabled = false) => (
    <button
      type="button"
      disabled={disabled}
      onClick={() => {
        setOpen(false);
        action();
      }}
      className="flex w-full items-start gap-3 rounded-lg px-3 py-2.5 text-left hover:bg-hover disabled:opacity-40"
    >
      <span className="mt-0.5 text-soft">{icon}</span>
      <span>
        <span className="block text-sm font-medium">{title}</span>
        <span className="block text-sm text-soft">{hint}</span>
      </span>
    </button>
  );

  return (
    <div ref={area} className="relative">
      <IconButton
        label="Adjuntar"
        className="size-11 rounded-full"
        disabled={!here && full}
        aria-expanded={here ? open : undefined}
        onClick={() => (here ? setOpen(!open) : onAttach())}
      >
        <Plus size={22} aria-hidden />
      </IconButton>
      {open && (
        <div className="absolute bottom-full left-0 z-20 mb-3 w-80 max-w-[85vw] rounded-xl border border-line bg-card p-1.5 shadow-lift">
          {option(<Paperclip size={18} aria-hidden />, "Imágenes o archivos", "Nova recibe una copia y los lee", onAttach, full)}
          {option(<FileIcon size={18} aria-hidden />, "Archivos de este ordenador", "El agente trabaja con los originales", () => onPick(false))}
          {option(<Folder size={18} aria-hidden />, "Una carpeta de este ordenador", "El agente trabaja con lo que hay dentro", () => onPick(true))}
        </div>
      )}
    </div>
  );
}

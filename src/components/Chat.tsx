import { ArrowUp, FileText, LoaderCircle, OctagonX, Square } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api } from "../lib/api";
import type { ChatMessage, ComputerFrame } from "../lib/protocol";
import { buildTrees, segments, type TreeNode } from "../lib/state";
import { useStore } from "../store";
import { AgentTree } from "./AgentTree";
import { kindNames } from "./Artifact";
import { InterventionCard } from "./Interventions";
import { Markdown } from "./Markdown";
import { Button } from "./ui";

const NO_MESSAGES: ChatMessage[] = [];

export function Chat() {
  const conversationId = useStore((state) => state.conversationId);
  const messages = useStore((state) => (conversationId ? state.brain.messages[conversationId] : undefined)) ?? NO_MESSAGES;
  const nodes = useStore((state) => state.brain.nodes);
  const interventions = useStore((state) => state.brain.interventions);
  const activeRuns = useStore((state) => state.brain.activeRuns);
  const frame = useStore((state) => state.brain.frame);
  const scroller = useRef<HTMLDivElement>(null);
  const following = useRef(true);

  const trees = useMemo(
    () => new Map(buildTrees(Object.values(nodes).filter((node) => node.conversation_id === conversationId)).map((tree) => [tree.node.run_id, tree])),
    [nodes, conversationId],
  );
  const waiting = interventions.filter((item) => item.conversation_id === conversationId);
  const running = messages.findLast((message) => message.run_id && activeRuns.includes(message.run_id))?.run_id ?? null;

  useEffect(() => {
    following.current = true;
  }, [conversationId]);
  useLayoutEffect(() => {
    if (following.current && scroller.current) scroller.current.scrollTop = scroller.current.scrollHeight;
  }, [messages, trees, waiting.length, frame]);

  return (
    <div className="flex h-full min-w-0 flex-col">
      <div
        ref={scroller}
        onScroll={({ currentTarget: box }) => {
          following.current = box.scrollHeight - box.scrollTop - box.clientHeight < 80;
        }}
        className="min-h-0 flex-1 overflow-y-auto"
      >
        {messages.length === 0 ? (
          <div className="mx-auto flex h-full max-w-3xl flex-col justify-center px-5">
            <h1 className="font-serif text-3xl">{conversationId ? "Cargando la conversación…" : "¿En qué trabajamos?"}</h1>
          </div>
        ) : (
          <div className="mx-auto max-w-3xl space-y-7 px-5 py-6">
            {messages.map((message) => (
              <Message
                key={message.id}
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
      <Composer runId={running} />
    </div>
  );
}

function Message({ message, live, tree }: { message: ChatMessage; live: boolean; tree?: TreeNode }) {
  const parts = useMemo(() => segments(message.content), [message.content]);
  if (message.role === "user") {
    return <div className="ml-auto w-fit max-w-[85%] rounded-2xl bg-hover px-4 py-2.5 break-words whitespace-pre-wrap">{message.content}</div>;
  }
  return (
    <article className="space-y-4">
      {tree && (
        <div className="border-y border-line py-1">
          <AgentTree tree={tree} />
        </div>
      )}
      {parts.map((part, index) =>
        part.kind === "text" ? <Markdown key={index} text={part.text} /> : <ArtifactLink key={index} id={part.id} />,
      )}
      {live && parts.length === 0 && !tree && (
        <p role="status" className="flex items-center gap-2 text-soft">
          <LoaderCircle size={16} className="animate-spin" aria-hidden /> Pensando…
        </p>
      )}
      {message.error && <p role="alert" className="text-sm text-bad">{message.error}</p>}
    </article>
  );
}

function ArtifactLink({ id }: { id: string }) {
  const artifact = useStore((state) => state.brain.artifacts[id]);
  const writing = useStore((state) => state.brain.writing.includes(id));
  const openArtifact = useStore((state) => state.openArtifact);
  if (!artifact) return null;
  return (
    <button
      type="button"
      onClick={() => openArtifact(id)}
      className="flex w-full max-w-md items-center gap-3 rounded-xl border border-line bg-card px-4 py-3 text-left hover:bg-hover"
    >
      {writing ? <LoaderCircle size={20} className="shrink-0 animate-spin text-accent" aria-hidden /> : <FileText size={20} className="shrink-0 text-accent" aria-hidden />}
      <span className="min-w-0">
        <span className="block truncate font-medium">{artifact.title}</span>
        <span className="block text-sm text-soft">{writing ? "Escribiendo…" : `${kindNames[artifact.kind]}. Ábrelo aquí`}</span>
      </span>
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
            className="absolute size-6 -translate-1/2 rounded-full border-2 border-white bg-accent/50"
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

function Composer({ runId }: { runId: string | null }) {
  const mode = useStore((state) => state.mode);
  const setMode = useStore((state) => state.setMode);
  const sendChat = useStore((state) => state.sendChat);
  const cancelRun = useStore((state) => state.cancelRun);
  // Hasta que llega el estado del Nodo Cerebro no se sabe si hay modelo.
  const noModel = useStore((state) => state.brain.nodeName !== "" && state.brain.engine.state === "unconfigured");
  const downloading = useStore((state) => Object.values(state.brain.downloads).some((item) => !item.done));
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const box = useRef<HTMLTextAreaElement>(null);

  useLayoutEffect(() => {
    if (!box.current) return;
    box.current.style.height = "auto";
    box.current.style.height = `${Math.min(box.current.scrollHeight, 220)}px`;
  }, [text]);

  const send = async () => {
    const message = text.trim();
    if (!message || sending || runId || noModel) return;
    setSending(true);
    if (await sendChat(message)) setText("");
    setSending(false);
  };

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
          <Button onClick={() => useStore.setState({ view: "settings", findingModels: !downloading })}>
            {downloading ? "Ver la descarga" : "Elegir modelo"}
          </Button>
        </div>
      )}
      <div className="mx-auto mb-3 max-w-3xl rounded-2xl border border-line bg-card p-2 focus-within:border-soft">
        <textarea
          ref={box}
          rows={1}
          value={text}
          aria-label="Mensaje"
          placeholder={mode === "agent" ? "Dale un objetivo a Nova" : "Escribe a Nova"}
          onChange={(event) => setText(event.target.value)}
          onKeyDown={(event) => {
            const touch = window.matchMedia("(pointer: coarse)").matches;
            if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing && !touch) {
              event.preventDefault();
              void send();
            }
          }}
          className="block w-full resize-none bg-transparent px-2.5 py-2 outline-none placeholder:text-soft"
        />
        <div className="flex items-center justify-between gap-2">
          <div role="radiogroup" aria-label="Modo" className="flex rounded-lg bg-side p-0.5">
            {(["chat", "agent"] as const).map((option) => (
              <button
                key={option}
                type="button"
                role="radio"
                aria-checked={mode === option}
                onClick={() => setMode(option)}
                className={`min-h-9 rounded-md px-3 text-sm ${mode === option ? "bg-card font-medium" : "text-soft"}`}
              >
                {option === "chat" ? "Chat" : "Agente"}
              </button>
            ))}
          </div>
          {runId ? (
            <Button variant="secondary" icon={<Square size={14} fill="currentColor" aria-hidden />} onClick={() => cancelRun(runId)}>
              Parar
            </Button>
          ) : (
            <button
              type="submit"
              aria-label="Enviar"
              disabled={!text.trim() || sending || noModel}
              className="grid size-10 place-items-center rounded-lg bg-accent text-accent-ink disabled:opacity-40"
            >
              {sending ? <LoaderCircle size={18} className="animate-spin" /> : <ArrowUp size={18} />}
            </button>
          )}
        </div>
      </div>
    </form>
  );
}

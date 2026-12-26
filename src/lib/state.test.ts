import { chatStatus, mainChat, projectSummary } from "./projects";
import { describe, expect, it } from "vitest";
import { imageSource } from "../components/Artifact";
import { fileName, originalImage } from "./names";
import { withPaths } from "../components/Chat";
import type { AgentNode, ChatMessage, ServerEvent, Snapshot } from "./protocol";
import { answerText, buildTrees, emptyBrain, grouped, reduce, segments } from "./state";

const at = "2026-12-24T10:00:00Z";
const play = (...events: ServerEvent[]) => events.reduce(reduce, emptyBrain);

function message(patch: Partial<ChatMessage> = {}): ChatMessage {
  return { id: "m", conversation_id: "c", role: "assistant", content: "", run_id: "r", error: null, created_at: at, ...patch };
}

function node(id: string, parent_id: string | null, started_at = at): AgentNode {
  return {
    id, parent_id, started_at, run_id: "r", conversation_id: "c", depth: 0, goal: id, status: "running",
    engine: "", steps: [], result: null, finished_at: null,
  };
}

describe("Proyectos", () => {
  const project = { id: "p", name: "Viaje", goal: "", instructions: "", created_at: at, updated_at: at };
  const chat = { id: "c", project_id: "p", title: "Ruta", updated_at: at };

  it("actualiza sin duplicar, ignora eventos desconocidos y deja sueltas las conversaciones", () => {
    const state = play(
      { type: "project_upserted", project },
      { type: "project_upserted", project: { ...project, goal: "Llegar a Roma" } },
      { type: "conversation_upserted", conversation: chat },
    );
    expect(state.projects).toEqual([{ ...project, goal: "Llegar a Roma" }]);
    expect(reduce(state, { type: "futuro" } as unknown as ServerEvent)).toBe(state);
    const removed = reduce(state, { type: "project_deleted", project_id: "p" });
    expect(removed.projects).toEqual([]);
    expect(removed.conversations[0]?.project_id).toBeNull();
  });

  it("distingue la cola, la ejecución, las preguntas y el resultado del último objetivo", () => {
    expect(chatStatus(emptyBrain, chat)).toBeUndefined();
    expect(chatStatus(emptyBrain, { ...chat, task: "queued" })).toBe("Sin empezar");
    const running = play({ type: "message_started", message: message() });
    expect(chatStatus(running, chat)).toBe("Trabajando");
    const waiting = reduce(running, { type: "intervention_requested", intervention: {
      id: "i", node_id: "n", conversation_id: "c", run_id: "r", kind: "question",
      question: "¿Cuándo?", options: [], detail: null, created_at: at,
    } });
    const brain = { ...waiting, conversations: [chat, { ...chat, id: "x", project_id: "otro" }] };
    expect(projectSummary(brain, "p")).toMatchObject({ active: true, status: "Te espera" });
    expect(projectSummary(brain, "otro").active).toBe(false);
    // El chat general no cuenta como hilo, pero sí se nota si trabaja.
    const general = { ...waiting, conversations: [{ ...chat, main: true }, { ...chat, id: "y" }] };
    expect(projectSummary(general, "p").threads.map(({ chat }) => chat.id)).toEqual(["y"]);
    expect(projectSummary(general, "p").active).toBe(true);
    expect(mainChat(general, "p")?.id).toBe("c");
    expect(mainChat(brain, "p")).toBeUndefined();
    const root = node("n", null);
    expect(chatStatus({ ...emptyBrain, nodes: { n: { ...root, status: "failed" } } }, chat)).toBe("Ha fallado");
    expect(chatStatus({ ...emptyBrain, nodes: { n: { ...root, status: "succeeded" } } }, chat)).toBe("Hecho");
  });
});

describe("reduce", () => {
  it("une los tokens y deja el texto definitivo", () => {
    const streaming = play(
      { type: "message_started", message: message() },
      { type: "token_delta", conversation_id: "c", message_id: "m", delta: "Ho" },
      { type: "token_delta", conversation_id: "c", message_id: "m", delta: "la" },
    );
    expect(streaming.messages.c?.[0]?.content).toBe("Hola");
    expect(streaming.activeRuns).toEqual(["r"]);

    const done = [
      { type: "message_completed", message: message({ content: "Hola." }) },
      { type: "run_finished", run_id: "r", status: "succeeded" },
    ].reduce((state, event) => reduce(state, event as ServerEvent), streaming);
    expect(done.messages.c).toHaveLength(1);
    expect(done.messages.c?.[0]?.content).toBe("Hola.");
    expect(done.activeRuns).toEqual([]);
  });

  it("ignora tokens de mensajes que no conoce", () => {
    expect(play({ type: "token_delta", conversation_id: "x", message_id: "y", delta: "z" })).toEqual(emptyBrain);
  });

  it("escribe artefactos en directo", () => {
    const artifact = { id: "a", conversation_id: "c", title: "Página", kind: "html" as const, language: null, content: "", updated_at: at };
    const writing = play({ type: "artifact_started", artifact }, { type: "artifact_delta", artifact_id: "a", delta: "<p>" });
    expect(writing.artifacts.a?.content).toBe("<p>");
    expect(writing.writing).toEqual(["a"]);
    expect(reduce(writing, { type: "artifact_completed", artifact }).writing).toEqual([]);
  });

  it("un estado completo cierra lo que ya no está en marcha", () => {
    const snapshot: Snapshot = {
      protocol_version: 1, node_name: "PC", conversations: [], nodes: [], interventions: [], alerts: [], accounts: [],
      engine: emptyBrain.engine, watcher: emptyBrain.watcher, active_runs: [],
    };
    const state = play({ type: "message_started", message: message() }, { type: "snapshot", snapshot });
    expect(state.activeRuns).toEqual([]);
    expect(state.revision).toBe(1);
    expect(state.messages.c).toHaveLength(1);
  });
});

describe("buildTrees", () => {
  it("anida los subobjetivos aunque lleguen desordenados", () => {
    const [newest, oldest] = buildTrees([
      node("nieto", "hijo", "2026-12-24T10:02:00Z"),
      node("hijo", "raíz", "2026-12-24T10:01:00Z"),
      node("otra", null, "2026-12-24T11:00:00Z"),
      node("raíz", null),
    ]);
    expect(newest?.node.id).toBe("otra");
    expect(oldest?.children[0]?.children[0]?.node.id).toBe("nieto");
  });
});

describe("segments", () => {
  it("separa texto y artefactos", () => {
    expect(segments("Aquí va:\n[[artifact:a-1]]\n")).toEqual([
      { kind: "text", text: "Aquí va:\n" },
      { kind: "artifact", id: "a-1" },
    ]);
  });
});

describe("fileName", () => {
  it("da una extensión útil y un nombre válido en Windows", () => {
    expect(fileName({ title: "a/b: c", kind: "code", language: "Rust" })).toBe("a-b- c.rs");
    expect(fileName({ title: "main.py", kind: "code", language: null })).toBe("main.py");
    expect(fileName({ title: "Informe", kind: "document", language: null })).toBe("Informe.md");
  });
});

describe("imágenes y archivos", () => {
  it("solo enseña imágenes preparadas por Nova", () => {
    const content = "data:image/jpeg;base64,AA";
    expect(imageSource({ kind: "image", content })).toBe(content);
    expect(imageSource({ kind: "image", content: "https://x.com/a.png" })).toBeNull();
    expect(imageSource({ kind: "image", content: "data:image/svg+xml;base64,AA" })).toBeNull();
    expect(fileName({ title: "foto.webp", kind: "image", language: null, content })).toBe("foto.jpg");
  });

  it("guarda la imagen original con su formato, no la copia del chat", () => {
    const content = "data:image/jpeg;base64,AA";
    const made = { title: "Búho nevado", kind: "image" as const, language: null, content, path: "/nova/Imágenes/Búho-1.PNG" };
    expect(originalImage(made)).toBe("png");
    expect(fileName(made, originalImage(made))).toBe("Búho nevado.png");
    expect(originalImage({ kind: "image", path: undefined })).toBeUndefined();
    expect(originalImage({ kind: "code", path: "/a/logo.png" })).toBeUndefined();
  });

  it("no enseña la ruta de una imagen que ya se ve", () => {
    const clean = (text: string) => segments(text).map((part) => (part.kind === "text" ? part.text : part.id));
    const path = "/Users/ana/Library/Application Support/com.nova.brain/workspace/Imágenes/Búho (1)-3f.png";
    expect(clean(`[[artifact:a]]\n\n![Búho en la nieve](${path})`)).toEqual(["a"]);
    expect(clean(`Aquí está. ![Búho](<C:\\Nova\\Búho.PNG> "Búho") ¿Otra?`)).toEqual(["Aquí está.  ¿Otra?"]);
    expect(clean("Listo.\n![Búho](/Users/ana/Lib")).toEqual(["Listo.\n"]);
    for (const kept of ["![a](https://x.com/a.png)", "Usa `![a](a.png)`.", "```md\n![a](a.png)\n```", "¡Hola! [a](/a.png)"]) {
      expect(clean(kept)).toEqual([kept]);
    }
  });

  it("escribe las rutas en el mensaje", () => {
    expect(withPaths("Resume", [])).toBe("Resume");
    expect(withPaths("Resume", ["/a/b.pdf"])).toBe("Resume\n\nArchivos y carpetas que te doy:\n- /a/b.pdf");
  });
});

describe("grouped", () => {
  it("junta los artefactos seguidos", () => {
    expect(grouped(segments("Hecho\n\n[[artifact:a]]\n\n[[artifact:b]]\n\nfin [[artifact:c]]"))).toEqual([
      { kind: "text", text: "Hecho\n\n" },
      { kind: "artifacts", ids: ["a", "b"] },
      { kind: "text", text: "\n\nfin " },
      { kind: "artifacts", ids: ["c"] },
    ]);
  });
});

describe("answerText", () => {
  it("copia el texto sin las marcas de los archivos", () => {
    expect(answerText("Hecho:\n\n[[artifact:a]]\n\nRevísalo.")).toBe("Hecho:\n\nRevísalo.");
    expect(answerText("[[artifact:a]]")).toBe("");
  });
});

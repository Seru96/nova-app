import { describe, expect, it } from "vitest";
import { answerModes, deviceOfRun, engineOfRun, answerer, neverSent, onlyDevice } from "./device";
import type { AnswerMode, ConnectionState, Conversation, DeviceState, Snapshot } from "./protocol";
import { emptyBrain, reduce } from "./state";

const online: ConnectionState = { state: "connected", mode: "remote", url: "" };
const offline: ConnectionState = { state: "reconnecting", error: "" };
const device = (mode: AnswerMode, available = true): DeviceState => ({
  mode,
  status: { device: "iPhone", available, detail: null, model: "", context_size: 4096 },
  conversations: [],
});
const chat = (id: string, day: number, on_device?: boolean): Conversation => ({
  id, title: id, updated_at: `2026-12-${day}T10:00:00Z`, ...(on_device && { on_device }),
});

describe("answerer", () => {
  it("en automático solo recurre al móvil sin conexión y si puede", () => {
    expect(answerer(online, device("auto"))).toBe("computer");
    expect(answerer(offline, device("auto"))).toBe("device");
    expect(answerer(offline, device("auto", false))).toBe("computer");
  });

  it("respeta lo que ha elegido el usuario", () => {
    expect(answerer(offline, device("computer"))).toBe("computer");
    expect(answerer(online, device("device"))).toBe("device");
    expect(answerer(offline, null)).toBe("computer");
  });
});

it("solo repite aquí lo que el ordenador no ha recibido", () => {
  expect(neverSent("Sin conexión con el Nodo Cerebro: refused")).toBe(true);
  expect(neverSent("El Nodo Cerebro no ha terminado de contestar: timeout")).toBe(false);
});

it("al volver el ordenador no se pierde lo que sigue en el móvil", () => {
  const before = { ...emptyBrain, conversations: [chat("aquí", 24, true)], activeRuns: ["device-iphone-1", "pc"] };
  const snapshot = { conversations: [chat("allí", 25), chat("aquí", 20)], nodes: [], active_runs: [] } as unknown as Snapshot;
  const after = reduce(before, { type: "snapshot", snapshot });
  expect(after.conversations.map((item) => item.id)).toEqual(["allí", "aquí"]);
  expect(after.conversations[1]?.on_device).toBe(true);
  expect(after.activeRuns).toEqual(["device-iphone-1"]);
  expect(onlyDevice(after).conversations.map((item) => item.id)).toEqual(["aquí"]);
});

it("al elegir el móvil conserva solo el chat abierto del ordenador con sus mensajes y artefactos", () => {
  const message = {
    id: "m", conversation_id: "a", role: "assistant" as const, content: "[[artifact:x]]",
    run_id: null, error: null, created_at: "",
  };
  const artifact = {
    id: "x", conversation_id: "a", title: "Texto", kind: "document" as const,
    language: null, content: "Hola", updated_at: "",
  };
  const after = onlyDevice({
    ...emptyBrain,
    conversations: [chat("a", 24), chat("b", 25)],
    messages: { a: [message], b: [{ ...message, id: "n", conversation_id: "b" }] },
    artifacts: { x: artifact, y: { ...artifact, id: "y", conversation_id: "b" } },
  }, "a");
  expect(after.conversations).toEqual([chat("a", 24)]);
  expect(after.messages).toEqual({ a: [message] });
  expect(after.artifacts).toEqual({ x: artifact });
});

it.each(["apple", "chatgpt", "claude", "openai", "gemini", "local"])("identifica %s incluso en mensajes sincronizados", (engine) => {
  for (const device of ["iPhone", "iPad"]) {
    const id = `device-${device.toLowerCase()}-${engine === "apple" ? "" : engine + "-"}83b4-cdef`;
    expect(deviceOfRun(id)).toBe(device);
    expect(engineOfRun(id)).toBe(engine);
  }
});

it("mantiene los identificadores antiguos", () => {
  expect(engineOfRun("device-iphone-123")).toBe("apple");
  expect(engineOfRun("device-ipad-abc")).toBe("apple");
});

it("solo avisa de que se envía por internet cuando es verdad", () => {
  const only = answerModes.find((item) => item.value === "device")!;
  expect(only.description("iPhone", "claude")).toContain("por internet");
  for (const engine of ["apple", "local"] as const) expect(only.description("iPhone", engine)).toContain("Todo se queda en el iPhone");
});

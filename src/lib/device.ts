import type { AnswerMode, ConnectionState, DeviceEngine, DeviceState } from "./protocol";
import { type BrainState, emptyBrain } from "./state";

/** Quién contesta al próximo mensaje. En el escritorio, siempre el Nodo Cerebro. */
export function answerer(connection: ConnectionState | null, device: DeviceState | null): "computer" | "device" {
  if (!device || device.mode === "computer") return "computer";
  if (device.mode === "device") return "device";
  return connection?.state === "connected" || !device.status.available ? "computer" : "device";
}

/** Respuestas del modelo del iPhone o el iPad, también las que ya están en el ordenador. */
export function isDeviceRun(runId: string | null): runId is string {
  return runId?.startsWith("device-") ?? false;
}

export const providers = { apple: "Apple", claude: "Claude", openai: "OpenAI", gemini: "Gemini", chatgpt: "ChatGPT", local: "tu modelo" };

/** Lo que se escribe sale del dispositivo. */
export function isCloud(engine: DeviceEngine): boolean {
  return engine !== "apple" && engine !== "local";
}

/** Una imagen creada en el propio dispositivo. */
export function isDeviceImage(runId: string | null | undefined): boolean {
  return /^device-(?:iphone|ipad)-images-/.test(runId ?? "");
}

export function engineOfRun(runId: string): DeviceEngine {
  const match = /^device-(?:iphone|ipad)-(chatgpt|claude|openai|gemini|local)-/.exec(runId);
  return (match?.[1] as DeviceEngine | undefined) ?? "apple";
}

export function deviceOfRun(runId: string): string {
  return runId.startsWith("device-ipad-") ? "iPad" : "iPhone";
}

/** La petición no llegó a salir: se puede contestar aquí sin riesgo de que el ordenador también lo haga. */
export function neverSent(error: unknown): boolean {
  return typeof error === "string" && error.startsWith("Sin conexión con el Nodo Cerebro");
}

/** Sin ordenador solo queda lo que vive en este dispositivo y, si se sigue aquí, la conversación `keep`. */
export function onlyDevice(brain: BrainState, keep?: string | null): BrainState {
  const conversations = brain.conversations.filter((conversation) => conversation.on_device || conversation.id === keep);
  return {
    ...emptyBrain,
    conversations,
    messages: Object.fromEntries(conversations.map(({ id }) => [id, brain.messages[id] ?? []])),
    artifacts: Object.fromEntries(Object.entries(brain.artifacts).filter(([, item]) => item.conversation_id === keep)),
    activeRuns: brain.activeRuns.filter(isDeviceRun),
  };
}

export const answerModes: { value: AnswerMode; label: string; description: (device: string, engine: DeviceEngine) => string }[] = [
  {
    value: "auto",
    label: "Automático",
    description: (device, engine) => `Contesta tu ordenador. Sin conexión con él, contesta ${providers[engine]} desde el ${device}. Cuando vuelva, la conversación pasa al ordenador.`,
  },
  {
    value: "device",
    label: "Solo este dispositivo",
    description: (device, engine) => isCloud(engine)
      ? `El ${device} envía la conversación a ${providers[engine]} por internet. Solo pasa al ordenador si la sigues allí.`
      : `Todo se queda en el ${device}, sin conectarse al ordenador. Una conversación solo pasa a él si la sigues allí más adelante.`,
  },
  {
    value: "computer",
    label: "Solo el ordenador",
    description: () => "Sin conexión, Nova espera a que vuelva.",
  },
];

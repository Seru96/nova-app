import { Cpu } from "lucide-react";
import { answerModes, answerer } from "../lib/device";
import type { AnswerMode } from "../lib/protocol";
import { useStore } from "../store";
import { Section } from "./ui";

/** Elegir quién contesta. Solo existe en iPhone y iPad. */
export function DeviceModelSection() {
  const device = useStore((state) => state.device);
  const setAnswerMode = useStore((state) => state.setAnswerMode);
  if (!device) return null;
  const { status, mode } = device;
  const blocked = (value: AnswerMode) => value === "device" && !status.available && mode !== "device";
  return (
    <Section
      title="Quién contesta"
      hint={`El modelo de Apple Intelligence del ${status.device} funciona sin conexión, pero es más limitado: recuerda menos conversación y no puede manejar tu ordenador, leer tu correo ni usar el modo Agente.`}
    >
      <fieldset className="space-y-3">
        <legend className="sr-only">Quién contesta</legend>
        {answerModes.map((option) => (
          <label key={option.value} className={`flex items-start gap-3 ${blocked(option.value) ? "opacity-50" : ""}`}>
            <input
              type="radio"
              name="answer-mode"
              checked={mode === option.value}
              disabled={blocked(option.value)}
              onChange={() => void setAnswerMode(option.value)}
              className="mt-1 size-4 shrink-0 accent-accent"
            />
            <span>
              <span className="block text-sm font-medium">{option.label}</span>
              <span className="block text-sm text-soft">{option.description(status.device)}</span>
            </span>
          </label>
        ))}
      </fieldset>
      <p role="status" className={`text-sm ${status.available ? "text-soft" : "text-bad"}`}>
        {status.available ? `Modelo del ${status.device}: ${status.model}, listo.` : status.detail}
      </p>
    </Section>
  );
}

/** Ajustes sin ordenador: los demás viven en él. */
export function DeviceSettings() {
  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto max-w-2xl space-y-6 px-4 py-6 sm:px-6">
        <h1 className="text-2xl font-semibold tracking-tight">Ajustes</h1>
        <DeviceModelSection />
        <p className="text-sm text-soft">Los demás ajustes están en tu ordenador y aparecen al conectarte a él.</p>
      </div>
    </div>
  );
}

/** Una línea siempre visible junto al mensaje: qué modelo va a contestar. */
export function Answering() {
  const device = useStore((state) => state.device);
  const connection = useStore((state) => state.connection);
  const nodeName = useStore((state) => state.brain.nodeName);
  const engine = useStore((state) => state.brain.engine.engine);
  if (!device) return null;
  const { status } = device;
  if (answerer(connection, device) === "device") {
    return (
      <p role="status" className="flex items-start justify-center gap-1.5 px-2 pt-1.5 text-center text-xs text-soft">
        <Cpu size={14} className="mt-px shrink-0 text-accent" aria-hidden />
        {status.available
          ? `Contesta este ${status.device}, con el modelo de Apple. Es más limitado y no puede usar tu ordenador ni tu correo.`
          : status.detail}
      </p>
    );
  }
  if (connection?.state !== "connected") return null;
  return (
    <p role="status" className="px-2 pt-1.5 text-center text-xs text-soft">
      Contesta {[nodeName || "tu ordenador", engine].filter(Boolean).join(", con ")}
    </p>
  );
}

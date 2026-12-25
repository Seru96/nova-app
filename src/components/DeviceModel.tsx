import { Cpu } from "./icons";
import { answerModes, answerer, isCloud, providers } from "../lib/device";
import { DeviceCloud, ManageUsage } from "./DeviceCloud";
import { DeviceImages } from "./DeviceImages";
import { DeviceOwnModels } from "./DeviceOwnModels";
import { api } from "../lib/api";
import { useStore } from "../store";
import { Section } from "./ui";

/** Elegir quién contesta. Solo existe en iPhone y iPad. */
export function DeviceModelSection() {
  const device = useStore((state) => state.device);
  const setAnswerMode = useStore((state) => state.setAnswerMode);
  if (!device) return null;
  const { status, mode } = device;
  const engine = device.cloud?.engine ?? "apple";
  return (
    <>
      <Section
        title="Quién contesta"
        hint={isCloud(engine) ? `${providers[engine]} necesita internet. Sin tu ordenador no puede leer tu correo, usar archivos ni trabajar como agente.` : engine === "local" ? `Tu modelo funciona dentro del ${status.device}, sin conexión. No puede manejar tu ordenador, leer tu correo ni trabajar como agente.` : `El modelo de Apple Intelligence del ${status.device} funciona sin conexión, pero es más limitado: recuerda menos conversación y no puede manejar tu ordenador, leer tu correo ni trabajar como agente.`}
      >
        <fieldset className="space-y-3">
          <legend className="sr-only">Quién contesta</legend>
          {answerModes.map((option) => (
            <label key={option.value} className="flex items-start gap-3">
              <input
                type="radio"
                name="answer-mode"
                checked={mode === option.value}
                onChange={() => void setAnswerMode(option.value)}
                className="mt-1 size-4 shrink-0 accent-accent"
              />
              <span>
                <span className="block text-sm font-medium">{option.label}</span>
                <span className="block text-sm text-soft">{option.description(status.device, engine)}</span>
              </span>
            </label>
          ))}
        </fieldset>
        <p role="status" className={`text-sm ${status.available ? "text-soft" : "text-bad"}`}>
          {status.available ? `${engine === "local" ? "Tu modelo" : providers[engine]} en el ${status.device}: ${status.model}, listo.` : status.detail}
        </p>
        {device.cloud?.apple.available && engine !== "apple" && (
          <button type="button" className="text-sm text-accent" onClick={() => void useStore.getState().attempt(async () => {
            await api.deviceChoose("apple");
            await useStore.getState().refreshDevice();
          })}>Usar el modelo de Apple</button>
        )}
      </Section>
      {device.cloud?.local && <DeviceOwnModels cloud={device.cloud} local={device.cloud.local} />}
      {device.images && <DeviceImages images={device.images} device={status.device} />}
      {device.cloud && <DeviceCloud cloud={device.cloud} />}
    </>
  );
}

/** Aviso junto al mensaje cuando contesta el propio dispositivo. */
export function Answering() {
  const device = useStore((state) => state.device);
  const connection = useStore((state) => state.connection);
  if (!device || answerer(connection, device) !== "device") return null;
  const { status } = device;
  const engine = device.cloud?.engine ?? "apple";
  if (isCloud(engine) && status.available) return (
    <p role="status" className="px-2 pt-1.5 text-center text-xs text-soft">
      {engine === "chatgpt" ? <>Usando tu plan de ChatGPT · <ManageUsage /></> : `Contesta ${providers[engine]} por internet.`}
      {engine === "chatgpt" && device.cloud?.account.paused
        ? " · Cuando vuelvas a tener uso disponible, reanuda el plan en Ajustes."
        : " Sin acceso a tu ordenador ni a tu correo."}
    </p>
  );
  return (
    <p role="status" className="flex items-start justify-center gap-1.5 px-2 pt-1.5 text-center text-xs text-soft">
      <Cpu size={14} className="mt-px shrink-0 text-accent" aria-hidden />
      {status.available && engine === "local"
        ? `Contesta ${status.model} en este ${status.device}, sin internet. La primera respuesta tarda más: hay que cargarlo. Si sales de Nova, se para.`
        : status.available
        ? `Contesta este ${status.device}, con el modelo de Apple. Es más limitado y no puede usar tu ordenador ni tu correo.`
        : status.detail}
    </p>
  );
}

import { answerer, providers } from "./device";
import type { ConnectionState, DeviceEngine, DeviceState, ModelChoice } from "./protocol";
import type { BrainState } from "./state";

interface Option {
  model: ModelChoice | null;
  engine?: DeviceEngine;
  /** El modelo guardado en el dispositivo, con `engine: "local"`. */
  local?: string;
  disabled?: boolean;
  name: string;
  checked: boolean;
  details: string[];
}

interface Group {
  title: string;
  options: Option[];
}

export function modelMenu(
  brain: BrainState,
  connection: ConnectionState | null,
  device: DeviceState | null,
  choices: ModelChoice[],
) {
  const connected = connection?.state === "connected";
  // Con 0, el estado del ordenador todavía no ha llegado.
  const outdated = connected && brain.protocol > 0 && brain.protocol < 4;
  const computer = connected && brain.protocol >= 4 && device?.mode !== "device";
  const onDevice = answerer(connection, device) === "device";
  const { engine } = brain;
  const groups: Group[] = [];
  const active = computer ? choices.find((item) => item.active) : undefined;
  const name = onDevice ? device?.status.model : active?.name ?? engine.engine.replace(/^local · /, "");
  const loading = !onDevice && engine.state === "loading";
  const label = (loading ? "Cargando " : "") + (name || "Modelo");

  if (computer) {
    for (const place of ["local", "cloud"] as const) {
      const options = choices.filter((item) => item.place === place).map((model) => {
        const details: string[] = [];
        if (place === "cloud" && model.provider) details.push(model.provider);
        if (place === "local" && model.active) {
          if (engine.state === "loading") details.push("Cargando en la memoria. Puede tardar un poco.");
          if (engine.state === "idle") details.push("Se cargará al enviar un mensaje.");
          if (engine.detail) details.push(engine.detail);
        }
        return { model, name: model.name, checked: !onDevice && model.active, details };
      });
      const title = place === "local" ? `En ${brain.nodeName || "tu ordenador"}` : "En la nube";
      if (options.length) groups.push({ title, options });
    }
  }
  if (device && !outdated) {
    const { status, cloud } = device;
    const apple = cloud?.apple ?? status;
    const current = cloud?.engine ?? "apple";
    const options: Option[] = [{
      model: null,
      engine: "apple",
      name: apple.model || "Apple Intelligence",
      checked: onDevice && current === "apple",
      disabled: !apple.available,
      details: !apple.available && apple.detail ? ["Apple", apple.detail] : ["Apple"],
    }];
    for (const engine of cloud?.configured ?? []) {
      if (!cloud) continue;
      const name = engine === "chatgpt"
        ? cloud.account.models.find((item) => item.slug === cloud.models.chatgpt)?.display_name ?? "ChatGPT"
        : cloud.models[engine];
      options.push({ model: null, engine, name, checked: onDevice && current === engine, details: [providers[engine]] });
    }
    for (const local of cloud?.local?.sources.flatMap((source) => source.models) ?? []) {
      // Los demás salen en Ajustes, con el motivo.
      if (local.problem) continue;
      options.push({
        model: null,
        engine: "local",
        local: local.id,
        name: local.name,
        checked: onDevice && current === "local" && cloud?.models.local === local.id,
        details: ["Tu modelo, sin internet", ...(local.warning ? [local.warning] : [])],
      });
    }
    groups.push({
      title: `En este ${status.device}`,
      options,
    });
  }
  return { groups, label, loading, error: !onDevice && engine.state === "error", outdated, computer };
}

import { answerer } from "./device";
import type { ConnectionState, DeviceState, ModelChoice } from "./protocol";
import type { BrainState } from "./state";

interface Option {
  model: ModelChoice | null;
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
    const { status } = device;
    groups.push({
      title: `En este ${status.device}`,
      options: [{
        model: null,
        name: status.model,
        checked: onDevice,
        details: !status.available && status.detail ? [status.detail] : [],
      }],
    });
  }
  return { groups, label, loading, error: !onDevice && engine.state === "error", outdated, computer };
}

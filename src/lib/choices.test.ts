import { expect, it } from "vitest";
import { modelMenu } from "./choices";
import type { ConnectionState, DeviceState, ModelChoice } from "./protocol";
import { emptyBrain } from "./state";

const brain = { ...emptyBrain, nodeName: "Casa", protocol: 4, engine: { ...emptyBrain.engine, engine: "local · Uno" } };
const online: ConnectionState = { state: "connected", mode: "remote", url: "" };
const device: DeviceState = {
  mode: "auto",
  status: { device: "iPad", model: "Apple", available: true, detail: null, context_size: 4096 },
  conversations: [],
};
const choices: ModelChoice[] = [
  { id: "1", place: "local", name: "Uno local", provider: null, active: true },
  { id: "2", place: "cloud", name: "Dos", provider: "Proveedor", active: false },
];

it("agrupa por lugar y marca el modelo del ordenador", () => {
  const { groups, label } = modelMenu(brain, online, device, choices);
  expect(label).toBe("Uno local");
  expect(groups.map((group) => group.title)).toEqual(["En Casa", "En la nube", "En este iPad"]);
  expect(groups.flatMap((group) => group.options.map((item) => item.checked))).toEqual([true, false, false]);
  expect(groups[1]?.options[0]?.details).toEqual(["Proveedor"]);
});

it("al perder la conexión solo marca el dispositivo", () => {
  const { groups, label } = modelMenu(brain, null, device, choices);
  expect(label).toBe("Apple");
  expect(groups).toHaveLength(1);
  expect(groups[0]?.options[0]?.checked).toBe(true);
});

it("muestra la carga y conserva el aviso del motor", () => {
  const engine = { ...brain.engine, state: "loading" as const, detail: "Aviso" };
  const menu = modelMenu({ ...brain, engine }, online, null, choices);
  expect(menu.label).toBe("Cargando Uno local");
  expect(menu.groups[0]?.options[0]?.details).toEqual(["Cargando en la memoria. Puede tardar un poco.", "Aviso"]);
});

it("usa el nombre del motor mientras espera la lista", () => {
  expect(modelMenu(brain, online, null, []).label).toBe("Uno");
});

it("un ordenador antiguo solo permite mostrar el aviso de actualización", () => {
  const menu = modelMenu({ ...brain, protocol: 3 }, online, device, choices);
  expect(menu).toMatchObject({ outdated: true, computer: false, groups: [] });
});

it.each(["apple", "chatgpt", "claude", "openai", "gemini"] as const)("marca solo %s en el dispositivo", (engine) => {
  const local: DeviceState = {
    ...device, mode: "device",
    cloud: {
      engine, apple: device.status, configured: ["chatgpt", "claude", "openai", "gemini"],
      models: { chatgpt: "g", claude: "c", openai: "o", gemini: "f", local: "" },
      account: { email: null, enabled: true, paused: false, models: [{ slug: "g", display_name: "Plan" }] },
    },
  };
  const options = modelMenu(brain, null, local, []).groups[0]!.options;
  expect(options.map((item) => item.name)).toEqual(["Apple", "Plan", "c", "o", "f"]);
  expect(options.map((item) => item.details[0])).toEqual(["Apple", "ChatGPT", "Claude", "OpenAI", "Gemini"]);
  expect(options.filter((item) => item.checked).map((item) => item.engine)).toEqual([engine]);
});

it("ofrece los modelos guardados en el dispositivo que se pueden usar", () => {
  const model = { size_bytes: 2 ** 31, room: "fits" as const, context: 8192, problem: null, warning: null, away: false, own: false };
  const local: DeviceState = {
    ...device, mode: "device",
    status: { ...device.status, model: "Dos" },
    cloud: {
      engine: "local", apple: device.status, configured: [],
      models: { chatgpt: "g", claude: "c", openai: "o", gemini: "f", local: "b:Dos.gguf" },
      account: { email: null, enabled: false, paused: false, models: [] },
      local: {
        room: 2 ** 32,
        pending: [],
        light: [],
        sources: [
          { id: "nova", name: "Nova", file: false, problem: null, models: [
            { ...model, id: "nova:Uno.gguf", name: "Uno" },
            { ...model, id: "nova:Grande.gguf", name: "Grande", room: "too_big", problem: "No cabe" },
          ] },
          { id: "b", name: "Mios", file: false, problem: null, models: [
            { ...model, id: "b:Dos.gguf", name: "Dos", room: "tight", warning: "Cabe justo" },
          ] },
        ],
      },
    },
  };
  const { groups, label } = modelMenu(brain, null, local, []);
  expect(label).toBe("Dos");
  expect(groups[0]!.options.map((item) => [item.name, item.local, item.checked])).toEqual([
    ["Apple", undefined, false], ["Uno", "nova:Uno.gguf", false], ["Dos", "b:Dos.gguf", true],
  ]);
  expect(groups[0]!.options[2]!.details).toEqual(["Tu modelo, sin internet", "Cabe justo"]);
});

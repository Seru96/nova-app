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

import { expect, it, vi } from "vitest";
import { useStore } from "../store";
import { api } from "./api";
import type { ConnectionState, DeviceState } from "./protocol";
import { screenStatus } from "./screen";
import { emptyBrain } from "./state";

const online: ConnectionState = { state: "connected", mode: "remote", url: "" };
const screen = { mode: "live", how: "vision" } as const;
const engine = { ...emptyBrain.engine, screen };
const device: DeviceState = {
  mode: "auto",
  status: { device: "iPhone", model: "Apple", available: true, detail: null, context_size: 4096 },
  conversations: [],
};

it("el botón solo sale si contesta un ordenador que sabe usar la pantalla", () => {
  expect(screenStatus(online, null, engine)).toBe(screen);
  expect(screenStatus(online, device, engine)).toBe(screen);
  expect(screenStatus(online, { ...device, mode: "device" }, engine)).toBeUndefined();
  expect(screenStatus(null, device, engine)).toBeUndefined();
  expect(screenStatus(online, null, emptyBrain.engine)).toBeUndefined();
});

it("vale para un mensaje: se apaga al enviarlo y sigue encendido si falla", async () => {
  const send = vi.spyOn(api, "sendChat").mockRejectedValueOnce("Falla");
  const state = { connection: online, device: null, conversationId: "c", screen: true };
  useStore.setState(state);
  expect(await useStore.getState().sendChat("Abre el correo", [], [], "chat", true)).toBe(false);
  expect(useStore.getState().screen).toBe(true);
  send.mockResolvedValue({ conversation_id: "c", run_id: null });
  expect(await useStore.getState().sendChat("Abre el correo", [], [], "chat", true)).toBe(true);
  expect(send.mock.lastCall?.[0]).toMatchObject({ screen: true });
  expect(useStore.getState().screen).toBe(false);
  await useStore.getState().sendChat("Hola");
  expect(send.mock.lastCall?.[0]).not.toHaveProperty("screen");
});

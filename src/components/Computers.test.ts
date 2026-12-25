import { expect, test, vi } from "vitest";
import { computerRows } from "./Computers";
import { api } from "../lib/api";
import { neverSent } from "../lib/device";
import type { ComputerProfile, ConnectionState } from "../lib/protocol";
import { emptyBrain } from "../lib/state";
import { useStore } from "../store";

const profile: ComputerProfile = {
  mode: "remote", selected: "a",
  computers: [
    { id: "a", name: "Mac", url: "http://a/" },
    { id: "b", name: "Mac", url: "http://b/" },
    { id: "c", name: "PC", url: "http://c/" },
  ],
};
const connected = (computer: string): ConnectionState => ({ state: "connected", computer, mode: "remote", url: "" });

test("las filas distinguen nombres repetidos y el estado de cada equipo", () => {
  const rows = computerRows(profile, false, connected("a"), { b: false }, false);
  expect(rows.map((row) => row.status)).toEqual(["En línea", "Sin conexión", "Comprobando…"]);
  expect(rows.map((row) => row.duplicate)).toEqual([true, true, false]);
  expect(rows.map((row) => row.selected)).toEqual([true, false, false]);
  expect(computerRows(profile, true, null, {}, false)[0]?.item.name).toBe("Este ordenador");
  expect(computerRows(profile, false, null, { b: true }, true).every((row) => !row.status)).toBe(true);
});

const handlers = new Map<string, (event: { payload: unknown }) => void>();
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (event: { payload: unknown }) => void) => {
    handlers.set(name, handler);
    return () => handlers.delete(name);
  },
}));

test("cambiar de equipo descarta la cola y vuelve a sincronizar incluso entre dos conexiones abiertas", async () => {
  vi.stubGlobal("document", { addEventListener: vi.fn(), removeEventListener: vi.fn() });
  let flush = () => {};
  vi.stubGlobal("requestAnimationFrame", (fn: () => void) => { flush = fn; });
  vi.spyOn(api, "computers").mockResolvedValue(profile);
  vi.spyOn(api, "appInfo").mockResolvedValue({ platform: "windows", can_host: true, remote_url: null, version: "" });
  vi.spyOn(api, "connectionState").mockResolvedValue(connected("a"));
  vi.spyOn(api, "takeLink").mockResolvedValue(null);
  const send = vi.spyOn(api, "send").mockResolvedValue(undefined);
  const stop = await useStore.getState().start();
  const here = { id: "aquí", title: "", updated_at: "", on_device: true };
  useStore.setState({
    brain: { ...useStore.getState().brain, nodeName: "Mac", conversations: [here, { ...here, id: "allí", on_device: false }] },
    view: "projects", projectId: "viaje",
    conversationId: "allí", artifactId: "archivo", highlightedAlert: "aviso",
  });
  handlers.get("nova-event")!({ payload: { type: "conversation_upserted", conversation: { ...here, id: "tarde" } } });
  vi.spyOn(api, "conversation").mockResolvedValue({
    conversation: { ...here, id: "allí", on_device: false }, messages: [], artifacts: [], nodes: [],
  });
  const pending = useStore.getState().loadConversation("allí");
  handlers.get("nova-connection")!({ payload: connected("b") });
  await pending;
  flush();
  expect(useStore.getState().brain.messages).not.toHaveProperty("allí");
  expect(useStore.getState()).toMatchObject({
    view: "chat", projectId: null,
    conversationId: null, artifactId: null, highlightedAlert: null, brain: { projects: [], nodeName: "", conversations: [here] },
  });
  expect(send).toHaveBeenCalledTimes(2);
  useStore.setState({ conversationId: here.id });
  handlers.get("nova-connection")!({ payload: connected("a") });
  expect(useStore.getState().conversationId).toBe(here.id);
  const error = "Has cambiado de equipo.";
  await useStore.getState().attempt(() => Promise.reject(error));
  expect(neverSent(error)).toBe(false);
  expect(useStore.getState().toasts).toEqual([]);
  useStore.setState({
    device: {
      mode: "device", conversations: [here],
      status: { device: "iPhone", available: true, model: "Apple", context_size: 4096, detail: null },
    },
  });
  handlers.get("nova-connection")!({ payload: { state: "disconnected" } });
  handlers.get("nova-connection")!({ payload: { state: "connecting", computer: "b" } });
  expect(useStore.getState().device?.mode).toBe("auto");
  expect(useStore.getState().conversationId).toBe(here.id);
  const local = vi.spyOn(api, "deviceSend");
  useStore.getState().openConversation(null, "viaje");
  expect(await useStore.getState().sendChat("Hola")).toBe(false);
  expect(local).not.toHaveBeenCalled();
  expect(useStore.getState().toasts.at(-1)?.message).toContain("ordenador");
  useStore.setState({ connection: connected("b") });
  const remote = vi.spyOn(api, "sendChat").mockRejectedValue("Sin conexión con el Nodo Cerebro");
  expect(await useStore.getState().sendChat("Ruta")).toBe(false);
  expect(remote).toHaveBeenCalledWith(expect.objectContaining({ project_id: "viaje", text: "Ruta" }));
  expect(local).not.toHaveBeenCalled();
  const main = { id: "general", project_id: "viaje", title: "Chat general", updated_at: "", main: true };
  useStore.setState(({ brain }) => ({ brain: { ...brain, conversations: [main] } }));
  useStore.getState().openProject("viaje");
  expect(useStore.getState().conversationId).toBe("general");
  handlers.get("nova-event")!({ payload: { type: "project_deleted", project_id: "viaje" } });
  flush();
  expect(useStore.getState()).toMatchObject({ view: "projects", projectId: null });
  handlers.get("nova-connection")!({ payload: connected("a") });
  expect(useStore.getState().view).toBe("chat");
  stop();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

test("abre cada proyecto en su chat general, salvo si el ordenador es de antes", async () => {
  const at = "2026-12-25T00:00:00Z";
  const project = (id: string) => ({ id, name: id, goal: "", instructions: "", created_at: at, updated_at: at });
  const main = { id: "general", project_id: "nuevo", title: "Chat general", updated_at: at, main: true };
  const detail = vi.spyOn(api, "conversation").mockResolvedValue({ conversation: main, messages: [], artifacts: [], nodes: [] });
  useStore.setState({
    device: null, view: "settings", conversationId: null, projectId: null, projectPanel: true,
    brain: { ...emptyBrain, projects: [project("nuevo"), project("viejo")], conversations: [main, { ...main, id: "hilo", main: false }] },
  });
  useStore.getState().openProject("nuevo");
  expect(useStore.getState()).toMatchObject({ view: "chat", conversationId: "general", projectId: "nuevo", projectPanel: false });
  expect(detail).toHaveBeenCalledWith("general");
  useStore.getState().openProject("viejo");
  expect(useStore.getState().view).toBe("projects");
});

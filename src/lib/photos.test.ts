import { beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "./api";
import { askedHere, keepOwnPhoto, keepPhoto, setSavesPhotos, settlePhotos, settleRun } from "./photos";
import type { Artifact } from "./protocol";

vi.mock("./api", () => ({ api: { savePhoto: vi.fn(), conversation: vi.fn() } }));

const save = vi.mocked(api.savePhoto);
const conversation = vi.mocked(api.conversation);
const image = (id: string, run?: string): Artifact => ({
  id, conversation_id: "c", title: "Búho", kind: "image", language: null, content: "data:image/jpeg;base64,AA",
  path: `/nova/Búho-${id}.png`, created_in: run, updated_at: "",
});
const holds = (...artifacts: Artifact[]) =>
  conversation.mockResolvedValue({ artifacts, messages: [], nodes: [] } as never);

let online = true;
const host = { connected: () => online, saved: vi.fn(), failed: vi.fn() };

beforeEach(() => {
  const data = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => data.set(key, value),
    removeItem: (key: string) => data.delete(key),
  });
  vi.resetAllMocks();
  vi.useRealTimers();
  save.mockResolvedValue();
  online = true;
});

describe("guardar en Fotos", () => {
  it("guarda una sola vez lo que se pidió aquí, y nada más", async () => {
    askedHere("r", "c");
    holds(image("a", "r"), image("otra", "x"), image("mostrada"));
    await Promise.all([keepPhoto(image("a", "r"), host), keepPhoto(image("a", "r"), host), settleRun("r", host)]);
    await keepPhoto(image("otra", "x"), host);
    await keepPhoto(image("mostrada"), host);
    await keepPhoto(image("a", "r"), host);
    expect(save.mock.calls).toEqual([["a", "Búho.png"]]);
    expect(host.saved).toHaveBeenCalledTimes(1);
  });

  it("recupera la imagen que llegó sin conexión", async () => {
    askedHere("r", "c");
    online = false;
    save.mockRejectedValueOnce("Sin conexión");
    expect(await keepPhoto(image("a", "r"), host)).toBe(false);
    expect(host.failed).not.toHaveBeenCalled();
    online = true;
    holds(image("a", "r"));
    vi.useFakeTimers({ now: Date.now() + 60_000 });
    await settlePhotos(["r"], host);
    expect(conversation).not.toHaveBeenCalled();
    await settlePhotos([], host);
    expect(host.saved).toHaveBeenCalledTimes(1);
  });

  it("no da por terminada una petición más nueva que el estado recibido", async () => {
    askedHere("r", "c");
    await settlePhotos([], host);
    expect(conversation).not.toHaveBeenCalled();
    await keepPhoto(image("a", "r"), host);
    expect(save).toHaveBeenCalledTimes(1);
  });

  it("avisa una vez si no hay permiso, y respeta el ajuste", async () => {
    askedHere("r", "c");
    save.mockRejectedValueOnce("Sin permiso");
    await keepPhoto(image("a", "r"), host);
    await keepPhoto(image("a", "r"), host);
    expect(host.failed).toHaveBeenCalledTimes(1);
    setSavesPhotos(false);
    await keepPhoto(image("b", "r"), host);
    expect(save).toHaveBeenCalledTimes(1);
  });
});

it("guarda la imagen creada aquí aunque no haya conexión", async () => {
  online = false;
  await keepOwnPhoto(image("a", "device-iphone-images-1"), host);
  expect(save).toHaveBeenCalledTimes(1);
  save.mockRejectedValueOnce("sin permiso");
  await keepOwnPhoto(image("b", "device-iphone-images-1"), host);
  expect(host.failed).toHaveBeenCalledWith("sin permiso");
  setSavesPhotos(false);
  await keepOwnPhoto(image("c", "device-iphone-images-1"), host);
  expect(save).toHaveBeenCalledTimes(2);
});

import { api } from "./api";
import { fileName, originalImage } from "./names";
import type { AppInfo, Artifact } from "./protocol";

/** Una petición hecha desde este dispositivo cuyas imágenes van a su app Fotos. */
interface Asked {
  run: string;
  conversation: string;
  at: number;
  /** Imágenes ya guardadas o descartadas: no se repiten. */
  done: string[];
}

const SETTING = "nova-photos";
const ASKED = "nova-photos-asked";
const LIMIT = 50;
/** Un estado del ordenador puede ser anterior a la petición y no traerla como activa. */
const RECENT = 10_000;

export const hasPhotos = (info: AppInfo | null) => info?.platform === "macos" || info?.platform === "ios";

/** Preferencia de este dispositivo; no se comparte con el Nodo Cerebro. */
export const savesPhotos = () => localStorage.getItem(SETTING) !== "off";

export function setSavesPhotos(on: boolean) {
  if (on) localStorage.removeItem(SETTING);
  else localStorage.setItem(SETTING, "off");
}

/** Se guarda en disco: el iPhone puede cerrar Nova antes de que acabe la imagen. */
function asked(): Asked[] {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(ASKED) ?? "[]");
    return Array.isArray(saved) ? saved : [];
  } catch {
    return [];
  }
}

const remember = (list: Asked[]) => localStorage.setItem(ASKED, JSON.stringify(list.slice(-LIMIT)));

export function askedHere(run: string, conversation: string) {
  remember([...asked(), { run, conversation, at: Date.now(), done: [] }]);
}

interface Host {
  connected: () => boolean;
  saved: () => void;
  failed: (error: unknown) => void;
}

const saving = new Map<string, Promise<boolean>>();

/** `false` si se ha cortado la conexión y habrá que volver a intentarlo. */
export function keepPhoto(artifact: Artifact, host: Host): Promise<boolean> {
  const { id, created_in: run } = artifact;
  const request = asked().find((item) => item.run === run);
  if (!request || artifact.kind !== "image" || request.done.includes(id)) return Promise.resolve(true);
  const known = saving.get(id);
  if (known) return known;
  const finish = async () => {
    if (savesPhotos()) {
      try {
        await api.savePhoto(id, fileName(artifact, originalImage(artifact)));
        host.saved();
      } catch (error) {
        if (!host.connected()) return false;
        host.failed(error);
      }
    }
    remember(asked().map((item) => (item.run === run ? { ...item, done: [...item.done, id] } : item)));
    return true;
  };
  const work = finish().finally(() => saving.delete(id));
  saving.set(id, work);
  return work;
}

/** Una imagen creada aquí mismo no depende de ninguna conexión. */
export async function keepOwnPhoto(artifact: Artifact, host: Pick<Host, "saved" | "failed">): Promise<void> {
  if (!savesPhotos()) return;
  try {
    await api.savePhoto(artifact.id, fileName(artifact));
    host.saved();
  } catch (error) {
    host.failed(error);
  }
}

/** Repasa las peticiones terminadas, por si alguna imagen llegó con Nova cerrada o sin conexión. */
export const settlePhotos = (active: string[], host: Host) =>
  settle((item) => !active.includes(item.run) && Date.now() - item.at > RECENT, host);

export const settleRun = (run: string, host: Host) => settle((item) => item.run === run, host);

async function settle(finished: (item: Asked) => boolean, host: Host): Promise<void> {
  for (const { run, conversation } of asked().filter(finished)) {
    let artifacts: Artifact[];
    try {
      artifacts = (await api.conversation(conversation)).artifacts;
    } catch {
      if (!host.connected()) return;
      artifacts = []; // La conversación ya no existe.
    }
    for (const artifact of artifacts) {
      if (artifact.created_in === run && !(await keepPhoto(artifact, host))) return;
    }
    remember(asked().filter((item) => item.run !== run));
  }
}

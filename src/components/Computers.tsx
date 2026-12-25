import { Check, ChevronUp, Plus } from "./icons";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import type { Computer, ComputerProfile, ConnectionState } from "../lib/protocol";
import { useStore } from "../store";
import { Button, Field, inputClass } from "./ui";

type Results = Record<string, boolean>;
const local = { id: "local", name: "Este ordenador", url: "" };

export function computerRows(profile: ComputerProfile, desktop: boolean, connection: ConnectionState | null, results: Results, alone: boolean) {
  const list = desktop ? [local, ...profile.computers] : profile.computers;
  return list.map((item) => {
    const selected = item === local ? profile.mode === "local" : profile.selected === item.id;
    const online = item === local || (connection?.state === "connected" && connection.computer === item.id) || results[item.id];
    const status = alone ? null : online ? "En línea" : online === false ? "Sin conexión" : "Comprobando…";
    const duplicate = list.some((other) => other !== item && other.name === item.name);
    return { item, selected, status, duplicate };
  });
}

function Dot({ online }: { online: boolean }) {
  return <span aria-hidden className={`size-2.5 shrink-0 rounded-full ${online ? "bg-good" : "border border-line"}`} />;
}

function ComputerForm({ computer, keepToken, run }: { computer?: Computer; keepToken?: boolean; run: (action: () => Promise<void | boolean>) => Promise<void> }) {
  const [url, setUrl] = useState(computer?.url ?? "");
  const [token, setToken] = useState("");
  const [connecting, setConnecting] = useState(false);
  return (
    <form
      className="space-y-4"
      onSubmit={(event) => {
        event.preventDefault();
        setConnecting(true);
        void run(() => api.addComputer(url.trim(), token.trim(), computer?.id)).finally(() => setConnecting(false));
      }}
    >
      <Field label="Dirección del ordenador" hint="Está en Ajustes, Este dispositivo.">
        <input
          required
          type="text"
          inputMode="url"
          autoCapitalize="none"
          autoCorrect="off"
          spellCheck={false}
          placeholder="http://mi-pc.tailnet.ts.net:8787"
          value={url}
          onChange={(event) => setUrl(event.target.value)}
          className={inputClass}
        />
      </Field>
      <Field label="Token de acceso" hint={keepToken ? "Déjalo vacío si solo cambia la dirección." : "Se guarda en el llavero de este dispositivo."}>
        <input
          required={!keepToken}
          type="password"
          autoComplete="off"
          value={token}
          onChange={(event) => setToken(event.target.value)}
          className={inputClass}
        />
      </Field>
      <Button type="submit" variant="primary" className="min-h-12 w-full" disabled={connecting}>
        {connecting ? "Conectando…" : "Conectar"}
      </Button>
    </form>
  );
}

export function Computers({ settings, pairing, onDone }: { settings?: boolean; pairing?: boolean; onDone?: () => void }) {
  const profile = useStore((state) => state.profile);
  const desktop = useStore((state) => !!state.info?.can_host);
  const alone = useStore((state) => state.device?.mode === "device");
  const connection = useStore((state) => state.connection);
  const attempt = useStore((state) => state.attempt);
  // Un Word a medio editar pregunta antes de cambiar de equipo.
  const navigate = useStore((state) => state.navigate);
  const [results, setResults] = useState<Results>({});
  const [adding, setAdding] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [removing, setRemoving] = useState<string>();
  const [editing, setEditing] = useState<string>();
  const panel = useRef<HTMLDivElement>(null);
  const rejected = pairing && connection?.state === "rejected" ? profile?.computers.find((c) => c.id === connection.computer) : undefined;
  const showForm = adding || (desktop && !!rejected);

  useEffect(() => {
    const element = panel.current;
    setResults({});
    if (!element || alone || !profile?.computers.length) return;
    let active = true;
    let visible = false;
    let timer: ReturnType<typeof setInterval> | undefined;
    const probe = () => {
      void api.probeComputers().then((next) => {
        if (active && visible && !document.hidden) setResults(next);
      }, () => {});
    };
    const update = () => {
      clearInterval(timer);
      if (!visible || document.hidden) return;
      probe();
      timer = setInterval(probe, 10000);
    };
    const observer = new IntersectionObserver(([entry]) => {
      visible = !!entry?.isIntersecting;
      update();
    });
    observer.observe(element);
    document.addEventListener("visibilitychange", update);
    return () => {
      active = false;
      clearInterval(timer);
      observer.disconnect();
      document.removeEventListener("visibilitychange", update);
    };
  }, [alone, profile, connection?.state, connection?.computer]);

  /** Con `false`, el usuario se ha echado atrás y todo sigue como estaba. */
  async function run(action: () => Promise<void | boolean>) {
    await attempt(async () => {
      if ((await action()) === false) return;
      await useStore.getState().refreshComputers();
      setAdding(false);
      setRemoving(undefined);
      setEditing(undefined);
      onDone?.();
    });
  }

  const rows = profile ? computerRows(profile, desktop, connection, results, alone) : [];
  return (
    <div ref={panel} className="space-y-2 text-sm text-ink">
      {rows.map(({ item, selected, status, duplicate }) => (
        <div key={item.id} className="flex flex-wrap items-center gap-1">
          <button type="button" aria-pressed={selected} className="flex min-h-11 min-w-0 flex-1 items-center gap-3 rounded-lg px-2 py-2 text-left hover:bg-hover focus:bg-hover"
            onClick={() => navigate(() => void run(item === local ? api.connectLocal : () => api.chooseComputer(item.id)))}>
            {status && <Dot online={status === "En línea"} />}
            <span className="min-w-0 flex-1 break-words">
              <span className="block font-medium">{item.name}</span>
              {status && <span className="block text-xs text-soft">{status}</span>}
              {(settings || duplicate) && item.url && <span className="block break-all text-xs text-soft">{item.url}</span>}
            </span>
            {selected && <Check size={17} className="shrink-0" aria-label="Elegido" />}
          </button>
          {settings && item !== local && (removing === item.id ? (
            <div className="w-full space-y-2 rounded-lg bg-hover p-3">
              <p>¿Quitar «{item.name}»? Las conversaciones pendientes se quedarán en este dispositivo.</p>
              <Button variant="danger" onClick={() => run(() => api.removeComputer(item.id))}>Quitar</Button>
              <Button variant="ghost" onClick={() => setRemoving(undefined)}>Cancelar</Button>
            </div>
          ) : editing === item.id ? (
            <div className="w-full space-y-2 rounded-lg bg-hover p-3">
              <ComputerForm computer={item} keepToken run={run} />
              <Button variant="ghost" className="min-h-11 w-full" onClick={() => setEditing(undefined)}>Cancelar</Button>
            </div>
          ) : (
            <>
              <Button variant="ghost" className="min-h-11" onClick={() => setEditing(item.id)}>Cambiar</Button>
              <Button variant="ghost" className="min-h-11" onClick={() => setRemoving(item.id)}>Quitar</Button>
            </>
          ))}
        </div>
      ))}
      {rejected && <p role="alert" className="text-bad">El token de «{rejected.name}» ha caducado. {desktop ? "Copia el actual en Ajustes de ese equipo." : "Escanea el código QR de ese equipo."}</p>}
      {!desktop && (
        <>
          <Button
            variant="primary"
            className="min-h-12 w-full"
            disabled={scanning}
            onClick={() => navigate(() => {
              setScanning(true);
              void run(api.scanComputer).finally(() => setScanning(false));
            })}
          >
            {scanning ? "Conectando…" : "Escanear código QR"}
          </Button>
          {!settings && <p className="text-xs text-soft">En el ordenador: Ajustes, Este dispositivo, «Mostrar código QR».</p>}
        </>
      )}
      {showForm ? (
        <ComputerForm key={rejected?.id} computer={rejected} run={run} />
      ) : (
        <Button className="min-h-11 w-full" icon={<Plus size={16} aria-hidden />} onClick={() => navigate(() => setAdding(true))}>{desktop ? "Añadir equipo" : "Escribir los datos a mano"}</Button>
      )}
    </div>
  );
}

export function ComputerPicker({ onNavigate }: { onNavigate: () => void }) {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const connection = useStore((state) => state.connection);
  const profile = useStore((state) => state.profile);
  const alone = useStore((state) => state.device?.mode === "device");
  const node = useStore((state) => state.brain.nodeName);
  const name = profile?.computers.find((c) => c.id === (connection?.computer ?? profile.selected))?.name;
  const online = connection?.state === "connected";

  function close() {
    setOpen(false);
    button.current?.focus();
  }

  useLayoutEffect(() => {
    if (!open) return;
    const outside = (e: PointerEvent) => {
      if (!root.current?.contains(e.target as Node)) setOpen(false);
    };
    const panel = root.current?.querySelector("section");
    (panel?.querySelector<HTMLButtonElement>('button[aria-pressed="true"]') ?? panel?.querySelector("button"))?.focus();
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);

  return (
    <div ref={root} className="relative" onKeyDown={(event) => {
      if (event.key === "Escape" && open) {
        event.stopPropagation();
        close();
      }
      if (!["ArrowDown", "ArrowUp"].includes(event.key) || event.target instanceof HTMLInputElement) return;
      event.preventDefault();
      if (!open) return setOpen(true);
      const buttons = Array.from(root.current!.querySelectorAll<HTMLButtonElement>("section button:enabled"));
      const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
      buttons[(index + buttons.length + (event.key === "ArrowDown" ? 1 : -1)) % buttons.length]?.focus();
    }}>
      <button ref={button} type="button" aria-expanded={open} className="flex min-h-11 w-full items-center gap-2 rounded-lg text-left text-sm font-medium text-ink hover:bg-hover" onClick={() => setOpen(!open)}>
        {!alone && <><Dot online={online} /><span className="sr-only">{online ? "En línea" : "Sin conexión"}</span></>}
        <span className="flex-1 truncate">{name || node || (alone ? "Solo este dispositivo" : local.name)}</span>
        <ChevronUp size={16} aria-hidden />
      </button>
      {open && (
        <section aria-label="Equipos" className="absolute -left-4 bottom-full z-30 mb-1 max-h-[65dvh] w-72 max-w-[90vw] overflow-auto rounded-xl border border-line bg-card p-3 shadow-lg">
          <Computers onDone={() => { close(); onNavigate(); }} />
        </section>
      )}
    </div>
  );
}

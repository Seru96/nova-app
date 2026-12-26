import { useCallback, useEffect, useState } from "react";
import { api } from "../lib/api";
import type { Connector, ConnectorCredentials, ConnectorTool, Permission } from "../lib/protocol";
import { useStore } from "../store";
import { ExternalLink, Plus } from "./icons";
import { actionsClass, controlClass, InlineConfirmation } from "./SettingsFields";
import { Button, CopyButton, Field, Section, Toggle } from "./ui";

const GITHUB_KEY = "https://github.com/settings/tokens/new?scopes=repo,workflow&description=Nova";
const names: Record<Permission, string> = { allow: "Permitir siempre", ask: "Preguntar", block: "Bloquear" };
const open = (url: string) => useStore.getState().attempt(() => api.openExternal(url));

/** Servicios de internet que Nova puede usar, y qué puede hacer en cada uno. */
export function ConnectorsSection() {
  const attempt = useStore((state) => state.attempt);
  const [connectors, setConnectors] = useState<Connector[]>();
  const [adding, setAdding] = useState(false);
  const waiting = connectors?.some((item) => item.waiting) ?? false;

  useEffect(() => {
    let current = true;
    // Un ordenador con una versión anterior no tiene conectores: no hay nada que enseñar.
    const load = () => api.connectors().then((list) => current && setConnectors(list), () => {});
    void load();
    const timer = waiting ? setInterval(load, 2000) : undefined;
    return () => {
      current = false;
      clearInterval(timer);
    };
  }, [waiting]);

  const change = useCallback(async (action: () => Promise<unknown>) => {
    const list = await attempt(async () => {
      await action();
      return api.connectors();
    });
    if (list) setConnectors(list);
    return !!list;
  }, [attempt]);

  if (!connectors) return null;
  const ready = connectors.filter((item) => item.connected);
  const others = connectors.filter((item) => !item.connected && (item.ready || item.custom));
  const manual = connectors.filter((item) => !item.connected && !item.ready);
  const github = others.find((item) => item.id === "github");
  return (
    <Section title="Conectores" hint="Servicios de internet que Nova puede usar por ti. Inicias sesión en su página, y el permiso se guarda en el llavero del ordenador.">
      <div className="min-w-0 space-y-6">
        {ready.length > 0 && (
          <ul className="divide-y divide-line">
            {ready.map((item) => <Connected key={item.id} item={item} change={change} />)}
          </ul>
        )}
        <div>
          <h3 className="pb-2 text-sm font-medium">{ready.length > 0 ? "Más conectores" : "Elige qué conectar"}</h3>
          <ul className="divide-y divide-line">
            {others.map((item) => <Available key={item.id} item={item} change={change} />)}
          </ul>
        </div>
        <details>
          <summary className="min-h-11 content-center text-sm">Opciones avanzadas</summary>
          <div className="space-y-4 pt-2">
            {(manual.length > 0 || github) && (
              <ul className="divide-y divide-line">
                {github && <Available item={{ ...github, ready: false, waiting: null, problem: "", about: "Con una clave tuya, en vez de iniciar sesión." }} change={change} />}
                {manual.map((item) => <Available key={item.id} item={item} change={change} />)}
              </ul>
            )}
            {adding ? (
              <Custom change={change} close={() => setAdding(false)} />
            ) : (
              <Button icon={<Plus size={16} />} onClick={() => setAdding(true)}>Añadir otro por su dirección</Button>
            )}
          </div>
        </details>
      </div>
    </Section>
  );
}

type Change = (action: () => Promise<unknown>) => Promise<boolean>;

function Connected({ item, change }: { item: Connector; change: Change }) {
  const reads = item.tools.filter((tool) => tool.kind === "read");
  const writes = item.tools.filter((tool) => tool.kind !== "read");
  return (
    <li className="space-y-3 py-4 first:pt-0">
      <div>
        <p className="text-sm font-medium">{item.name}
          <span className="font-normal text-soft"> · {item.account ? `conectado como ${item.account}` : "conectado"}</span>
        </p>
        {item.custom && <p className="text-xs break-all text-soft">{item.url}</p>}
        {item.problem && <p className="text-sm text-warn">{item.problem}</p>}
      </div>
      {item.waiting && <Waiting item={item} change={change} />}
      {item.tools.length > 0 && (
        <details>
          <summary className="min-h-11 content-center text-sm">Permisos · {item.tools.length} acciones</summary>
          <div className="space-y-5 pt-2">
            <Group title="Leer" tools={reads} item={item} change={change} />
            <Group title="Crear y cambiar" tools={writes} item={item} change={change} />
          </div>
        </details>
      )}
      <div className={actionsClass}>
        {item.problem && !item.waiting && <Connect item={item} change={change} label="Volver a conectar" />}
        <InlineConfirmation label="Desconectar" question={`¿Desconectar ${item.name}? Nova dejará de poder usarlo.`} confirmLabel="Desconectar"
          onConfirm={() => change(() => api.removeConnector(item.id))} />
      </div>
    </li>
  );
}

function Group({ title, tools, item, change }: { title: string; tools: ConnectorTool[]; item: Connector; change: Change }) {
  if (tools.length === 0) return null;
  const first = tools[0]!.permission;
  const same = tools.every((tool) => tool.permission === first) ? first : "";
  const set = (chosen: ConnectorTool[], permission: Permission) =>
    change(() => api.setPermission(item.id, chosen.map((tool) => tool.name), permission));
  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between gap-3">
        <h4 className="text-sm font-medium">{title}</h4>
        {tools.length > 1 && <Choice label={`${title}: todas`} value={same} onChange={(permission) => set(tools, permission)} />}
      </div>
      <ul className="space-y-1">
        {tools.map((tool) => (
          <li key={tool.name} className="flex items-center justify-between gap-3 pl-3">
            <span className="min-w-0 text-sm wrap-anywhere" title={tool.description || undefined}>{tool.title}</span>
            <Choice label={tool.title} value={tool.permission} safe={tool.kind === "danger"} onChange={(permission) => set([tool], permission)} />
          </li>
        ))}
      </ul>
    </div>
  );
}

/** `safe`: no se puede deshacer, así que no se deja permitir siempre. */
function Choice({ label, value, safe = false, onChange }: {
  label: string;
  value: Permission | "";
  safe?: boolean;
  onChange: (permission: Permission) => Promise<unknown>;
}) {
  const [busy, setBusy] = useState(false);
  return (
    <select aria-label={label} value={value} disabled={busy} className={`${controlClass} min-h-11 max-w-44 shrink-0`}
      onChange={async (event) => {
        setBusy(true);
        await onChange(event.target.value as Permission);
        setBusy(false);
      }}>
      {value === "" && <option value="" disabled>Varios</option>}
      {(["allow", "ask", "block"] as const).filter((permission) => !safe || permission !== "allow")
        .map((permission) => <option key={permission} value={permission}>{names[permission]}</option>)}
    </select>
  );
}

function Available({ item, change }: { item: Connector; change: Change }) {
  return (
    <li className="space-y-3 py-4 first:pt-0">
      <div>
        <p className="text-sm font-medium">{item.name}</p>
        <p className="text-sm break-words text-soft">{item.about || item.url}</p>
        {item.problem && !item.waiting && <p className="text-sm text-warn">{item.problem}</p>}
      </div>
      {item.waiting ? <Waiting item={item} change={change} /> : (
        <div className={actionsClass}>
          <Connect item={item} change={change} label="Conectar" />
          {item.custom && (
            <InlineConfirmation label="Quitar" question={`¿Quitar ${item.name} de la lista?`} confirmLabel="Quitar"
              onConfirm={() => change(() => api.removeConnector(item.id))} />
          )}
        </div>
      )}
    </li>
  );
}

function Waiting({ item, change }: { item: Connector; change: Change }) {
  const { code, url } = item.waiting!;
  return (
    <div role="status" className="space-y-3 rounded-lg border border-line p-4 text-sm">
      {code ? (
        <>
          <p>Escribe este código en la página de {item.name}:</p>
          <p className="flex items-center gap-2 font-mono text-xl tracking-widest">{code}<CopyButton label="Copiar código" text={code} /></p>
        </>
      ) : (
        <p>Se ha abierto {item.name} en el navegador del ordenador donde está Nova. Da permiso ahí para terminar.</p>
      )}
      <div className={actionsClass}>
        {code && <Button variant="primary" icon={<ExternalLink size={16} />} onClick={() => open(url)}>Abrir {item.name}</Button>}
        <Button variant="ghost" onClick={() => change(() => api.cancelConnector(item.id))}>Cancelar</Button>
      </div>
    </div>
  );
}

/** Un botón, o los datos que pide el servicio antes de poder entrar. */
function Connect({ item, change, label }: { item: Connector; change: Change; label: string }) {
  const github = item.id === "github";
  const direct = item.ready || !!item.client_id;
  const [asking, setAsking] = useState(false);
  const [given, setGiven] = useState<ConnectorCredentials>({ key: "", client_id: "", client_secret: "" });
  const connect = (credentials: ConnectorCredentials) => change(() => api.connectConnector(item.id, credentials));

  if (!asking) {
    return (
      <>
        <Button onClick={() => (direct ? connect({}) : setAsking(true))}>{label}</Button>
        {item.custom && <Button variant="ghost" onClick={() => setAsking(true)}>Usar una clave</Button>}
        {item.client_id && <Button variant="ghost" onClick={() => setAsking(true)}>Cambiar los datos</Button>}
      </>
    );
  }
  const set = (field: keyof ConnectorCredentials) => (event: { target: { value: string } }) =>
    setGiven({ ...given, [field]: event.target.value });
  return (
    <div className="w-full space-y-4 rounded-lg border border-line p-4">
      {item.register ? (
        <>
          <p className="text-sm text-soft">
            Nova todavía no tiene inicio de sesión propio en {item.name}. Si tienes una aplicación registrada allí, pega sus datos.
            {item.redirect && <> Como dirección de vuelta pon <code className="break-all">{item.redirect}</code>.</>}
          </p>
          <Button icon={<ExternalLink size={16} />} onClick={() => open(item.register!)}>Abrir la página de {item.name}</Button>
          <Field label="ID de cliente">
            <input className={controlClass} value={given.client_id} autoCapitalize="none" spellCheck={false} onChange={set("client_id")} />
          </Field>
          <Field label="Secreto de cliente" hint="Déjalo vacío si el servicio no te da ninguno.">
            <input className={controlClass} type="password" autoComplete="off" value={given.client_secret} onChange={set("client_secret")} />
          </Field>
        </>
      ) : (
        <>
          {github && (
            <>
              <p className="text-sm text-soft">Crea una clave en GitHub, con los permisos ya marcados, y pégala aquí.</p>
              <Button icon={<ExternalLink size={16} />} onClick={() => open(GITHUB_KEY)}>Crear la clave</Button>
            </>
          )}
          <Field label="Clave">
            <input className={controlClass} type="password" autoComplete="off" value={given.key} onChange={set("key")} />
          </Field>
        </>
      )}
      <div className={actionsClass}>
        <Button variant="primary" disabled={!(item.register ? given.client_id : given.key)?.trim()} onClick={async () => {
          if (await connect(given)) setAsking(false);
        }}>Conectar</Button>
        <Button variant="ghost" onClick={() => setAsking(false)}>Cancelar</Button>
      </div>
    </div>
  );
}

function Custom({ change, close }: { change: Change; close: () => void }) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  return (
    <div className="space-y-4 rounded-lg border border-line p-4">
      <p className="text-sm text-soft">Vale cualquier servidor MCP de internet. Añade solo los que conozcas: Nova les enviará lo que haga falta para usarlos.</p>
      <Field label="Nombre">
        <input className={controlClass} maxLength={40} value={name} onChange={(event) => setName(event.target.value)} />
      </Field>
      <Field label="Dirección">
        <input className={controlClass} type="url" placeholder="https://…/mcp" value={url} autoCapitalize="none" spellCheck={false}
          onChange={(event) => setUrl(event.target.value)} />
      </Field>
      <div className={actionsClass}>
        <Button variant="primary" disabled={!name.trim() || !url.trim()} onClick={async () => {
          if (await change(() => api.addConnector(name.trim(), url.trim()))) close();
        }}>Añadir</Button>
        <Button variant="ghost" onClick={close}>Cancelar</Button>
      </div>
    </div>
  );
}

/** Los conectores que se pueden usar en un proyecto. */
export function ProjectConnectors({ id }: { id: string }) {
  const attempt = useStore((state) => state.attempt);
  const [connectors, setConnectors] = useState<Connector[]>();
  const [off, setOff] = useState<string[]>([]);
  useEffect(() => {
    let current = true;
    void attempt(() => Promise.all([api.connectors(), api.connectorsOff(id)])).then((found) => {
      if (!current || !found) return;
      setConnectors(found[0].filter((item) => item.connected));
      setOff(found[1]);
    });
    return () => { current = false; };
  }, [id, attempt]);

  if (!connectors) return null;
  if (connectors.length === 0) return <p className="text-sm text-soft">No hay ninguno conectado. Se conectan en Ajustes › Conectores.</p>;
  const set = async (item: Connector, use: boolean) => {
    const before = off;
    const next = use ? off.filter((other) => other !== item.id) : [...off, item.id];
    setOff(next);
    const saved = await attempt(() => api.setConnectorsOff(id, next).then(() => true));
    if (!saved) setOff(before);
  };
  return <>
    {connectors.map((item) => (
      <Toggle key={item.id} label={item.name} checked={!off.includes(item.id)} onChange={(use) => void set(item, use)} />
    ))}
  </>;
}

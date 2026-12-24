import { ChevronRight, RefreshCw } from "./icons";
import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import type { AlertKind, AlertStatus, ProactiveAlert, Settings } from "../lib/protocol";
import { useStore } from "../store";
import { Markdown } from "./Markdown";
import { Button, Field, inputClass, Spinner, TagList, timeAgo, Toggle } from "./ui";

const kinds: Record<AlertKind, string> = {
  unanswered: "Sin responder",
  critical: "Importante",
  delivery: "Envío",
  promotion: "Promoción",
};

const statuses: Record<AlertStatus, string> = {
  pending: "Pendiente",
  sending: "Enviando…",
  sent: "Enviado",
  drafted: "Guardado como borrador",
  ignored: "Descartado",
};

export function Proactive() {
  const alerts = useStore((state) => state.brain.alerts);
  const accounts = useStore((state) => state.brain.accounts);
  const watcher = useStore((state) => state.brain.watcher);
  const attempt = useStore((state) => state.attempt);
  const setView = useStore((state) => state.setView);
  const pending = alerts.filter((alert) => alert.status === "pending" || alert.status === "sending");
  const done = alerts.filter((alert) => alert.status !== "pending" && alert.status !== "sending");

  return (
    <div className="safe-bottom h-full overflow-y-auto">
      <div className="mx-auto max-w-2xl space-y-10 px-5 py-6">
        <header className="flex flex-wrap items-start justify-between gap-4">
          <div>
            <button className="min-h-11 text-sm text-soft hover:text-ink" onClick={() => setView("settings")}>‹ Ajustes</button>
            <h1 className="font-serif text-3xl">Centro Proactivo</h1>
            <p className="mt-1 text-sm text-soft">
              {watcher.running
                ? "Revisando el correo…"
                : watcher.last_run
                  ? `Última revisión ${timeAgo(watcher.last_run)}`
                  : "Todavía no se ha revisado el correo"}
              {watcher.pending_triage > 0 && `. Quedan ${watcher.pending_triage} correos por leer`}
            </p>
          </div>
          {accounts.length > 0 && (
            <Button icon={<RefreshCw size={16} aria-hidden />} disabled={watcher.running} onClick={() => attempt(api.runWatcher)}>
              Revisar ahora
            </Button>
          )}
        </header>

        {watcher.error && <p role="alert" className="text-sm text-bad">{watcher.error}</p>}

        {pending.length > 0 ? (
          <ul className="divide-y divide-line border-y border-line">
            {pending.map((alert) => (
              <AlertItem key={alert.id} alert={alert} />
            ))}
          </ul>
        ) : accounts.length === 0 ? (
          <div className="space-y-3">
            <p>Conecta Gmail u Outlook y Nova te avisará de lo que merece tu atención, con una respuesta ya preparada.</p>
            <Button variant="primary" onClick={() => setView("settings")}>Conectar una cuenta</Button>
          </div>
        ) : (
          <p className="text-soft">No tienes avisos pendientes.</p>
        )}

        <Rules />

        {done.length > 0 && (
          <section>
            <h2 className="mb-2 font-serif text-xl">Resueltos</h2>
            <ul className="divide-y divide-line border-y border-line text-sm">
              {done.slice(0, 30).map((alert) => (
                <li key={alert.id} className="flex items-baseline justify-between gap-4 py-2.5">
                  <span className="min-w-0 truncate">{alert.title}</span>
                  <span className="shrink-0 text-soft">{statuses[alert.status]}</span>
                </li>
              ))}
            </ul>
          </section>
        )}
      </div>
    </div>
  );
}

function AlertItem({ alert }: { alert: ProactiveAlert }) {
  const resolveAlert = useStore((state) => state.resolveAlert);
  const highlighted = useStore((state) => state.highlightedAlert === alert.id);
  // Solo hay copia propia si se ha editado: así llega el borrador nuevo del servidor.
  const [edited, setEdited] = useState<string | null>(null);
  const element = useRef<HTMLLIElement>(null);
  const draft = edited ?? alert.draft ?? "";
  const sending = alert.status === "sending";

  useEffect(() => {
    if (highlighted) element.current?.scrollIntoView({ block: "center" });
  }, [highlighted]);

  return (
    <li ref={element} className={`space-y-3 py-5 ${highlighted ? "-mx-3 rounded-lg bg-hover px-3" : ""}`}>
      <div>
        <p className="text-sm text-soft">
          <span className={alert.kind === "critical" ? "font-medium text-bad" : "font-medium text-ink"}>{kinds[alert.kind]}</span>
          {`, ${timeAgo(alert.received_at)}, en ${alert.account_email}`}
        </p>
        <h2 className="mt-1 font-serif text-xl break-words">{alert.title}</h2>
        <p className="text-sm break-words text-soft">
          {alert.from}: {alert.subject}
        </p>
      </div>
      <Markdown text={alert.summary} />
      {alert.draft !== null && (
        <label className="block space-y-1.5">
          <span className="block text-sm font-medium break-words">Respuesta para {alert.reply_to}</span>
          <textarea
            value={draft}
            disabled={sending}
            rows={Math.min(14, Math.max(4, draft.split("\n").length + 1))}
            onChange={(event) => setEdited(event.target.value)}
            className={`${inputClass} leading-relaxed`}
          />
        </label>
      )}
      {alert.error && <p role="alert" className="text-sm text-bad">{alert.error}</p>}
      <div className="flex flex-wrap gap-2">
        {alert.draft !== null && (
          <>
            <Button variant="primary" disabled={sending || !draft.trim()} onClick={() => resolveAlert(alert.id, "approve_and_send", draft)}>
              {sending ? "Enviando…" : "Aprobar y enviar"}
            </Button>
            <Button disabled={sending || !draft.trim()} onClick={() => resolveAlert(alert.id, "save_draft", draft)}>
              Guardar borrador
            </Button>
          </>
        )}
        <Button variant="ghost" disabled={sending} onClick={() => resolveAlert(alert.id, "ignore")}>
          Descartar
        </Button>
      </div>
    </li>
  );
}

/** Reglas e intereses. Cada cambio se guarda al momento. */
function Rules() {
  const attempt = useStore((state) => state.attempt);
  const [watcher, setWatcher] = useState<Settings["watcher"] | null>(null);
  const saving = useRef<Promise<unknown>>(Promise.resolve());

  const load = useCallback(
    () => attempt(api.settings).then((reply) => reply && setWatcher(reply.settings.watcher)),
    [attempt],
  );
  useEffect(() => void load(), [load]);

  if (!watcher) return <Spinner label="Cargando tus reglas…" />;

  const change = (patch: Partial<Settings["watcher"]>) => {
    setWatcher({ ...watcher, ...patch });
    // En fila y sobre una lectura nueva, para no pisar otros ajustes.
    saving.current = saving.current.then(async () => {
      const saved = await attempt(async () => {
        const { settings } = await api.settings();
        return api.saveSettings({ ...settings, watcher: { ...settings.watcher, ...patch } });
      });
      if (!saved) await load();
    });
  };

  return (
    <details className="group">
      <summary className="flex min-h-10 list-none items-center gap-2 font-serif text-xl [&::-webkit-details-marker]:hidden">
        <ChevronRight size={18} className="text-soft group-open:rotate-90" aria-hidden /> Reglas e intereses
      </summary>
      <div className="space-y-6 pt-4">
        <Toggle label="Vigilar mi correo" checked={watcher.enabled} onChange={(enabled) => change({ enabled })} />
        <div className="grid gap-4 sm:grid-cols-2">
          <NumberField label="Revisar cada (minutos)" min={1} max={1440} value={watcher.interval_minutes} onSave={(interval_minutes) => change({ interval_minutes })} />
          <NumberField label="Sin respuesta tras (horas)" min={1} max={720} value={watcher.unanswered_hours} onSave={(unanswered_hours) => change({ unanswered_hours })} />
        </div>
        <TagList
          label="Intereses"
          hint="Las promociones solo te avisan si tratan de algo de esta lista."
          placeholder="Vuelos a Japón"
          items={watcher.interests}
          onChange={(interests) => change({ interests })}
        />
        <TagList
          label="Personas importantes"
          hint="Una dirección o un dominio entero."
          placeholder="ana@empresa.es"
          items={watcher.vip_senders}
          onChange={(vip_senders) => change({ vip_senders })}
        />
        <TagList
          label="Reglas"
          hint="Escríbelas como se lo dirías a una persona."
          placeholder="No me avises de facturas de menos de 20 €"
          items={watcher.rules}
          onChange={(rules) => change({ rules })}
        />
      </div>
    </details>
  );
}

function NumberField({ label, min, max, value, onSave }: {
  label: string;
  min: number;
  max: number;
  value: number;
  onSave: (value: number) => void;
}) {
  const [text, setText] = useState(String(value));
  const save = () => {
    const number = Math.round(Math.min(max, Math.max(min, Number(text) || value)));
    setText(String(number));
    if (number !== value) onSave(number);
  };
  return (
    <Field label={label}>
      <input
        type="number"
        inputMode="numeric"
        min={min}
        max={max}
        value={text}
        onChange={(event) => setText(event.target.value)}
        onBlur={save}
        onKeyDown={(event) => event.key === "Enter" && save()}
        className={inputClass}
      />
    </Field>
  );
}

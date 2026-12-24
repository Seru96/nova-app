import { type FormEvent, useEffect, useState } from "react";
import { api } from "../lib/api";
import { errorText, useStore } from "../store";
import { Button, Field, inputClass, Section } from "./ui";

/** A qué ordenador se conecta el móvil. No necesita que el anterior responda. */
export function ComputerSection() {
  const connection = useStore((state) => state.connection);
  const mode = useStore((state) => state.device?.mode);
  const setAnswerMode = useStore((state) => state.setAnswerMode);
  const notify = useStore((state) => state.notify);
  const [current, setCurrent] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [url, setUrl] = useState("");
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    api.appInfo().then(
      (info) => {
        if (!active) return;
        setCurrent(info.remote_url);
        if (!info.remote_url) setOpen(true);
      },
      () => {},
    );
    return () => {
      active = false;
    };
  }, [connection?.state]);

  async function connect(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError("");
    try {
      await api.connectRemote(url.trim(), token.trim());
      // Con «Solo este dispositivo» se volvería a desconectar al abrir Nova.
      if (mode === "device") await setAnswerMode("auto");
      setOpen(false);
      setToken("");
      notify("info", "Conectado a tu ordenador.");
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setBusy(false);
    }
  }

  const status =
    connection?.state === "connected"
      ? "Conectado"
      : mode === "device"
        ? "En pausa: contesta solo este dispositivo"
        : connection?.state === "reconnecting"
          ? "No responde. Reintentando…"
          : "Sin conexión";

  return (
    <Section title="Tu ordenador">
      {current && (
        <div className="space-y-1">
          <p className="break-all text-sm font-medium">{current}</p>
          <p role="status" className="text-sm text-soft">{status}</p>
        </div>
      )}
      {!open ? (
        <Button
          className="min-h-11"
          onClick={() => {
            setUrl(current ?? "");
            setError("");
            setOpen(true);
          }}
        >
          Cambiar de ordenador o de dirección
        </Button>
      ) : (
        <form className="space-y-4" onSubmit={connect}>
          <Field label="Dirección del ordenador" hint="Está en Ajustes, Este dispositivo, en la Nova de ese ordenador.">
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
          <Field
            label="Token de acceso"
            hint={current ? "Déjalo vacío solo si es el mismo ordenador con otra dirección." : "Se guarda en el llavero de este dispositivo."}
          >
            <input
              required={!current}
              type="password"
              autoComplete="off"
              value={token}
              onChange={(event) => setToken(event.target.value)}
              className={inputClass}
            />
          </Field>
          {mode === "device" && (
            <p className="text-sm text-soft">Al conectar, «Quién contesta» pasará a Automático.</p>
          )}
          {error && (
            <p role="alert" className="break-words text-sm text-bad">
              {error}{current && " Sigue guardado el ordenador anterior."}
            </p>
          )}
          <div className="flex flex-wrap gap-2">
            <Button type="submit" variant="primary" className="min-h-11" disabled={busy}>
              {busy ? "Conectando…" : "Conectar"}
            </Button>
            {current && (
              <Button variant="ghost" className="min-h-11" disabled={busy} onClick={() => setOpen(false)}>
                Cancelar
              </Button>
            )}
          </div>
        </form>
      )}
    </Section>
  );
}

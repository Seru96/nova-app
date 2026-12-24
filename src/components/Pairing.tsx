import { Cpu, Laptop, Smartphone } from "lucide-react";
import { useState } from "react";
import { api } from "../lib/api";
import { useStore } from "../store";
import { Button, Field, inputClass, Spinner } from "./ui";

export function Pairing() {
  const info = useStore((state) => state.info);
  const connection = useStore((state) => state.connection);
  const attempt = useStore((state) => state.attempt);
  const device = useStore((state) => state.device);
  const setAnswerMode = useStore((state) => state.setAnswerMode);
  const [remote, setRemote] = useState(false);
  const [url, setUrl] = useState(info?.remote_url ?? "");
  const [token, setToken] = useState("");

  if (!info || !connection) {
    return (
      <main className="grid h-full place-items-center">
        <Spinner label="Abriendo Nova…" />
      </main>
    );
  }

  const connecting = connection.state === "connecting";
  const showForm = remote || !info.can_host;

  return (
    <main className="safe-top safe-bottom h-full overflow-y-auto">
      <div className="mx-auto flex min-h-full max-w-md flex-col justify-center gap-8 px-5 py-10">
        <header className="space-y-3">
          <img src="/nova.svg" alt="" className="size-12" />
          <h1 className="font-serif text-3xl">Conecta con tu Nova</h1>
          <p className="text-soft">
            {info.can_host
              ? "Este ordenador puede ser el Nodo Cerebro: aquí viven el modelo, tu correo y tus datos."
              : "Tu Nova vive en tu ordenador. Este dispositivo se conecta a él por tu red privada."}
          </p>
        </header>

        {connection.state === "rejected" && (
          <p role="alert" className="text-bad">
            El token ya no es válido. Copia el actual en Ajustes, en el ordenador donde se ejecuta Nova.
          </p>
        )}

        {info.can_host && (
          <div className="grid gap-3">
            <Button
              variant="primary"
              className="min-h-12"
              icon={<Laptop size={18} aria-hidden />}
              disabled={connecting}
              onClick={() => attempt(api.connectLocal)}
            >
              Usar este ordenador
            </Button>
            {!remote && (
              <Button className="min-h-12" icon={<Smartphone size={18} aria-hidden />} onClick={() => setRemote(true)}>
                Conectar con otro ordenador
              </Button>
            )}
          </div>
        )}

        {showForm && (
          <form
            className="space-y-4"
            onSubmit={(event) => {
              event.preventDefault();
              void attempt(() => api.connectRemote(url.trim(), token.trim()));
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
            <Field label="Token de acceso" hint="Se guarda en el llavero de este dispositivo.">
              <input
                required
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
        )}

        {device && (
          <div className="space-y-2 border-t border-line pt-6">
            <Button className="min-h-12 w-full" onClick={async () => {
              await setAnswerMode("device");
              useStore.getState().setView("settings");
            }}>
              Usar un modelo de la nube
            </Button>
            {device.status.available && (
              <Button className="min-h-12 w-full" icon={<Cpu size={18} aria-hidden />} onClick={() => setAnswerMode("device")}>
                Usar {device.status.model} en este {device.status.device}
              </Button>
            )}
            <p className="text-sm text-soft">
              {device.cloud && device.cloud.engine !== "apple"
                ? device.status.detail ?? "Este modelo necesita internet, aunque tu ordenador esté apagado."
                : device.status.available
                ? "Con el modelo de Apple Intelligence que ya trae. Es más limitado y no puede usar tu ordenador ni tu correo. Puedes cambiarlo en Ajustes."
                : `Para usar Nova sin ordenador: ${device.status.detail}`}
            </p>
          </div>
        )}
      </div>
    </main>
  );
}

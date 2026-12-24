import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { providers } from "../lib/device";
import type { DeviceCloudState, DeviceEngine, KeyProvider } from "../lib/protocol";
import { useStore } from "../store";
import { Button, inputClass, Section } from "./ui";

const links = {
  claude: "https://platform.claude.com/settings/keys",
  gemini: "https://aistudio.google.com/apikey",
  openai: "https://platform.openai.com/api-keys",
};

function external(url: string) {
  return useStore.getState().attempt(() => api.openExternal(url));
}

export function ManageUsage() {
  return (
    <button type="button" className="text-accent underline" onClick={() => void external("https://chatgpt.com/settings/usage")}>
      Gestionar uso
    </button>
  );
}

function change(action: () => Promise<unknown>) {
  const { attempt, refreshDevice } = useStore.getState();
  return attempt(async () => {
    try {
      await action();
    } finally {
      await refreshDevice();
    }
  });
}

function Choose({ engine, cloud }: { engine: DeviceEngine; cloud: DeviceCloudState }) {
  return (
    <Button disabled={cloud.engine === engine} onClick={() => change(() => api.deviceChoose(engine))}>
      {cloud.engine === engine ? "Seleccionado" : `Usar ${providers[engine]}`}
    </Button>
  );
}

function KeySettings({ provider, cloud }: { provider: KeyProvider; cloud: DeviceCloudState }) {
  const [key, setKey] = useState("");
  const [model, setModel] = useState(cloud.models[provider]);
  const name = providers[provider];
  const save = (paste: boolean) => change(async () => {
    let value = key;
    if (paste) {
      try {
        value = await navigator.clipboard.readText();
      } catch {
        throw new Error("No se pudo leer el portapapeles. Pega la clave en el campo y pulsa Guardar.");
      }
    }
    if (!value.trim()) throw new Error("Pega la clave antes de guardarla.");
    await api.deviceSetKey(provider, value.trim());
    setKey("");
  });

  return (
    <div className="space-y-2 border-t border-line pt-4">
      <h3 className="font-medium">{name}</h3>
      {provider !== "gemini" && <p className="text-sm text-soft">Se paga aparte de tu suscripción, según lo que uses.</p>}
      {cloud.configured.includes(provider) ? (
        <>
          <div className="flex flex-wrap items-center gap-2 text-sm">
            <span className="mr-auto text-soft">Clave guardada</span>
            <Choose engine={provider} cloud={cloud} />
            <Button variant="ghost" onClick={() => change(() => api.deviceSetKey(provider, ""))}>Quitar</Button>
          </div>
          <div className="flex gap-2">
            <input aria-label={`Modelo de ${name}`} className={inputClass} value={model}
              autoCapitalize="none" spellCheck={false} onChange={(event) => setModel(event.target.value)} />
            <Button disabled={!model.trim() || model.trim() === cloud.models[provider]}
              onClick={() => change(() => api.deviceSetModel(provider, model.trim()))}>Guardar</Button>
          </div>
        </>
      ) : (
        <>
          <div className="flex items-center gap-2">
            <button type="button" className="shrink-0 text-sm text-accent" onClick={() => void external(links[provider])}>Crear clave</button>
            <Button onClick={() => save(true)}>Pegar</Button>
            <input type="password" autoComplete="off" placeholder="Clave" aria-label={`Clave de ${name}`}
              className={`${inputClass} min-w-0`} value={key} onChange={(event) => setKey(event.target.value)}
              onKeyDown={(event) => { if (event.key === "Enter") { event.preventDefault(); void save(false); } }} />
          </div>
          {key && <Button onClick={() => save(false)}>Guardar</Button>}
        </>
      )}
    </div>
  );
}

export function DeviceCloud({ cloud }: { cloud: DeviceCloudState }) {
  const { account } = cloud;
  const [pending, setPending] = useState(false);
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    if (account.enabled && !localStorage.getItem("nova-chatgpt-welcome")) {
      if (dialog.current?.showModal) dialog.current.showModal();
      else window.alert("Cuando elijas ChatGPT, Nova usará tu plan o créditos. Gestiona el uso en los ajustes de ChatGPT.");
      localStorage.setItem("nova-chatgpt-welcome", "1");
    }
  }, [account.enabled]);

  async function login() {
    setPending(true);
    await change(async () => {
      await api.chatgptLogin();
      await api.chatgptModels();
    });
    setPending(false);
  }

  return (
    <Section title={`Modelos de la nube en este ${cloud.apple.device}`}
      hint="Lo que escribas, con esa conversación, se envía a la empresa que elijas. Las claves se quedan en el llavero de este dispositivo.">
      <div className="space-y-2">
        <h3 className="font-medium">ChatGPT</h3>
        <p className="text-sm text-soft">Usa tu plan de ChatGPT, sin clave</p>
        {account.email && <p className="text-sm wrap-anywhere">{account.email}</p>}
        {account.enabled ? (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <select aria-label="Modelo de ChatGPT" value={cloud.models.chatgpt} className={inputClass}
                onChange={(event) => void change(() => api.deviceSetModel("chatgpt", event.target.value))}>
                {account.models.map(({ slug, display_name }) => <option key={slug} value={slug}>{display_name}</option>)}
              </select>
              <Choose engine="chatgpt" cloud={cloud} />
              <Button variant="ghost" onClick={() => change(api.chatgptModels)}>
                {account.paused ? "Reanudar el uso del plan" : "Actualizar modelos"}
              </Button>
              <Button variant="ghost" onClick={login}>Volver a iniciar sesión</Button>
            </div>
            <ManageUsage />
          </>
        ) : (
          <>
            {account.email && <p className="text-sm text-soft">Autoriza el uso del plan o añade una clave de OpenAI.</p>}
            <Button variant="primary" onClick={login}>{account.email ? "Activar mi plan" : "Continuar con ChatGPT"}</Button>
          </>
        )}
        {pending && <Button variant="ghost" onClick={() => change(api.chatgptCancelLogin)}>Cancelar</Button>}
        {account.email && <Button variant="ghost" onClick={() => change(api.chatgptLogout)}>Cerrar sesión</Button>}
        <dialog ref={dialog} className="m-auto w-80 max-w-full space-y-3 rounded-xl bg-card p-5 text-ink">
          <h3 className="font-semibold">Estás usando tu plan de ChatGPT</h3>
          <p>Cuando elijas ChatGPT en Nova, las respuestas consumirán uso de tu plan o créditos. Puedes revisar los límites en los ajustes de ChatGPT.</p>
          <div className="flex items-center justify-between"><ManageUsage /><Button onClick={() => dialog.current?.close()}>Entendido</Button></div>
        </dialog>
      </div>
      {(["claude", "gemini", "openai"] as const).map((provider) => (
        <KeySettings key={provider} provider={provider} cloud={cloud} />
      ))}
    </Section>
  );
}

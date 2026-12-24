import { Computers } from "./components/Computers";
import { Menu, X } from "lucide-react";
import { useEffect, useState } from "react";
import { ArtifactPanel } from "./components/Artifact";
import { Chat } from "./components/Chat";
import { Pairing } from "./components/Pairing";
import { Proactive } from "./components/Proactive";
import { DeviceSettings, SettingsView } from "./components/SettingsView";
import { Sidebar } from "./components/Sidebar";
import { IconButton } from "./components/ui";
import { answerer } from "./lib/device";
import { errorText, useStore } from "./store";

export function App() {
  const start = useStore((state) => state.start);
  const connection = useStore((state) => state.connection?.state);
  // Con un modelo propio, el móvil no tiene que esperar al ordenador.
  const alone = useStore(
    ({ device, resuming }) => device?.mode === "device" || (resuming && device?.mode === "auto" && device.status.available),
  );
  useSafeDrops();

  useEffect(() => {
    let stopped = false;
    let stop: (() => void) | undefined;
    start()
      .then((cleanup) => {
        if (stopped) cleanup();
        else stop = cleanup;
      })
      .catch((error: unknown) => useStore.getState().notify("error", errorText(error)));
    return () => {
      stopped = true;
      stop?.();
    };
  }, [start]);

  return (
    <>
      {connection === "connecting" || connection === "connected" || connection === "reconnecting" || (connection && alone) ? <Workspace /> : <Pairing />}
      <Toasts />
    </>
  );
}

/** Un archivo soltado fuera del chat sustituiría la app por ese archivo. */
function useSafeDrops() {
  useEffect(() => {
    const ignore = (event: DragEvent) => event.preventDefault();
    window.addEventListener("dragover", ignore);
    window.addEventListener("drop", ignore);
    return () => {
      window.removeEventListener("dragover", ignore);
      window.removeEventListener("drop", ignore);
    };
  }, []);
}

function Workspace() {
  const view = useStore((state) => state.view);
  const connection = useStore((state) => state.connection);
  const device = useStore((state) => state.device);
  const profile = useStore((state) => state.profile);
  const canHost = useStore((state) => state.info?.can_host);
  const [choosing, setChoosing] = useState(false);
  const computer = connection?.computer;
  const name = profile?.computers.find((c) => c.id === computer)?.name ?? "tu ordenador";
  const others = (profile?.computers.length ?? 0) + Number(!!canHost) > 1;
  useEffect(() => setChoosing(false), [connection?.state, computer]);
  const onDevice = answerer(connection, device) === "device";
  const paired = connection?.state === "connected" || connection?.state === "reconnecting";
  const title = useStore((state) => state.brain.conversations.find((item) => item.id === state.conversationId)?.title);
  const artifact = useStore((state) => (state.artifactId ? state.brain.artifacts[state.artifactId] : undefined));
  const writing = useStore((state) => state.artifactId !== null && state.brain.writing.includes(state.artifactId));
  const [menu, setMenu] = useState(false);
  const split = view === "chat" && artifact;

  useEffect(() => {
    if (!menu) return;
    const close = (event: KeyboardEvent) => event.key === "Escape" && setMenu(false);
    window.addEventListener("keydown", close);
    return () => window.removeEventListener("keydown", close);
  }, [menu]);

  return (
    <div className="flex h-full">
      <div className="hidden w-64 shrink-0 border-r border-line md:block">
        <Sidebar onNavigate={() => {}} />
      </div>
      {menu && (
        <div className="fixed inset-0 z-30 md:hidden">
          <button type="button" aria-label="Cerrar el menú" className="absolute inset-0 bg-black/40" onClick={() => setMenu(false)} />
          <div className="relative h-full w-72 max-w-[85vw]">
            <Sidebar onNavigate={() => setMenu(false)} />
          </div>
        </div>
      )}

      <div className="safe-top flex min-w-0 flex-1 flex-col">
        <header className={`flex min-h-12 items-center gap-1 border-b border-line px-2 md:px-5 ${view === "chat" ? "" : "md:hidden"}`}>
          <IconButton label="Abrir el menú" className="md:hidden" onClick={() => setMenu(true)}>
            <Menu size={20} />
          </IconButton>
          <p className="truncate text-sm font-medium">
            {view === "chat" ? (title ?? "Nueva conversación") : view === "settings" ? "Ajustes" : "Centro Proactivo"}
          </p>
        </header>
        {connection?.state === "reconnecting" && (
          <p role="status" className="border-b border-line bg-hover px-5 py-2 text-sm">
            {onDevice
              ? `Sin conexión con ${name}. Mientras vuelve, contesta este ${device?.status.device}.`
              : `Sin conexión con ${name}. Reintentando… ${connection.error}`}
            {!onDevice && device?.mode === "auto" && ` ${device.status.detail ?? ""}`}
            {others && <button className="ml-2 underline" aria-expanded={choosing} onClick={() => setChoosing(!choosing)}>Elegir otro</button>}
          </p>
        )}
        {choosing && connection?.state === "reconnecting" && (
          <div className="max-h-[55vh] overflow-auto border-b border-line p-3">
            <Computers onDone={() => setChoosing(false)} />
          </div>
        )}
        <main className="min-h-0 flex-1">
          {view === "chat" ? (
            <Chat />
          ) : view === "settings" ? (
            paired ? <SettingsView key={computer} /> : <DeviceSettings />
          ) : paired ? (
            <Proactive key={computer} />
          ) : (
            <p className="mx-auto max-w-2xl px-5 py-8 text-soft">
              El Centro Proactivo vigila tu correo desde el ordenador. Conéctate a él para ver los avisos.
            </p>
          )}
        </main>
      </div>

      {split && (
        <div className="safe-top safe-bottom fixed inset-0 z-20 bg-card lg:static lg:min-w-0 lg:flex-1 lg:border-l lg:border-line">
          <ArtifactPanel key={artifact.id} artifact={artifact} writing={writing} />
        </div>
      )}
    </div>
  );
}

function Toasts() {
  const toasts = useStore((state) => state.toasts);
  const dismiss = useStore((state) => state.dismiss);
  return (
    <div role="status" className="safe-top pointer-events-none fixed inset-x-0 top-3 z-40 flex flex-col items-center gap-2 px-4">
      {toasts.map((toast) => (
        <div key={toast.id} className="pointer-events-auto flex max-w-lg items-center gap-2 rounded-lg border border-line bg-card py-1 pr-1 pl-4 text-sm">
          <span className={`min-w-0 break-words ${toast.level === "error" ? "text-bad" : ""}`}>{toast.message}</span>
          <IconButton label="Cerrar" onClick={() => dismiss(toast.id)}>
            <X size={16} />
          </IconButton>
        </div>
      ))}
    </div>
  );
}

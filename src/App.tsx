import { Computers } from "./components/Computers";
import { Menu, PanelRight, X } from "./components/icons";
import { useEffect, useRef, useState } from "react";
import { ArtifactPanel } from "./components/Artifact";
import { ModelPicker } from "./components/ModelPicker";
import { ProjectPanel, Projects, ProjectHeader } from "./components/Projects";
import { Chat } from "./components/Chat";
import { Pairing } from "./components/Pairing";
import { PairRequest } from "./components/PairingCode";
import { Proactive } from "./components/Proactive";
import { DeviceSettings, SettingsView } from "./components/SettingsView";
import { Rail, Sidebar } from "./components/Sidebar";
import { Grabber, IconButton } from "./components/ui";
import { answerer } from "./lib/device";
import type { Project } from "./lib/protocol";
import { remember, remembered } from "./lib/remember";
import { useSheetDrag } from "./lib/sheet";
import { useWide } from "./lib/wide";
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
      <PairRequest />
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
  const pending = useStore((s) => s.brain.alerts.some((a) => a.status === "pending"));
  const projectId = useStore((s) => s.projectId);
  const artifact = useStore((state) => (state.artifactId ? state.brain.artifacts[state.artifactId] : undefined));
  const writing = useStore((state) => state.artifactId !== null && state.brain.writing.includes(state.artifactId));
  const openArtifact = useStore((s) => s.openArtifact);
  const rightPanel = useStore((s) => s.rightPanel);
  const showRightPanel = useStore((s) => s.showRightPanel);
  const showThreads = useStore((s) => s.showProjectPanel);
  const [menu, setMenu] = useState(false);
  const [sidebar, setSidebar] = useState(() => remembered("nova-left-panel", false));
  const [searching, setSearching] = useState(false);
  const [large, setLarge] = useState(false);
  const wide = useWide();
  const open = view === "chat" ? artifact : undefined;
  const project = useStore((s) => (s.view === "chat" ? s.brain.projects.find((p) => p.id === s.projectId) : undefined));
  const threads = useStore((s) => s.projectPanel) && project !== undefined && !wide;
  const enlarged = large && wide && open !== undefined;
  // Con algo encima, lo de detrás no recibe el teclado ni el lector de pantalla.
  const covered = enlarged || (!wide && (threads || open !== undefined));
  const swipe = useRef<{ x: number; y: number } | null>(null);

  const toggleSidebar = (next: boolean, search = false) => {
    remember("nova-left-panel", next);
    setSidebar(next);
    setSearching(search);
  };

  useEffect(() => {
    if (!open) setLarge(false);
  }, [open]);

  useEffect(() => {
    if (!menu && !covered) return;
    const close = (event: KeyboardEvent) => {
      // En un campo o en una pregunta, Escape es suyo.
      const target = event.target as HTMLElement;
      if (event.key !== "Escape" || event.defaultPrevented || target.isContentEditable || target.closest("dialog, input, textarea")) return;
      if (menu) setMenu(false);
      else if (enlarged) setLarge(false);
      else if (threads) showThreads(false);
      else openArtifact(null);
    };
    window.addEventListener("keydown", close);
    return () => window.removeEventListener("keydown", close);
  }, [menu, covered, enlarged, threads, showThreads, openArtifact]);

  return (
    <div
      className="flex h-full"
      onTouchStart={({ touches }) => {
        const touch = touches[0]!;
        swipe.current = touches.length === 1 && !covered && (menu || touch.clientX < 28) ? { x: touch.clientX, y: touch.clientY } : null;
      }}
      onTouchEnd={({ changedTouches }) => {
        const start = swipe.current;
        swipe.current = null;
        if (!start || window.matchMedia("(min-width: 768px)").matches) return;
        const across = changedTouches[0]!.clientX - start.x;
        if (Math.abs(across) < 56 || Math.abs(changedTouches[0]!.clientY - start.y) > Math.abs(across)) return;
        setMenu(across > 0);
      }}
    >
      <div inert={covered} className="hidden shrink-0 md:block">
        {sidebar ? (
          <div className="h-full w-68">
            <Sidebar searching={searching} onNavigate={() => {}} onClose={() => toggleSidebar(false)} />
          </div>
        ) : (
          <Rail onOpen={(search) => toggleSidebar(true, search)} />
        )}
      </div>
      {menu && (
        <div className="fixed inset-0 z-30 md:hidden">
          <button type="button" aria-label="Cerrar el menú" className="shade absolute inset-0 bg-black/40" onClick={() => setMenu(false)} />
          <div className="drawer relative h-full w-76 max-w-[86vw]">
            <Sidebar onNavigate={() => setMenu(false)} onClose={() => setMenu(false)} />
          </div>
        </div>
      )}

      <div inert={covered} className="safe-top flex min-w-0 flex-1 flex-col">
        <header className={`relative z-10 flex min-h-15 items-center gap-1 px-2 md:px-3 ${view === "chat" ? "" : "md:hidden"}`}>
          <IconButton label={pending ? "Abrir el menú, hay avisos pendientes" : "Abrir el menú"} className="relative min-h-11 min-w-11 md:hidden" onClick={() => setMenu(true)}>
            <Menu size={22} />
            {pending && <span className="absolute top-2.5 right-2 size-2.5 rounded-full bg-fill ring-2 ring-page" />}
          </IconButton>
          {view === "chat" ? (
            <>
              <ModelPicker />
              <ProjectHeader />
              {(wide ? project || open : project) && (
                <IconButton
                  label={wide ? (rightPanel ? "Plegar el panel derecho" : "Abrir el panel derecho") : "Ver los hilos del proyecto"}
                  aria-expanded={wide ? rightPanel : threads}
                  className="min-h-11 min-w-11"
                  onClick={() => (wide ? showRightPanel(!rightPanel) : showThreads(true))}
                >
                  <PanelRight size={22} />
                </IconButton>
              )}
            </>
          ) : (
            <p className="truncate font-serif text-lg">
              {view === "settings" ? "Ajustes" : view === "proactive" ? "Centro Proactivo" : "Proyectos"}
            </p>
          )}
        </header>
        {connection?.state === "reconnecting" && (
          <p role="status" className="border-b border-line bg-hover px-5 py-2 text-sm">
            {onDevice && !projectId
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
            <Chat key={projectId} />
          ) : view === "projects" ? (
            <Projects key={computer} />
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

      {project && wide && rightPanel && !open && (
        <div className="safe-top safe-bottom h-full w-88 shrink-0 overflow-y-auto border-l border-line">
          <ProjectPanel key={project.id} project={project} />
        </div>
      )}
      {threads && <ThreadsSheet project={project} onClose={() => showThreads(false)} />}
      {open && (
        <>
          <button type="button" aria-label="Cerrar" className="shade fixed inset-0 z-20 bg-black/40 lg:hidden" onClick={() => openArtifact(null)} />
          {/* Siempre el mismo elemento: así un Word a medio editar sigue abierto al ampliarlo o plegarlo. */}
          <div
            data-sheet
            className={`sheet fixed z-30 bg-card lg:animate-none ${
              enlarged
                ? "safe-top safe-bottom inset-0"
                : `safe-bottom inset-x-0 top-[calc(env(safe-area-inset-top)+0.625rem)] bottom-0 overflow-hidden rounded-t-2xl lg:static lg:min-w-0 lg:flex-1 lg:rounded-none lg:border-l lg:border-line ${rightPanel ? "" : "lg:hidden"}`
            }`}
          >
            <ArtifactPanel key={open.id} artifact={open} writing={writing} large={enlarged} onLarge={setLarge} />
          </div>
        </>
      )}
    </div>
  );
}

/** En pantallas estrechas, los hilos suben desde abajo. */
function ThreadsSheet({ project, onClose }: { project: Project; onClose: () => void }) {
  const drag = useSheetDrag(onClose);
  return (
    <>
      <button type="button" aria-label="Cerrar" className="shade fixed inset-0 z-20 bg-black/40" onClick={onClose} />
      <div data-sheet className="sheet fixed inset-x-0 top-[calc(env(safe-area-inset-top)+0.625rem)] bottom-0 z-30 flex flex-col overflow-hidden rounded-t-2xl bg-page">
        <div {...drag} className="flex shrink-0 touch-none items-center gap-1 px-2 pt-3 pb-1">
          <Grabber />
          <IconButton label="Cerrar" className="min-h-11 min-w-11" onClick={onClose}>
            <X size={20} />
          </IconButton>
          <p className="font-medium">Proyecto</p>
        </div>
        <div className="safe-bottom min-h-0 flex-1 overflow-y-auto overscroll-contain">
          <ProjectPanel key={project.id} project={project} />
        </div>
      </div>
    </>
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

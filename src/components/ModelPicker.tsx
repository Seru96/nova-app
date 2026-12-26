import { Check, ChevronDown, LoaderCircle } from "./icons";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { modelMenu } from "../lib/choices";
import { isCloud, isDeviceRun } from "../lib/device";
import type { DeviceEngine, ModelChoice } from "../lib/protocol";
import { useStore } from "../store";

const row = "flex min-h-11 w-full items-center gap-2 rounded-lg px-3 py-2 text-left hover:bg-hover focus:bg-hover disabled:opacity-50";

export function ModelPicker() {
  const brain = useStore((state) => state.brain);
  const connection = useStore((state) => state.connection);
  const device = useStore((state) => state.device);
  const attempt = useStore((state) => state.attempt);
  const setAnswerMode = useStore((state) => state.setAnswerMode);
  const [choices, setChoices] = useState<ModelChoice[]>([]);
  const [pending, setPending] = useState<ModelChoice | null>(null);
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const request = useRef(0);
  const { groups, label, loading, error, outdated, computer } = modelMenu(brain, connection, device, choices);
  const chosen = groups.flatMap((group) => group.options).find((option) => option.checked);
  // Dónde trabaja: en el ordenador, en este dispositivo o en la nube.
  const place = !chosen ? "" :
    chosen.model ? (chosen.model.place === "cloud" ? "en la nube" : `en ${brain.nodeName || "tu ordenador"}`) :
    chosen.engine && isCloud(chosen.engine) ? "en la nube" : `en este ${device?.status.device ?? "dispositivo"}`;
  const busy = brain.activeRuns.some((id) => !isDeviceRun(id));

  function refresh() {
    const id = ++request.current;
    // Si falla, sigue a la vista la última lista: el error saldrá al elegir.
    api.modelChoices().then(
      (list) => id === request.current && setChoices(list),
      () => {},
    );
  }

  useEffect(() => {
    if (computer) refresh();
    else setChoices([]);
    return () => { request.current++; };
  }, [computer, brain.engine.engine, brain.revision]);

  function close() {
    setOpen(false);
    button.current?.focus();
  }

  useLayoutEffect(() => {
    const panel = menu.current;
    if (!open || !panel) return;
    const fit = () => {
      if (!button.current) return;
      const rect = button.current.getBoundingClientRect();
      panel.style.left = Math.min(0, window.innerWidth - rect.left - panel.offsetWidth - 12) + "px";
      panel.style.maxHeight = Math.max(0, window.innerHeight - rect.bottom - 20) + "px";
    };
    const outside = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!panel.contains(target) && !button.current?.contains(target)) close();
    };
    fit();
    const checked = panel.querySelector<HTMLButtonElement>('button[aria-checked="true"]:enabled');
    (checked ?? panel.querySelector<HTMLButtonElement>("button:enabled") ?? panel).focus();
    window.addEventListener("resize", fit);
    document.addEventListener("pointerdown", outside);
    return () => {
      window.removeEventListener("resize", fit);
      document.removeEventListener("pointerdown", outside);
    };
  }, [open]);

  async function select(model: ModelChoice | null, engine?: DeviceEngine, local?: string) {
    close();
    if (!model) {
      if (engine) await attempt(async () => {
        if (local) await api.deviceSetModel("local", local);
        await api.deviceChoose(engine);
        await useStore.getState().refreshDevice();
        await setAnswerMode("device");
      });
      return;
    }
    request.current++;
    setPending(model);
    const list = await attempt(() => api.chooseModel(model.id));
    request.current++;
    if (list) setChoices(list);
    setPending(null);
  }

  return (
    <div className="relative max-w-full min-w-0 shrink-0 text-sm max-md:max-w-[55%]">
      <button
        ref={button}
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-disabled={!!pending}
        className={`flex min-h-11 max-w-full items-center gap-2 rounded-lg pr-2.5 pl-3 text-[17px] font-medium hover:bg-hover ${error && !pending ? "text-bad" : ""}`}
        onClick={() => {
          if (open) return close();
          if (pending) return;
          if (computer) refresh();
          // Puede haber modelos nuevos en las carpetas del dispositivo.
          if (device?.cloud?.local) void attempt(useStore.getState().refreshDevice);
          setOpen(true);
        }}
        onKeyDown={(event) => {
          if (event.key === "ArrowDown" || event.key === "ArrowUp") {
            event.preventDefault();
            event.currentTarget.click();
          }
        }}
      >
        {loading && !pending && <LoaderCircle size={16} className="shrink-0 animate-spin" aria-hidden />}
        <span className="truncate">{pending?.name ?? label}</span>
        {place && !pending && <span className="hidden max-w-56 truncate font-normal text-soft md:block">{place}</span>}
        <ChevronDown size={16} className="shrink-0" aria-hidden />
      </button>
      {open && (
        <div
          ref={menu}
          role="menu"
          aria-label="Modelo"
          tabIndex={-1}
          className="absolute top-full left-0 z-20 mt-1 w-84 max-w-[calc(100vw-24px)] overflow-y-auto overscroll-contain rounded-xl border border-line bg-card p-1.5 wrap-anywhere shadow-lift"
          onKeyDown={(event) => {
            const key = event.key;
            if (key === "Tab") return close();
            if (!["Escape", "ArrowUp", "ArrowDown", "Home", "End"].includes(key)) return;
            event.preventDefault();
            event.stopPropagation();
            if (key === "Escape") return close();
            const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("button:enabled"));
            if (!items.length) return;
            const index = items.findIndex((item) => item === document.activeElement);
            const last = items.length - 1;
            const next = key === "Home" ? 0 : key === "End" ? last :
              key === "ArrowUp" ? (index <= 0 ? last : index - 1) : (index + 1) % items.length;
            items[next]?.focus();
          }}
        >
          {outdated ? (
            <p className="p-3">Actualiza Nova en tu ordenador para elegir el modelo desde aquí.</p>
          ) : (
            <>
              {device?.mode === "device" && (
                <button type="button" role="menuitem" className={row} onClick={() => {
                  close();
                  void setAnswerMode("auto");
                }}>
                  Volver a tu ordenador
                </button>
              )}
              {computer && busy && <p className="px-3 py-2 text-soft">Podrás cambiarlo cuando termine</p>}
              {groups.map(({ title, options }) => (
                <div key={title} role="group" aria-label={title}>
                  <p aria-hidden className="px-3 pt-2 text-xs font-medium text-soft">{title}</p>
                  {options.map(({ model, name, checked, details, engine, local, disabled }) => (
                    <button
                      key={model?.id ?? local ?? engine}
                      type="button"
                      role="menuitemradio"
                      aria-checked={checked}
                      disabled={model ? busy : disabled || brain.activeRuns.some(isDeviceRun)}
                      className={row}
                      onClick={() => void select(model, engine, local)}
                    >
                      <span className="flex-1">
                        {name}
                        {details.map((detail, index) => (
                          <span key={index} className="block text-xs text-soft">{detail}</span>
                        ))}
                      </span>
                      {checked && <Check size={16} className="shrink-0 text-accent" aria-hidden />}
                    </button>
                  ))}
                </div>
              ))}
              {(computer || device?.cloud?.local) && (
                <button type="button" role="menuitem" className={row} onClick={() => {
                  close();
                  useStore.getState().navigate(() => useStore.setState({ view: "settings", findingModels: computer ? "computer" : "device" }));
                }}>
                  Buscar más modelos
                </button>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}

import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { screenStatus } from "../lib/screen";
import { useStore } from "../store";
import { ScreenPointer } from "./icons";
import { IconButton } from "./ui";

/** Enciende «Usar la pantalla» para el mensaje siguiente. El límite lo pone siempre el modo de Ajustes. */
export function ScreenButton({ onReady }: { onReady: () => void }) {
  const on = useStore((state) => state.screen);
  const asked = useStore((state) => state.screenAsked);
  const status = useStore((state) => screenStatus(state.connection, state.device, state.brain.engine));
  const { attempt, notify } = useStore.getState();
  const [open, setOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const area = useRef<HTMLDivElement>(null);
  const mode = status?.mode;

  const light = () => {
    useStore.setState({ screen: mode !== "off" });
    setOpen(mode !== "live");
    if (mode === "live") onReady();
  };

  // El atajo y el menú de la bandeja hacen lo mismo que pulsar el botón.
  useEffect(() => {
    if (!asked || !mode) return;
    useStore.setState({ screenAsked: false });
    light();
    onReady();
  }, [asked, mode]);

  useEffect(() => {
    if (!open) return;
    const outside = (event: PointerEvent) => !area.current?.contains(event.target as Node) && setOpen(false);
    const escape = (event: KeyboardEvent) => event.key === "Escape" && setOpen(false);
    window.addEventListener("pointerdown", outside);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("pointerdown", outside);
      window.removeEventListener("keydown", escape);
    };
  }, [open]);

  if (!status) return null;

  const choose = async (next: "dry_run" | "live") => {
    setSaving(true);
    const saved = await attempt(async () => {
      if (next !== mode) {
        const { settings } = await api.settings();
        await api.saveSettings({ ...settings, computer: { ...settings.computer, mode: next } });
      }
      return true;
    });
    setSaving(false);
    if (!saved) return;
    if (next === "live") notify("info", "Nova ya puede controlar la pantalla. Pulsa Esc dos veces para pararla.");
    useStore.setState({ screen: true });
    setOpen(false);
    onReady();
  };

  const option = (title: string, hint: string, next: "dry_run" | "live") => (
    <button
      type="button"
      disabled={saving}
      onClick={() => void choose(next)}
      className="block min-h-11 w-full rounded-lg px-3 py-2.5 text-left hover:bg-hover disabled:opacity-40"
    >
      <span className="block text-sm font-medium">{title}</span>
      <span className="block text-sm text-soft">{hint}</span>
    </button>
  );

  return (
    <div ref={area} className="relative">
      <IconButton
        label="Usar la pantalla"
        aria-pressed={on}
        aria-expanded={open}
        className={`size-11 rounded-full ${on ? "!bg-fill !text-fill-ink" : ""}`}
        onClick={() => {
          if (!on) return light();
          useStore.setState({ screen: false });
          setOpen(false);
        }}
      >
        <ScreenPointer size={22} aria-hidden />
      </IconButton>
      {open && (
        <div role="group" aria-label="Usar la pantalla" className="absolute -right-12 bottom-full z-20 mb-3 w-80 max-w-[85vw] rounded-xl border border-line bg-card p-1.5 shadow-lift">
          {option("Solo señalar", "Nova enseña dónde pulsaría, sin tocar nada.", "dry_run")}
          {option("Permitir que controle", "Usa el ratón y el teclado. Esc dos veces la para.", "live")}
        </div>
      )}
    </div>
  );
}

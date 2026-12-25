import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { PairingStatus, QrImage } from "../lib/protocol";
import { useStore } from "../store";
import { Check } from "./icons";
import { Button } from "./ui";

/** Margen blanco que pide el estándar para poder leerlo. */
const MARGIN = 4;

/**
 * Código QR para vincular un móvil. Solo está a la vista mientras se usa: caduca
 * a los cinco minutos y deja de valer al ocultarlo o al salir de Ajustes.
 */
export function PairingCode({ reachable, onAllow }: { reachable: boolean; onAllow: () => Promise<boolean> }) {
  const attempt = useStore((state) => state.attempt);
  const [image, setImage] = useState<QrImage | null>(null);
  const [status, setStatus] = useState<PairingStatus | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!image) return;
    let active = true;
    const timer = setInterval(() => {
      void api.pairingStatus().then((next) => {
        if (!active || next === "waiting") return;
        setStatus(next);
        setImage(null);
      }, () => {});
    }, 1000);
    return () => {
      active = false;
      clearInterval(timer);
      void api.stopPairing();
    };
  }, [image]);

  async function show() {
    setBusy(true);
    setStatus(null);
    const next = await attempt(async () => {
      if (!reachable && !(await onAllow())) return null;
      return api.startPairing();
    });
    setImage(next ?? null);
    setBusy(false);
  }

  if (image) {
    const side = image.size + MARGIN * 2;
    return (
      <div className="space-y-3">
        <svg
          viewBox={`${-MARGIN} ${-MARGIN} ${side} ${side}`}
          role="img"
          aria-label="Código QR para vincular un iPhone o un iPad"
          shapeRendering="crispEdges"
          className="w-full max-w-64 rounded-lg"
        >
          <rect x={-MARGIN} y={-MARGIN} width={side} height={side} fill="#fff" />
          <path d={image.path} fill="#000" />
        </svg>
        <p className="text-sm leading-5 text-soft">
          En el iPhone o el iPad, abre Nova y pulsa «Escanear código QR». Vale para un dispositivo y caduca en cinco minutos.
        </p>
        <Button onClick={() => setImage(null)}>Ocultar</Button>
      </div>
    );
  }

  return (
    <div className="space-y-3">
      {status === "used" && (
        <p role="status" className="flex items-center gap-2 text-sm text-good">
          <Check size={16} aria-hidden /> Dispositivo vinculado.
        </p>
      )}
      {status === "expired" && <p role="status" className="text-sm text-soft">El código QR ha caducado.</p>}
      {!reachable && (
        <p className="text-sm leading-5 text-warn">
          Ahora mismo solo se puede usar Nova desde este equipo. Al continuar, se abre también a los dispositivos de esta
          red, siempre con contraseña. Los datos viajan sin cifrar: hazlo solo en una red de confianza.
        </p>
      )}
      <Button variant="primary" disabled={busy} onClick={show}>
        {busy ? "Preparando…" : !reachable ? "Abrir a la red local y mostrar el código QR" : status ? "Mostrar otro código QR" : "Mostrar código QR"}
      </Button>
    </div>
  );
}

/** Enlace del código QR abierto desde la cámara del sistema. También podría venir de una web: se pregunta. */
export function PairRequest() {
  const link = useStore((state) => state.pairLink);
  const attempt = useStore((state) => state.attempt);
  const [connecting, setConnecting] = useState(false);
  if (!link) return null;
  const name = new URLSearchParams(link.slice(link.indexOf("?"))).get("n") || "este ordenador";
  const close = () => useStore.setState({ pairLink: null });

  async function accept() {
    setConnecting(true);
    await attempt(async () => {
      await api.pairComputer(link!);
      await useStore.getState().refreshComputers();
    });
    setConnecting(false);
    close();
  }

  return (
    <div className="fixed inset-0 z-40 grid place-items-center bg-black/40 p-5">
      <div role="alertdialog" aria-modal="true" aria-labelledby="pair-title" aria-describedby="pair-text" className="w-full max-w-sm space-y-4 rounded-xl border border-line bg-card p-5">
        <h2 id="pair-title" className="break-words font-serif text-xl">¿Conectar con «{name}»?</h2>
        <p id="pair-text" className="text-sm text-soft">Acepta solo si acabas de escanear el código QR en tu ordenador.</p>
        <div className="flex gap-2">
          <Button variant="primary" className="min-h-11" autoFocus disabled={connecting} onClick={() => useStore.getState().navigate(() => void accept())}>
            {connecting ? "Conectando…" : "Conectar"}
          </Button>
          <Button variant="ghost" className="min-h-11" disabled={connecting} onClick={close}>Cancelar</Button>
        </div>
      </div>
    </div>
  );
}

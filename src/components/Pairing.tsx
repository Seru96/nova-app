import { Cpu } from "./icons";
import { isCloud } from "../lib/device";
import { useStore } from "../store";
import { Computers } from "./Computers";
import { Logo } from "./Logo";
import { Button, Spinner } from "./ui";

export function Pairing() {
  const info = useStore((state) => state.info);
  const connection = useStore((state) => state.connection);
  const device = useStore((state) => state.device);
  const setAnswerMode = useStore((state) => state.setAnswerMode);
  if (!info || !connection) {
    return (
      <main className="grid h-full place-items-center">
        <Spinner label="Abriendo Nova…" />
      </main>
    );
  }

  return (
    <main className="safe-top safe-bottom h-full overflow-y-auto">
      <div className="mx-auto flex min-h-full max-w-md flex-col justify-center gap-8 px-5 py-10">
        <header className="space-y-3">
          <Logo stroke={12} className="size-14" />
          <h1 className="font-serif text-3xl">Conecta con tu Nova</h1>
          <p className="text-soft">
            {info.can_host
              ? "Este ordenador puede ser el Nodo Cerebro: aquí viven el modelo, tu correo y tus datos."
              : "Tu Nova vive en tu ordenador. Este dispositivo se conecta a él por tu red privada."}
          </p>
        </header>

        <Computers pairing />

        {device && (
          <div className="space-y-2 border-t border-line pt-6">
            <Button className="min-h-12 w-full" onClick={async () => {
              await setAnswerMode("device");
              useStore.getState().setView("settings");
            }}>
              {device.cloud?.local ? "Usar tus modelos o uno de la nube" : "Usar un modelo de la nube"}
            </Button>
            {device.status.available && (
              <Button className="min-h-12 w-full" icon={<Cpu size={18} aria-hidden />} onClick={() => setAnswerMode("device")}>
                Usar {device.status.model} en este {device.status.device}
              </Button>
            )}
            <p className="text-sm text-soft">
              {device.cloud?.engine === "local"
                ? device.status.detail ?? "Con tu modelo, dentro de este dispositivo y sin internet."
                : device.cloud && isCloud(device.cloud.engine)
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

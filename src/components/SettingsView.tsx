import { Computers } from "./Computers";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  Check,
  ChevronDown,
  Copy,
  Download,
  Eye,
  EyeOff,
  Link2,
  Monitor,
  Moon,
  Plus,
  RefreshCw,
  Save,
  Send,
  Sun,
  Trash2,
  X,
} from "./icons";

import { api } from "../lib/api";
import type {
  ConnectionState,
  DownloadProgress,
  McpServer,
  Memory,
  ModelInfo,
  PairingInfo,
  SharedFolder,
  SecretName,
  Settings,
  SettingsReply,
} from "../lib/protocol";
import { saveTheme, savedTheme, type Theme } from "../lib/theme";
import { errorText, useStore } from "../store";
import { DeviceModelSection } from "./DeviceModel";
import { ImagesSection } from "./ImagesSection";
import { ConnectorsSection } from "./ConnectorsSection";
import { SkillsSection } from "./SkillsSection";
import { ModelSearch } from "./ModelSearch";
import { OwnModels } from "./OwnModels";
import { PairingCode } from "./PairingCode";
import { actionsClass, controlClass, InlineConfirmation, SecretField } from "./SettingsFields";
import {
  Button,
  Field,
  IconButton,
  ReopenButton,
  Section,
  Spinner,
  Toggle,
} from "./ui";

type Engine = Settings["engine"];
type Agent = Settings["agent"];
type Computer = Settings["computer"];
type Watcher = Settings["watcher"];
type Bridge = Settings["bridge"];
type Server = Settings["server"];

type TelegramPairing = Awaited<ReturnType<typeof api.pairTelegram>>;

interface SettingsData {
  reply: SettingsReply;
  draft: Settings;
  models: ModelInfo[];
  memories: Memory[];
}

interface Choice<T extends string> {
  value: T;
  label: string;
  description: string;
}

const policies: Choice<Engine["policy"]>[] = [
  {
    value: "local",
    label: "Solo local",
    description: "Todo se procesa en tu equipo. Nada sale de él.",
  },
  {
    value: "hybrid",
    label: "Híbrido",
    description:
      "Nova usa el modelo local y recurre a la nube para las tareas complejas.",
  },
  {
    value: "cloud",
    label: "Nube",
    description:
      "El chat y los agentes usan la nube. El correo sigue en local.",
  },
];

const computerModes: Choice<Computer["mode"]>[] = [
  {
    value: "off",
    label: "Desactivado",
    description: "Nova no puede controlar la pantalla.",
  },
  {
    value: "dry_run",
    label: "Simulación",
    description: "Nova muestra las acciones que haría sin ejecutarlas.",
  },
  {
    value: "live",
    label: "Control real",
    description: "Nova puede mover el ratón, hacer clic y escribir.",
  },
];

const providers: Record<
  Engine["cloud_provider"],
  {
    label: string;
    model: "claude_model" | "openai_model" | "gemini_model";
    secret: SecretName;
  }
> = {
  claude: {
    label: "Claude",
    model: "claude_model",
    secret: "claude_api_key",
  },
  openai: {
    label: "OpenAI",
    model: "openai_model",
    secret: "openai_api_key",
  },
  gemini: {
    label: "Gemini",
    model: "gemini_model",
    secret: "gemini_api_key",
  },
};

const numberFormat = new Intl.NumberFormat("es-ES", {
  maximumFractionDigits: 1,
});

const dateFormat = new Intl.DateTimeFormat("es-ES", {
  dateStyle: "medium",
  timeStyle: "short",
});

const gridClass = "grid min-w-0 gap-4 sm:grid-cols-2";
const rowClass =
  "flex min-w-0 flex-wrap items-center justify-between gap-3";
const dividerClass = "space-y-4 border-t border-line pt-5";
const hintClass = "text-sm leading-5 text-soft";
const headingClass = "text-sm font-semibold text-ink";

function formatDate(value: string): string {
  const date = new Date(value);

  return Number.isNaN(date.getTime()) ? value : dateFormat.format(date);
}

function formatSize(mb: number): string {
  if (mb >= 1024) {
    return `${numberFormat.format(mb / 1024)} GB`;
  }

  return `${numberFormat.format(mb)} MB`;
}

function formatBytes(bytes: number): string {
  return formatSize(bytes / (1024 * 1024));
}

function connectionLabel(connection: ConnectionState | null): string {
  switch (connection?.state) {
    case "connected":
      return connection.mode === "local"
        ? "Conectado a este equipo"
        : "Conectado a distancia";
    case "connecting":
      return "Conectando…";
    case "reconnecting":
      return "Reconectando…";
    case "rejected":
      return "Conexión rechazada";
    case "disconnected":
    default:
      return "Sin conexión";
  }
}

function preserveExternalSettings(
  draft: Settings,
  fresh: Settings,
): Settings {
  return {
    ...draft,
    engine: {
      ...draft.engine,
      local_policy: fresh.engine.local_policy,
      custom_models: fresh.engine.custom_models,
      model_folders: fresh.engine.model_folders,
    },
    watcher: {
      ...draft.watcher,
      enabled: fresh.watcher.enabled,
      interval_minutes: fresh.watcher.interval_minutes,
      unanswered_hours: fresh.watcher.unanswered_hours,
      interests: fresh.watcher.interests,
      vip_senders: fresh.watcher.vip_senders,
      rules: fresh.watcher.rules,
    },
    bridge: {
      ...draft.bridge,
      telegram_chat_id: fresh.bridge.telegram_chat_id,
    },
  };
}

function applyActiveModel(
  settings: Settings,
  engine: Engine,
): Settings {
  return {
    ...settings,
    engine: {
      ...settings.engine,
      model_path: engine.model_path,
      mmproj_path: engine.mmproj_path,
    },
  };
}

function sameSettings(left: Settings, right: Settings): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}

function ChoiceGroup<T extends string>({
  name,
  label,
  value,
  options,
  onChange,
}: {
  name: string;
  label: string;
  value: T;
  options: Choice<T>[];
  onChange: (value: T) => void;
}) {
  return (
    <fieldset className="min-w-0 space-y-3">
      <legend className={headingClass}>{label}</legend>

      {options.map((option) => (
        <label
          key={option.value}
          className="flex cursor-pointer items-start gap-3"
        >
          <input
            type="radio"
            name={name}
            value={option.value}
            checked={value === option.value}
            onChange={() => onChange(option.value)}
            className="mt-1 size-4 shrink-0 accent-accent"
          />

          <span className="min-w-0 space-y-0.5">
            <span className="block text-sm font-medium text-ink">
              {option.label}
            </span>
            <span className={`block ${hintClass}`}>
              {option.description}
            </span>
          </span>
        </label>
      ))}
    </fieldset>
  );
}

const themes = [
  { value: "system", label: "Sistema", Icon: Monitor },
  { value: "light", label: "Claro", Icon: Sun },
  { value: "dark", label: "Oscuro", Icon: Moon },
] as const;

function ThemePicker() {
  const attempt = useStore((state) => state.attempt);
  const [theme, setTheme] = useState(savedTheme);

  function choose(next: Theme) {
    setTheme(next);
    void attempt(() => saveTheme(next));
  }

  return (
    <fieldset className="min-w-0 space-y-3">
      <legend className="sr-only">Tema</legend>

      <div className="grid grid-cols-3 gap-1 rounded-lg border border-line bg-side p-1">
        {themes.map(({ value, label, Icon }) => (
          <label
            key={value}
            className={`flex min-h-10 cursor-pointer items-center justify-center gap-2 rounded-md border text-sm font-medium has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-accent ${
              theme === value
                ? "border-line bg-card text-ink"
                : "border-transparent text-soft hover:text-ink"
            }`}
          >
            <input
              type="radio"
              name="nova-theme"
              value={value}
              checked={theme === value}
              onChange={() => choose(value)}
              className="sr-only"
            />
            <Icon size={16} aria-hidden />
            {label}
          </label>
        ))}
      </div>

      <p className={hintClass}>
        {theme === "system"
          ? "Nova cambia de tema a la vez que este dispositivo."
          : "Solo afecta a este dispositivo."}
      </p>
    </fieldset>
  );
}

function NumberField({
  label,
  hint,
  value,
  min,
  max,
  onChange,
}: {
  label: string;
  hint?: string;
  value: number;
  min: number;
  max?: number;
  onChange: (value: number) => void;
}) {
  const [text, setText] = useState(String(value));
  const focused = useRef(false);

  useEffect(() => {
    if (!focused.current) {
      setText(String(value));
    }
  }, [value]);

  function commit() {
    focused.current = false;

    const parsed = Number(text);

    if (text.trim() === "" || !Number.isFinite(parsed)) {
      setText(String(value));
      return;
    }

    const next = Math.min(
      max ?? Number.MAX_SAFE_INTEGER,
      Math.max(min, Math.trunc(parsed)),
    );

    setText(String(next));
    onChange(next);
  }

  return (
    <Field label={label} hint={hint}>
      <input
        type="number"
        inputMode="numeric"
        min={min}
        max={max}
        step={1}
        value={text}
        className={controlClass}
        onFocus={() => {
          focused.current = true;
        }}
        onChange={(event) => {
          const next = event.currentTarget.value;

          setText(next);

          if (next === "") {
            return;
          }

          const parsed = Number(next);

          if (
            Number.isSafeInteger(parsed) &&
            parsed >= min &&
            (max === undefined || parsed <= max)
          ) {
            onChange(parsed);
          }
        }}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.currentTarget.blur();
          }
        }}
      />
    </Field>
  );
}

function CopyButton({
  value,
  label = "Copiar",
}: {
  value: string;
  label?: string;
}) {
  const attempt = useStore((state) => state.attempt);
  const notify = useStore((state) => state.notify);

  async function copy() {
    const copied = await attempt(async () => {
      if (!navigator.clipboard) {
        throw new Error(
          "Este dispositivo no permite copiar al portapapeles.",
        );
      }

      await navigator.clipboard.writeText(value);
      return true;
    });

    if (copied) {
      notify("info", "Copiado al portapapeles.");
    }
  }

  return (
    <Button
      type="button"
      variant="ghost"
      icon={<Copy size={16} />}
      onClick={copy}
    >
      {label}
    </Button>
  );
}

function CopyableText({
  label,
  value,
}: {
  label: string;
  value: string;
}) {
  return (
    <div className="min-w-0 space-y-1">
      <p className={headingClass}>{label}</p>

      <div className={rowClass}>
        <code className="min-w-0 flex-1 select-all break-all text-sm text-ink">
          {value}
        </code>
        <CopyButton value={value} />
      </div>
    </div>
  );
}

function PairingControls({
  pairing,
  onAllowLan,
  onChange,
}: {
  pairing: PairingInfo;
  onAllowLan: () => Promise<boolean>;
  onChange: (pairing: PairingInfo) => void;
}) {
  const attempt = useStore((state) => state.attempt);
  const notify = useStore((state) => state.notify);

  const [visible, setVisible] = useState(false);
  const [changingAutostart, setChangingAutostart] = useState(false);

  async function rotate(): Promise<boolean> {
    const result = await attempt(async () => {
      await api.rotateToken();
      return api.pairingInfo();
    });

    if (!result) {
      return false;
    }

    setVisible(false);
    onChange(result);
    notify("info", "Token cambiado.");

    return true;
  }

  async function setAutostart(enabled: boolean) {
    setChangingAutostart(true);

    try {
      const success = await attempt(async () => {
        await api.setAutostart(enabled);
        return true;
      });

      if (success) {
        onChange({ ...pairing, autostart: enabled });

        notify(
          "info",
          enabled
            ? "Inicio automático activado."
            : "Inicio automático desactivado.",
        );
      }
    } finally {
      setChangingAutostart(false);
    }
  }

  return (
    <div className={dividerClass}>
      <div className="space-y-2">
        <h3 className={headingClass}>Conectar un iPhone o un iPad</h3>

        <PairingCode reachable={pairing.urls.length > 0} onAllow={onAllowLan} />
      </div>

      <div className="min-w-0 space-y-2">
        <h3 className={headingClass}>Conectar a mano</h3>

        <p className={hintClass}>
          Usa una de estas direcciones y el token de este equipo.
          No compartas el token con otras personas.
        </p>

        <p className={headingClass}>Token de conexión</p>

        <code className="block select-all break-all text-sm text-ink">
          {visible ? pairing.token : "••••••••••••••••••••"}
        </code>

        <div className={actionsClass}>
          <Button
            type="button"
            variant="ghost"
            icon={visible ? <EyeOff size={16} /> : <Eye size={16} />}
            onClick={() => setVisible((current) => !current)}
          >
            {visible ? "Ocultar" : "Mostrar"}
          </Button>

          <CopyButton value={pairing.token} />
        </div>

        <InlineConfirmation
          label="Cambiar token"
          question="Los demás dispositivos se desconectarán. Tendrás que vincularlos de nuevo."
          confirmLabel="Cambiar token"
          onConfirm={rotate}
        />
      </div>

      {pairing.urls.length > 0 ? (
        <div className="min-w-0 space-y-3">
          <h3 className={headingClass}>Direcciones de conexión</h3>

          {pairing.urls.map((url, index) => (
            <div key={`${url}-${index}`} className={rowClass}>
              <code className="min-w-0 flex-1 select-all break-all text-sm text-ink">
                {url}
              </code>
              <CopyButton value={url} />
            </div>
          ))}
        </div>
      ) : null}

      {!pairing.tailscale && (
        <p className="text-sm leading-5 text-warn">
          Para conectarte desde fuera de casa, instala Tailscale en este equipo
          y en el móvil, con la misma cuenta. Ahora no está conectado aquí.
        </p>
      )}

      <Toggle
        label="Iniciar Nova automáticamente"
        hint="Abre Nova al iniciar sesión en este equipo."
        checked={pairing.autostart}
        disabled={changingAutostart}
        onChange={setAutostart}
      />
    </div>
  );
}

function ModelRow({
  model,
  progress,
  onInstall,
  onCancel,
  onDelete,
}: {
  model: ModelInfo;
  progress: DownloadProgress | undefined;
  onInstall: () => Promise<void>;
  onCancel: () => Promise<void>;
  onDelete: () => Promise<boolean>;
}) {
  const downloading = progress
    ? !progress.done && !progress.error
    : model.downloading;

  const total = progress?.total ?? null;
  const received = progress?.received ?? 0;
  const knownTotal = total !== null && total > 0;

  const percentage = knownTotal
    ? Math.min(100, Math.floor((received / total) * 100))
    : null;

  return (
    <div className="min-w-0 space-y-3 py-4 first:pt-0 last:pb-0">
      <div className={rowClass}>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h4 className="break-words text-sm font-semibold text-ink">
              {model.name}
            </h4>

            {model.active ? (
              <span className="inline-flex items-center gap-1 text-xs font-medium text-good">
                <Check size={14} />
                Activo
              </span>
            ) : model.installed ? (
              <span className="text-xs text-soft">Instalado</span>
            ) : null}
          </div>
        </div>

        {downloading ? (
          <Button
            type="button"
            variant="ghost"
            icon={<X size={16} />}
            onClick={onCancel}
          >
            Cancelar
          </Button>
        ) : !model.installed ? (
          <Button
            type="button"
            variant="secondary"
            icon={<Download size={16} />}
            onClick={onInstall}
          >
            {progress?.error ? "Reintentar" : "Instalar"}
          </Button>
        ) : !model.active ? (
          <Button type="button" variant="secondary" onClick={onInstall}>
            Usar
          </Button>
        ) : null}
      </div>

      {model.description && (
        <p className={hintClass}>{model.description}</p>
      )}

      <p className="text-xs leading-5 text-soft">
        {model.disk_bytes > 0
          ? `Ocupa ${formatBytes(model.disk_bytes)} en el disco`
          : `${formatSize(model.size_mb)} de descarga`}{" "}
        ·{" "}
        {numberFormat.format(model.memory_gb)} GB de memoria ·{" "}
        {model.vision ? "Ve imágenes" : "Solo texto"}
      </p>

      {downloading && (
        <div className="space-y-1.5">
          <progress
            className="block h-2 w-full accent-accent"
            aria-label={`Descarga de ${model.name}`}
            max={knownTotal ? total : undefined}
            value={knownTotal ? Math.min(received, total) : undefined}
          />

          <div className="flex flex-wrap justify-between gap-2 text-xs text-soft">
            <span>
              {formatBytes(received)}
              {knownTotal ? ` de ${formatBytes(total)}` : ""}
            </span>

            <span>
              {percentage === null ? "Descargando…" : `${percentage} %`}
            </span>
          </div>

          {progress?.file && (
            <p className="break-all text-xs text-soft">{progress.file}</p>
          )}
        </div>
      )}

      {progress?.error && (
        <p role="alert" className="break-words text-sm text-bad">
          {progress.error}
        </p>
      )}

      {model.removable && !downloading && (
        <InlineConfirmation
          label="Borrar"
          question={`Se borrarán del disco los archivos de ${model.name}${
            model.disk_bytes > 0
              ? ` y se liberarán ${formatBytes(model.disk_bytes)}`
              : ""
          }.${
            model.active
              ? " Es el modelo que estás usando: tendrás que elegir otro para seguir usando Nova sin conexión."
              : ""
          } Para recuperarlo habrá que volver a descargarlo.`}
          confirmLabel="Borrar archivos"
          onConfirm={onDelete}
        />
      )}
    </div>
  );
}

function FolderEditor({
  folders,
  local,
  onChange,
}: {
  folders: SharedFolder[];
  /** Este dispositivo es el Nodo Cerebro: se puede usar su selector. */
  local: boolean;
  onChange: (folders: SharedFolder[]) => void;
}) {
  const attempt = useStore((state) => state.attempt);
  const [text, setText] = useState("");
  const add = (paths: string[]) => {
    const fresh = paths.filter(
      (path) => path && !folders.some((folder) => folder.path === path),
    );
    if (fresh.length > 0) {
      onChange([...folders, ...fresh.map((path) => ({ path, write: false }))]);
    }
  };
  const addText = () => {
    add([text.trim()]);
    setText("");
  };

  return (
    <div className="min-w-0 space-y-3">
      <Field
        label="Tus carpetas"
        hint="Nova las tendrá en cuenta y podrá leerlas. Para cambiar algo te pedirá permiso, salvo que lo actives aquí."
      >
        <div className="flex min-w-0 gap-2">
          <input
            value={text}
            placeholder="~/Documents/Trabajo"
            className={controlClass}
            spellCheck={false}
            autoCapitalize="none"
            onChange={(event) => setText(event.currentTarget.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && !event.nativeEvent.isComposing) {
                event.preventDefault();
                addText();
              }
            }}
          />
          <Button disabled={!text.trim()} onClick={addText}>
            Añadir
          </Button>
        </div>
      </Field>
      {local && (
        <Button
          onClick={() =>
            attempt(async () => add(await api.pickPaths(true)))
          }
        >
          Elegir carpeta…
        </Button>
      )}
      {folders.length > 0 && (
        <ul className="divide-y divide-line rounded-lg border border-line">
          {folders.map((folder) => (
            <li key={folder.path} className="space-y-1 p-3">
              <div className={rowClass}>
                <span className="min-w-0 flex-1 text-sm break-all">
                  {folder.path}
                </span>
                <Button
                  variant="ghost"
                  aria-label={`Quitar ${folder.path}`}
                  onClick={() =>
                    onChange(folders.filter((other) => other !== folder))
                  }
                >
                  Quitar
                </Button>
              </div>
              <Toggle
                label="Crear y cambiar archivos sin preguntar"
                checked={folder.write}
                onChange={(write) =>
                  onChange(
                    folders.map((other) =>
                      other === folder ? { ...folder, write } : other,
                    ),
                  )
                }
              />
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function McpEditor({
  servers,
  onChange,
}: {
  servers: McpServer[];
  onChange: (servers: McpServer[]) => void;
}) {
  function add() {
    onChange([
      ...servers,
      {
        name: "",
        command: "",
        args: [],
        enabled: true,
        trusted: false,
      },
    ]);
  }

  function update(index: number, patch: Partial<McpServer>) {
    onChange(
      servers.map((server, current) =>
        current === index ? { ...server, ...patch } : server,
      ),
    );
  }

  function remove(index: number) {
    onChange(servers.filter((_, current) => current !== index));
  }

  return (
    <div className={dividerClass}>
      <div className={rowClass}>
        <h3 className={headingClass}>Servidores MCP de este ordenador</h3>

        <Button
          type="button"
          variant="secondary"
          icon={<Plus size={16} />}
          onClick={add}
        >
          Añadir servidor
        </Button>
      </div>

      <p className={hintClass}>
        Programas que Nova arranca aquí para tener más herramientas. Añade
        solo los que conozcas. Los de internet van en Conectores.
      </p>

      {servers.length === 0 ? (
        <p className={hintClass}>No hay servidores configurados.</p>
      ) : (
        <div className="divide-y divide-line">
          {servers.map((server, index) => (
            <div
              key={index}
              className="min-w-0 space-y-4 py-5 first:pt-0 last:pb-0"
            >
              <div className={rowClass}>
                <h4 className="min-w-0 flex-1 break-words text-sm font-medium text-ink">
                  {server.name.trim() || `Servidor ${index + 1}`}
                </h4>

                <IconButton
                  type="button"
                  label={`Quitar ${server.name || `servidor ${index + 1}`}`}
                  onClick={() => remove(index)}
                >
                  <Trash2 size={17} />
                </IconButton>
              </div>

              <div className={gridClass}>
                <Field label="Nombre">
                  <input
                    value={server.name}
                    placeholder="Mi servidor"
                    className={controlClass}
                    onChange={(event) =>
                      update(index, { name: event.currentTarget.value })
                    }
                  />
                </Field>

                <Field label="Comando">
                  <input
                    value={server.command}
                    placeholder="npx"
                    autoCapitalize="none"
                    spellCheck={false}
                    className={controlClass}
                    onChange={(event) =>
                      update(index, { command: event.currentTarget.value })
                    }
                  />
                </Field>
              </div>

              <Field label="Argumentos" hint="Un argumento por línea.">
                <textarea
                  rows={3}
                  value={server.args.join("\n")}
                  spellCheck={false}
                  autoCapitalize="none"
                  className={`${controlClass} resize-y font-mono text-sm`}
                  onChange={(event) => {
                    const value = event.currentTarget.value;

                    update(index, {
                      args: value === "" ? [] : value.split("\n"),
                    });
                  }}
                />
              </Field>

              <Toggle
                label="Activar servidor"
                checked={server.enabled}
                onChange={(enabled) => update(index, { enabled })}
              />

              <Toggle
                label="De confianza"
                hint="Actívalo solo si confías en las herramientas de este servidor."
                checked={server.trusted}
                onChange={(trusted) => update(index, { trusted })}
              />
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function ScreenShortcut({ keys, enabled, saved, onChange }: {
  keys: string;
  enabled: boolean;
  saved: boolean;
  onChange: (enabled: boolean) => void;
}) {
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    // El sistema lo registra justo después de guardar.
    const timer = setTimeout(() => void api.screenShortcutError().then(setError, () => {}), 500);
    return () => clearTimeout(timer);
  }, [saved]);
  return (
    <div>
      <Toggle
        label={`Atajo ${keys}`}
        hint="Desde cualquier programa, abre Nova lista para pedirle algo en la pantalla."
        checked={enabled}
        onChange={onChange}
      />
      {error && <p role="alert" className="mt-1 text-sm text-warn">{error}</p>}
    </div>
  );
}

/** «Nova 0.2.3 (fab77ff)»: qué compilación hay instalada en este dispositivo. */
function useBuild(): string {
  const version = useStore((state) => state.info?.version);
  return version ? `Nova ${version}${__NOVA_COMMIT__ && ` (${__NOVA_COMMIT__})`}` : "";
}

export function SettingsView() {
  const pendingAlerts = useStore((s) => s.brain.alerts.filter((a) => a.status === "pending").length);
  const info = useStore((state) => state.info);
  const build = useBuild();
  const connection = useStore((state) => state.connection);
  const engineStatus = useStore((state) => state.brain.engine);
  const protocol = useStore((state) => state.brain.protocol);
  const downloads = useStore((state) => state.brain.downloads);
  const accounts = useStore((state) => state.brain.accounts);
  const attempt = useStore((state) => state.attempt);
  const notify = useStore((state) => state.notify);

  const [data, setData] = useState<SettingsData | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const [pairing, setPairing] = useState<PairingInfo | null>(null);
  const [pairingLoading, setPairingLoading] = useState(false);
  const [pairingError, setPairingError] = useState<string | null>(null);

  const [preview, setPreview] = useState<string | null>(null);
  const [telegramPairing, setTelegramPairing] =
    useState<TelegramPairing | null>(null);
  const [memoryText, setMemoryText] = useState("");
  const [memoryBusy, setMemoryBusy] = useState(false);

  const loadSequence = useRef(0);
  const pairingSequence = useRef(0);
  const modelSequence = useRef(0);
  const previousDownloads = useRef<Record<string, DownloadProgress>>({});
  const pendingModelRefresh = useRef(false);
  const savingRef = useRef(false);

  const canManageDevice =
    info?.can_host === true &&
    connection?.state === "connected" &&
    connection.mode === "local";

  const load = useCallback(async () => {
    const sequence = ++loadSequence.current;

    setLoading(true);
    setLoadError(null);

    let message = "No se pudieron cargar los ajustes.";

    const result = await attempt(async () => {
      try {
        const [reply, models, memories] = await Promise.all([
          api.settings(),
          api.models(),
          api.memories(),
        ]);

        return { reply, models, memories };
      } catch (error) {
        message = errorText(error);
        throw error;
      }
    });

    if (loadSequence.current !== sequence) {
      return;
    }

    if (result) {
      setData({
        reply: result.reply,
        draft: result.reply.settings,
        models: result.models,
        memories: result.memories,
      });
    } else {
      setLoadError(message);
    }

    setLoading(false);
  }, [attempt]);

  const loadPairing = useCallback(async () => {
    const sequence = ++pairingSequence.current;

    setPairingLoading(true);
    setPairingError(null);

    let message = "No se pudo obtener la información de conexión.";

    const result = await attempt(async () => {
      try {
        return await api.pairingInfo();
      } catch (error) {
        message = errorText(error);
        throw error;
      }
    });

    if (pairingSequence.current !== sequence) {
      return;
    }

    if (result) {
      setPairing(result);
    } else {
      setPairingError(message);
    }

    setPairingLoading(false);
  }, [attempt]);

  const refreshModels = useCallback(async () => {
    if (savingRef.current) {
      pendingModelRefresh.current = true;
      return;
    }

    const sequence = ++modelSequence.current;

    const result = await attempt(async () => {
      const [models, reply] = await Promise.all([
        api.models(),
        api.settings(),
      ]);

      return { models, reply };
    });

    if (!result || sequence !== modelSequence.current) {
      return;
    }

    if (savingRef.current) {
      pendingModelRefresh.current = true;
      return;
    }

    setData((current) => {
      if (!current) {
        return current;
      }

      const activeEngine = result.reply.settings.engine;
      // Elegir un modelo local desde la nube también cambia la política.
      const { policy } = activeEngine;
      const moved = policy !== current.reply.settings.engine.policy;
      const follow = (settings: Settings) =>
        moved ? { ...settings, engine: { ...settings.engine, policy } } : settings;

      // Solo las rutas del modelo activo sustituyen cambios del borrador.
      const saved = applyActiveModel(
        preserveExternalSettings(
          follow(current.reply.settings),
          result.reply.settings,
        ),
        activeEngine,
      );

      const draft = applyActiveModel(
        preserveExternalSettings(follow(current.draft), result.reply.settings),
        activeEngine,
      );

      return {
        ...current,
        models: result.models,
        reply: {
          ...current.reply,
          workspace: result.reply.workspace,
          platform: result.reply.platform,
          public_url: result.reply.public_url,
          local_engine: result.reply.local_engine,
          settings: saved,
        },
        draft,
      };
    });
  }, [attempt]);

  const waiting = data === null && connection?.state !== "connected";

  useEffect(() => {
    if (waiting) {
      return;
    }

    void load();

    return () => {
      loadSequence.current += 1;
      modelSequence.current += 1;
    };
  }, [load, waiting]);

  useEffect(() => {
    if (!canManageDevice) {
      pairingSequence.current += 1;
      setPairing(null);
      setPairingLoading(false);
      setPairingError(null);
      return;
    }

    void loadPairing();

    return () => {
      pairingSequence.current += 1;
    };
  }, [canManageDevice, loadPairing]);

  useEffect(() => {
    const previous = previousDownloads.current;

    const finished = Object.entries(downloads).some(
      ([id, progress]) => id !== "images-local" && progress.done && !previous[id]?.done,
    );

    previousDownloads.current = Object.fromEntries(
      Object.entries(downloads).map(([id, progress]) => [
        id,
        { ...progress },
      ]),
    );

    if (finished) {
      pendingModelRefresh.current = true;
    }

    if (
      pendingModelRefresh.current &&
      !loading &&
      data !== null &&
      !saving
    ) {
      pendingModelRefresh.current = false;
      void refreshModels();
    }
  }, [downloads, loading, saving, data, refreshModels]);

  useEffect(() => {
    if (data?.reply.settings.bridge.telegram_chat_id != null) {
      setTelegramPairing(null);
    }
  }, [data?.reply.settings.bridge.telegram_chat_id]);

  function updateDraft(patch: Partial<Settings>) {
    setData((current) =>
      current
        ? {
            ...current,
            draft: { ...current.draft, ...patch },
          }
        : current,
    );
  }

  function updateGroup<
    K extends "engine" | "agent" | "computer" | "watcher" | "bridge" | "server",
  >(group: K, patch: Partial<Settings[K]>) {
    setData((current) => {
      if (!current) {
        return current;
      }

      return {
        ...current,
        draft: {
          ...current.draft,
          [group]: {
            ...current.draft[group],
            ...patch,
          },
        },
      };
    });
  }

  function updateEngine(patch: Partial<Engine>) {
    updateGroup("engine", patch);
  }

  function updateAgent(patch: Partial<Agent>) {
    updateGroup("agent", patch);
  }

  function updateComputer(patch: Partial<Computer>) {
    updateGroup("computer", patch);
  }

  function updateWatcher(patch: Partial<Watcher>) {
    updateGroup("watcher", patch);
  }

  function updateBridge(patch: Partial<Bridge>) {
    updateGroup("bridge", patch);
  }

  function updateServer(patch: Partial<Server>) {
    updateGroup("server", patch);
  }

  function secretSaved(name: SecretName, saved: boolean) {
    setData((current) =>
      current
        ? {
            ...current,
            reply: {
              ...current.reply,
              secrets: {
                ...current.reply.secrets,
                [name]: saved,
              },
            },
          }
        : current,
    );

    if (name === "telegram_bot_token") {
      setTelegramPairing(null);
    }
  }

  /** Abre Nova a la red local sin guardar el resto del borrador. */
  async function allowLan(): Promise<boolean> {
    const result = await attempt(async () => {
      const { settings } = await api.settings();
      return api.saveSettings({ ...settings, server: { ...settings.server, expose_lan: true } });
    });
    if (!result) {
      return false;
    }
    const open = (settings: Settings) => ({
      ...settings,
      server: { ...settings.server, expose_lan: true },
    });
    setData((current) =>
      current && {
        ...current,
        reply: { ...current.reply, settings: open(current.reply.settings) },
        draft: open(current.draft),
      },
    );
    setTimeout(() => void loadPairing(), 500);
    return true;
  }

  async function save() {
    if (!data || savingRef.current) {
      return;
    }

    const snapshot = data;

    savingRef.current = true;
    setSaving(true);

    try {
      const result = await attempt(async () => {
        const fresh = await api.settings();

        let next = preserveExternalSettings(
          snapshot.draft,
          fresh.settings,
        );

        const previousEngine = snapshot.reply.settings.engine;
        const freshEngine = fresh.settings.engine;

        if (freshEngine.policy !== previousEngine.policy) next.engine.policy = freshEngine.policy;
        if (freshEngine.cloud_provider !== previousEngine.cloud_provider) {
          next.engine.cloud_provider = freshEngine.cloud_provider;
        }

        // Una instalación puede terminar justo antes de guardar.
        if (
          freshEngine.model_path !== previousEngine.model_path ||
          freshEngine.mmproj_path !== previousEngine.mmproj_path
        ) {
          next = applyActiveModel(next, freshEngine);
        }

        return api.saveSettings(next);
      });

      if (!result) {
        return;
      }

      setData((current) => {
        if (!current) {
          return current;
        }

        return {
          ...current,
          reply: result,
          draft: result.settings,
        };
      });

      notify("info", "Cambios guardados.");

      if (canManageDevice) {
        // El nodo tarda un instante en abrir o cerrar direcciones.
        setTimeout(() => void loadPairing(), 500);
      }
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  }

  function discard() {
    setData((current) =>
      current
        ? {
            ...current,
            draft: current.reply.settings,
          }
        : current,
    );

    notify("info", "Cambios descartados.");
  }

  async function installModel(id: string) {
    const success = await attempt(async () => {
      await api.installModel(id);
      return true;
    });

    if (!success) {
      return;
    }

    setData((current) =>
      current
        ? {
            ...current,
            models: current.models.map((model) =>
              model.id === id && !model.installed
                ? { ...model, downloading: true }
                : model,
            ),
          }
        : current,
    );

    if (!data?.models.find((model) => model.id === id)?.installed) {
      notify("info", "Instalación iniciada.");
    }

    await refreshModels();
  }

  async function forgetModel(path: string) {
    const success = await attempt(async () => {
      await api.forgetModel(path);
      return true;
    });

    await refreshModels();

    if (success) {
      notify("info", "Modelo quitado de la lista.");
    }

    return success === true;
  }

  async function deleteModel(id: string) {
    const success = await attempt(async () => {
      await api.deleteModel(id);
      return true;
    });

    // También tras un fallo: puede haberse borrado una parte.
    await refreshModels();

    if (success) {
      notify("info", "Modelo borrado.");
    }

    return success === true;
  }

  async function cancelModel(id: string) {
    const success = await attempt(async () => {
      await api.cancelModel(id);
      return true;
    });

    if (!success) {
      return;
    }

    setData((current) =>
      current
        ? {
            ...current,
            models: current.models.map((model) =>
              model.id === id
                ? { ...model, downloading: false }
                : model,
            ),
          }
        : current,
    );

    notify("info", "Descarga cancelada.");
  }

  async function showPreview() {
    const result = await attempt(() => api.previewScreen());

    if (result) {
      setPreview(`data:image/jpeg;base64,${result.jpeg_base64}`);
    }
  }

  async function connectAccount(provider: "gmail" | "outlook") {
    const success = await attempt(async () => {
      await api.connectAccount(provider);
      return true;
    });

    if (success) {
      notify(
        "info",
        provider === "gmail"
          ? "Conexión con Gmail iniciada."
          : "Conexión con Outlook iniciada.",
      );
    }
  }

  async function deleteAccount(id: string): Promise<boolean> {
    const success = await attempt(async () => {
      await api.deleteAccount(id);
      return true;
    });

    if (!success) {
      return false;
    }

    notify("info", "Cuenta quitada.");

    return true;
  }

  async function pairTelegram() {
    const result = await attempt(() => api.pairTelegram());

    if (result) {
      setTelegramPairing(result);
      notify("info", "Código de vinculación generado.");
    }
  }

  async function refreshTelegram() {
    const result = await attempt(() => api.settings());

    if (!result) {
      return;
    }

    const chatId = result.settings.bridge.telegram_chat_id;

    setData((current) => {
      if (!current) {
        return current;
      }

      return {
        ...current,
        reply: {
          ...current.reply,
          settings: {
            ...current.reply.settings,
            bridge: {
              ...current.reply.settings.bridge,
              telegram_chat_id: chatId,
            },
          },
        },
        draft: {
          ...current.draft,
          bridge: {
            ...current.draft.bridge,
            telegram_chat_id: chatId,
          },
        },
      };
    });

    notify(
      "info",
      chatId !== null
        ? "Telegram vinculado."
        : "La vinculación sigue pendiente.",
    );
  }

  async function testNotifications() {
    const success = await attempt(async () => {
      await api.testNotifications();
      return true;
    });

    if (success) {
      notify("info", "Aviso de prueba enviado.");
    }
  }

  async function addMemory() {
    const text = memoryText.trim();

    if (!text || memoryBusy) {
      return;
    }

    setMemoryBusy(true);

    try {
      const success = await attempt(async () => {
        await api.addMemory(text);
        return true;
      });

      if (!success) {
        return;
      }

      setMemoryText("");
      notify("info", "Recuerdo añadido.");

      const memories = await attempt(() => api.memories());

      if (memories) {
        setData((current) =>
          current ? { ...current, memories } : current,
        );
      }
    } finally {
      setMemoryBusy(false);
    }
  }

  async function deleteMemory(id: number) {
    if (memoryBusy) {
      return;
    }

    setMemoryBusy(true);

    try {
      const success = await attempt(async () => {
        await api.deleteMemory(id);
        return true;
      });

      if (!success) {
        return;
      }

      setData((current) =>
        current
          ? {
              ...current,
              memories: current.memories.filter(
                (memory) => memory.id !== id,
              ),
            }
          : current,
      );

      notify("info", "Recuerdo borrado.");
    } finally {
      setMemoryBusy(false);
    }
  }

  if (waiting) {
    return <DeviceSettings />;
  }

  if (loading) {
    return (
      <div className="h-full overflow-y-auto bg-page text-ink">
        <div className="mx-auto flex min-h-full max-w-2xl items-center justify-center px-4 py-12">
          <Spinner label="Cargando ajustes…" />
        </div>
      </div>
    );
  }

  if (loadError || !data) {
    return (
      <div className="h-full overflow-y-auto bg-page text-ink">
        <div className="mx-auto flex min-h-full max-w-2xl flex-col items-center justify-center gap-4 px-4 py-12 text-center">
          <h1 className="font-serif text-xl">
            No se pudieron cargar los ajustes
          </h1>

          <p role="alert" className="break-words text-sm text-bad">
            {loadError ?? "No hay datos disponibles."}
          </p>

          <Button
            type="button"
            variant="secondary"
            icon={<RefreshCw size={16} />}
            onClick={load}
          >
            Reintentar
          </Button>
          {info?.can_host === false && (
            <div className="w-full text-left"><Section title="Tu ordenador"><Computers settings /></Section></div>
          )}
        </div>
      </div>
    );
  }

  const { draft, reply, models, memories } = data;
  const { engine, agent, computer, watcher, bridge, server } = draft;

  const dirty = !sameSettings(draft, reply.settings);
  const provider = providers[engine.cloud_provider];
  // Un ordenador con una versión anterior no manda la lista.
  const folders = reply.settings.engine.model_folders;
  const inFolder = (path: string) => folders?.some((folder) => path.startsWith(folder) && /^[\\/]/.test(path.slice(folder.replace(/[\\/]$/, "").length)));
  const external = (reply.settings.engine.custom_models ?? []).filter(({ path }) => !inFolder(path));

  const connected = connection?.state === "connected";
  const telegramLinked = bridge.telegram_chat_id !== null;

  const gmailConfigured =
    reply.settings.watcher.gmail_client_id.trim().length > 0;

  const outlookConfigured =
    reply.settings.watcher.outlook_client_id.trim().length > 0;

  const connectionColor = connected
    ? "bg-good"
    : connection?.state === "connecting" ||
        connection?.state === "reconnecting"
      ? "bg-warn"
      : "bg-bad";

  return (
    <div className="h-full overflow-y-auto overscroll-contain bg-page text-ink">
      <div className="mx-auto flex min-h-full w-full max-w-2xl flex-col">
        <div className="min-w-0 flex-1 space-y-6 px-4 pt-6 pb-8 sm:px-6 sm:pt-8">
          <header className="space-y-2">
            <h1 className="font-serif text-3xl">
              Ajustes
            </h1>

            <p className={hintClass}>
              La apariencia, las claves, los modelos, las cuentas y los
              recuerdos se guardan al momento. Guarda los demás cambios al terminar.
            </p>
          </header>

          <fieldset
            disabled={saving}
            className="min-w-0 space-y-6 disabled:opacity-70"
          >
            <button type="button" className="flex min-h-11 w-full items-center justify-between gap-3 rounded-lg border border-line bg-card p-4 text-left hover:bg-hover"
              onClick={() => useStore.getState().setView("proactive")}>
              Centro Proactivo
              <span className="text-sm text-soft">{pendingAlerts === 1 ? "1 aviso pendiente" : `${pendingAlerts} avisos pendientes`} ›</span>
            </button>
            {info?.can_host === false && <Section title="Tu ordenador"><Computers settings /></Section>}
            <DeviceModelSection />
            <Section title="Apariencia">
              <ThemePicker />
            </Section>

            <Section title="Este dispositivo">
              <div className="min-w-0 space-y-5">
                <div className={rowClass}>
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex items-center gap-2">
                      <span
                        aria-hidden="true"
                        className={`size-2 shrink-0 rounded-full ${connectionColor}`}
                      />

                      <span className="text-sm font-medium">
                        {connectionLabel(connection)}
                      </span>
                    </div>

                    <p className={hintClass}>
                      {info?.platform ?? reply.platform}
                      {build && ` · ${build}`}
                    </p>
                  </div>
                </div>
                {info?.can_host && <Computers settings />}

                {connection?.state === "reconnecting" && (
                  <p role="alert" className="break-words text-sm text-bad">
                    {connection.error}
                  </p>
                )}

                {canManageDevice && (
                  <>
                    {pairingLoading && !pairing && (
                      <Spinner label="Cargando datos de conexión…" />
                    )}

                    {pairingError && (
                      <div className="space-y-3">
                        <p
                          role="alert"
                          className="break-words text-sm text-bad"
                        >
                          {pairingError}
                        </p>

                        <Button
                          type="button"
                          variant="secondary"
                          icon={<RefreshCw size={16} />}
                          onClick={loadPairing}
                        >
                          Reintentar
                        </Button>
                      </div>
                    )}

                    {pairing && (
                      <PairingControls
                        pairing={pairing}
                        onAllowLan={allowLan}
                        onChange={setPairing}
                      />
                    )}
                  </>
                )}
              </div>
            </Section>

            <Section title="Modelo">
              <div className="min-w-0 space-y-5">
                <ChoiceGroup
                  name="nova-model-policy"
                  label="Dónde se procesa la información"
                  value={engine.policy}
                  options={policies}
                  onChange={(policy) => updateEngine({ policy })}
                />

                <div className={dividerClass}>
                  <h3 className={headingClass}>Modelos locales</h3>

                  {!reply.local_engine && (
                    <p className="text-sm leading-5 text-warn">
                      El motor local no está disponible en este equipo.
                    </p>
                  )}

                  {engineStatus.state !== "error" && engineStatus.detail && (
                    <p className="text-sm leading-5 text-warn">{engineStatus.detail}</p>
                  )}

                  {models.length === 0 ? (
                    <p className={hintClass}>
                      No hay modelos locales disponibles.
                    </p>
                  ) : (
                    <div className="min-w-0 divide-y divide-line">
                      {models.map((model) => (
                        <ModelRow
                          key={model.id}
                          model={model}
                          progress={
                            downloads[model.id] ??
                            Object.values(downloads).find(
                              (item) => item.id === model.id,
                            )
                          }
                          onInstall={() => installModel(model.id)}
                          onCancel={() => cancelModel(model.id)}
                          onDelete={() => deleteModel(model.id)}
                        />
                      ))}
                    </div>
                  )}
                </div>

                {reply.local_engine && folders && (
                  <OwnModels
                    local={canManageDevice}
                    engine={reply.settings.engine}
                    onChanged={refreshModels}
                  />
                )}

                {external.length > 0 && (
                  <div className={dividerClass}>
                    <h3 className={headingClass}>Modelos añadidos sueltos</h3>

                    <div className="min-w-0 divide-y divide-line">
                      {external.map(({ path }) => (
                        <div
                          key={path}
                          className="min-w-0 space-y-3 py-4 first:pt-0 last:pb-0"
                        >
                          <div className="flex flex-wrap items-center gap-2">
                            <h4 className="break-all text-sm font-semibold text-ink">
                              {path.split(/[\\/]/).pop()}
                            </h4>

                            {path === reply.settings.engine.model_path && (
                              <span className="inline-flex items-center gap-1 text-xs font-medium text-good">
                                <Check size={14} />
                                Activo
                              </span>
                            )}
                          </div>

                          <p className="break-all text-xs leading-5 text-soft">
                            {path}
                          </p>

                          <InlineConfirmation
                            label="Quitar de la lista"
                            question={`Nova dejará de ofrecer este modelo. Su archivo no se borra.${
                              path === reply.settings.engine.model_path
                                ? " Es el que estás usando: tendrás que elegir otro para seguir usando Nova sin conexión."
                                : ""
                            }`}
                            confirmLabel="Quitar"
                            onConfirm={() => forgetModel(path)}
                          />
                        </div>
                      ))}
                    </div>
                  </div>
                )}

                {reply.local_engine && (
                  <div className={dividerClass}>
                    <ModelSearch onInstalled={refreshModels} />
                  </div>
                )}

                <div className={dividerClass}>
                  <h3 className={headingClass}>Modelo en la nube</h3>

                  <div className={gridClass}>
                    <Field label="Proveedor">
                      <select
                        className={controlClass}
                        value={engine.cloud_provider}
                        onChange={(event) => {
                          const value = event.currentTarget.value;

                          if (
                            value === "claude" ||
                            value === "openai" ||
                            value === "gemini"
                          ) {
                            updateEngine({ cloud_provider: value });
                          }
                        }}
                      >
                        <option value="claude">Claude</option>
                        <option value="openai">OpenAI</option>
                        <option value="gemini">Gemini</option>
                      </select>
                    </Field>

                    <Field label={`Modelo de ${provider.label}`}>
                      <input
                        className={controlClass}
                        value={engine[provider.model]}
                        autoCapitalize="none"
                        spellCheck={false}
                        onChange={(event) =>
                          updateEngine({
                            [provider.model]: event.currentTarget.value,
                          })
                        }
                      />
                    </Field>
                  </div>

                  <SecretField
                    key={provider.secret}
                    label={`Clave de ${provider.label}`}
                    name={provider.secret}
                    saved={reply.secrets[provider.secret]}
                    onSaved={secretSaved}
                  />

                  {engine.policy !== "local" &&
                    !reply.secrets[provider.secret] && (
                      <p className="text-sm leading-5 text-warn">
                        Guarda la clave del proveedor para poder usar la nube.
                      </p>
                    )}
                </div>

                <details className="group min-w-0 border-t border-line pt-4">
                  <summary className="flex cursor-pointer list-none items-center justify-between gap-3 text-sm font-medium text-ink">
                    Avanzado

                    <ChevronDown
                      size={17}
                      className="shrink-0 text-soft transition-transform group-open:rotate-180"
                    />
                  </summary>

                  <div className="mt-4 min-w-0 space-y-4">
                    <Field label="Ruta del modelo GGUF">
                      <input
                        className={controlClass}
                        value={engine.model_path}
                        spellCheck={false}
                        autoCapitalize="none"
                        onChange={(event) =>
                          updateEngine({
                            model_path: event.currentTarget.value,
                          })
                        }
                      />
                    </Field>

                    <Field
                      label="Ruta del proyector de visión"
                      hint="Archivo GGUF mmproj para interpretar imágenes."
                    >
                      <input
                        className={controlClass}
                        value={engine.mmproj_path}
                        spellCheck={false}
                        autoCapitalize="none"
                        onChange={(event) =>
                          updateEngine({
                            mmproj_path: event.currentTarget.value,
                          })
                        }
                      />
                    </Field>

                    <Field
                      label="Ruta del modelo de embeddings"
                      hint="Archivo GGUF para representar y buscar textos."
                    >
                      <input
                        className={controlClass}
                        value={engine.embedding_model_path}
                        spellCheck={false}
                        autoCapitalize="none"
                        onChange={(event) =>
                          updateEngine({
                            embedding_model_path: event.currentTarget.value,
                          })
                        }
                      />
                    </Field>

                    <div className={gridClass}>
                      <NumberField
                        label="Contexto en tokens"
                        min={1}
                        value={engine.context_size}
                        onChange={(context_size) =>
                          updateEngine({ context_size })
                        }
                      />

                      <NumberField
                        label="Capas de GPU"
                        hint="Con 999, Nova reparte el modelo entre la GPU y la RAM según quepa."
                        min={0}
                        value={engine.gpu_layers}
                        onChange={(gpu_layers) =>
                          updateEngine({ gpu_layers })
                        }
                      />
                    </div>

                    <NumberField
                      label="Segundos hasta liberar la memoria"
                      hint="Tiempo de inactividad antes de descargar el modelo de la memoria."
                      min={0}
                      value={engine.idle_unload_secs}
                      onChange={(idle_unload_secs) =>
                        updateEngine({ idle_unload_secs })
                      }
                    />

                    <Field label="URL base de OpenAI">
                      <input
                        type="url"
                        className={controlClass}
                        value={engine.openai_base_url}
                        placeholder="https://api.openai.com/v1"
                        spellCheck={false}
                        autoCapitalize="none"
                        onChange={(event) =>
                          updateEngine({
                            openai_base_url: event.currentTarget.value,
                          })
                        }
                      />
                    </Field>
                  </div>
                </details>
              </div>
            </Section>

            {protocol >= 5 && draft.images && (
              <ImagesSection
                images={draft.images}
                reply={reply}
                onChange={(images) => updateDraft({ images })}
                onSaved={secretSaved}
              />
            )}

            <Section title="Agente">
              <div className="min-w-0 space-y-5">
                <div className={gridClass}>
                  <NumberField
                    label="Profundidad máxima"
                    hint="De 1 a 6 niveles."
                    min={1}
                    max={6}
                    value={agent.max_depth}
                    onChange={(max_depth) => updateAgent({ max_depth })}
                  />

                  <NumberField
                    label="Pasos máximos"
                    hint="De 5 a 100 pasos."
                    min={5}
                    max={100}
                    value={agent.max_steps}
                    onChange={(max_steps) => updateAgent({ max_steps })}
                  />
                </div>

                <Field
                  label="Carpeta de trabajo"
                  hint="Déjala vacía para usar la carpeta predeterminada."
                >
                  <input
                    value={agent.workspace}
                    placeholder={reply.workspace}
                    className={controlClass}
                    spellCheck={false}
                    autoCapitalize="none"
                    onChange={(event) =>
                      updateAgent({ workspace: event.currentTarget.value })
                    }
                  />
                </Field>

                <FolderEditor
                  folders={agent.folders}
                  local={
                    connection?.state === "connected" &&
                    connection.mode === "local"
                  }
                  onChange={(folders) => updateAgent({ folders })}
                />

                <NumberField
                  label="Tiempo límite de comandos"
                  hint="Segundos que puede durar cada comando."
                  min={1}
                  value={agent.shell_timeout_secs}
                  onChange={(shell_timeout_secs) =>
                    updateAgent({ shell_timeout_secs })
                  }
                />

                <Toggle
                  label="Modo automático"
                  hint="El agente trabaja sin pedirte permiso en lo cotidiano. Siempre te preguntará antes de borrar, pagar, enviar correos, instalar programas, tocar claves o cambiar archivos tuyos fuera de la carpeta de trabajo. Si no respondes en 15 minutos, no lo hace y sigue con lo demás. Reduce el riesgo, no lo elimina."
                  checked={agent.auto_mode}
                  onChange={(auto_mode) =>
                    updateAgent(
                      auto_mode
                        ? { auto_mode, approve_all_commands: false }
                        : { auto_mode },
                    )
                  }
                />

                <Toggle
                  label="Pedir permiso para todos los comandos"
                  hint="Nova te pedirá confirmación antes de ejecutar cada comando."
                  checked={agent.approve_all_commands}
                  onChange={(approve_all_commands) =>
                    updateAgent(
                      approve_all_commands
                        ? { approve_all_commands, auto_mode: false }
                        : { approve_all_commands },
                    )
                  }
                />

                <McpEditor
                  servers={agent.mcp_servers}
                  onChange={(mcp_servers) => updateAgent({ mcp_servers })}
                />
              </div>
            </Section>

            <ConnectorsSection />

            <Section title="Control de pantalla">
              <div className="min-w-0 space-y-5">
                <ChoiceGroup
                  name="nova-computer-mode"
                  label="Modo de control"
                  value={computer.mode}
                  options={computerModes}
                  onChange={(mode) => updateComputer({ mode })}
                />

                <p className="text-sm leading-5 text-warn">
                  Pulsa Esc dos veces para detener el control de pantalla.
                </p>
                {engineStatus.screen && engineStatus.screen.how !== "none" && (
                  <p className="text-sm leading-5 text-soft">
                    {engineStatus.screen.how === "vision"
                      ? "El modelo que usas ahora ve imágenes: mira capturas de la pantalla."
                      : "El modelo que usas ahora no ve imágenes: Nova le lee los botones y textos."}
                  </p>
                )}

                <div className={dividerClass}>
                  {info?.can_host && connection?.state === "connected" && connection.mode === "local" && (
                    <ScreenShortcut
                      keys={info.platform === "macos" ? "⌃⇧Espacio" : "Ctrl+Mayús+Espacio"}
                      enabled={computer.shortcut ?? false}
                      saved={reply.settings.computer.shortcut ?? false}
                      onChange={(shortcut) => updateComputer({ shortcut })}
                    />
                  )}
                  {!!computer.cloud_allowed?.length && (
                    <div className="space-y-2">
                      <p className="text-sm font-medium">Pueden recibir lo que se ve en la pantalla</p>
                      {computer.cloud_allowed.map((id) => (
                        <div key={id} className="flex min-h-11 items-center justify-between gap-3 text-sm">
                          {providers[id].label}
                          <Button
                            type="button"
                            variant="ghost"
                            onClick={() => updateComputer({ cloud_allowed: computer.cloud_allowed?.filter((other) => other !== id) })}
                          >
                            Retirar el permiso
                          </Button>
                        </div>
                      ))}
                    </div>
                  )}
                  <Toggle
                    label="Mostrar el ratón de Nova"
                    hint="Una flecha con resplandor azul enseña por dónde va y dónde pulsa."
                    checked={computer.overlay}
                    onChange={(overlay) => updateComputer({ overlay })}
                  />

                  <NumberField
                    label="Máximo de acciones"
                    min={1}
                    value={computer.max_actions}
                    onChange={(max_actions) =>
                      updateComputer({ max_actions })
                    }
                  />

                  <Toggle
                    label="Ocultar gestores de contraseñas"
                    hint="Evita que aparezcan en las capturas de pantalla."
                    checked={computer.hide_password_managers}
                    onChange={(hide_password_managers) =>
                      updateComputer({ hide_password_managers })
                    }
                  />
                </div>

                <div className={dividerClass}>
                  <div className={actionsClass}>
                    <Button
                      type="button"
                      variant="secondary"
                      icon={<Monitor size={16} />}
                      onClick={showPreview}
                    >
                      Ver qué captura
                    </Button>

                    {preview && (
                      <Button
                        type="button"
                        variant="ghost"
                        icon={<EyeOff size={16} />}
                        onClick={() => setPreview(null)}
                      >
                        Ocultar captura
                      </Button>
                    )}

                    <ReopenButton />
                  </div>

                  {preview && (
                    <figure className="min-w-0 space-y-2">
                      <img
                        src={preview}
                        alt="Vista previa de la pantalla que captura Nova"
                        className="block h-auto max-h-96 w-full rounded-lg border border-line object-contain"
                      />

                      <figcaption className={hintClass}>
                        Captura actual del ordenador.
                      </figcaption>
                    </figure>
                  )}
                </div>
              </div>
            </Section>

            <Section title="Correo">
              <div className="min-w-0 space-y-5">
                <div className="space-y-3">
                  <h3 className={headingClass}>Cuentas conectadas</h3>

                  {accounts.length === 0 ? (
                    <p className={hintClass}>
                      Todavía no has conectado ninguna cuenta.
                    </p>
                  ) : (
                    <div className="divide-y divide-line">
                      {accounts.map((account) => (
                        <div
                          key={account.id}
                          className="min-w-0 space-y-2 py-4 first:pt-0 last:pb-0"
                        >
                          <div className={rowClass}>
                            <div className="min-w-0 flex-1 space-y-1">
                              <p className="break-all text-sm font-medium text-ink">
                                {account.email}
                              </p>

                              <p className="text-xs text-soft">
                                {account.provider === "gmail"
                                  ? "Gmail"
                                  : "Outlook"}
                              </p>
                            </div>

                            <InlineConfirmation
                              label="Quitar"
                              question={`¿Quieres quitar la cuenta ${account.email} de Nova?`}
                              confirmLabel="Quitar cuenta"
                              onConfirm={() => deleteAccount(account.id)}
                            />
                          </div>

                          {account.last_sync && (
                            <p className="text-xs text-soft">
                              Última sincronización:{" "}
                              {formatDate(account.last_sync)}
                            </p>
                          )}

                          {account.error && (
                            <p
                              role="alert"
                              className="break-words text-sm text-bad"
                            >
                              {account.error}
                            </p>
                          )}
                        </div>
                      ))}
                    </div>
                  )}
                </div>

                <div className={dividerClass}>
                  <h3 className={headingClass}>Google</h3>

                  <Field label="ID de cliente de Google">
                    <input
                      className={controlClass}
                      value={watcher.gmail_client_id}
                      spellCheck={false}
                      autoCapitalize="none"
                      onChange={(event) =>
                        updateWatcher({
                          gmail_client_id: event.currentTarget.value,
                        })
                      }
                    />
                  </Field>

                  <SecretField
                    label="Secreto de cliente de Google"
                    name="google_client_secret"
                    saved={reply.secrets.google_client_secret}
                    onSaved={secretSaved}
                  />

                  <div className="space-y-2">
                    <Button
                      type="button"
                      variant="secondary"
                      icon={<Link2 size={16} />}
                      disabled={!gmailConfigured}
                      onClick={() => connectAccount("gmail")}
                    >
                      Conectar Gmail
                    </Button>

                    {!gmailConfigured && (
                      <p className={hintClass}>
                        Guarda el ID de cliente de Google para conectar Gmail.
                      </p>
                    )}
                  </div>
                </div>

                <div className={dividerClass}>
                  <h3 className={headingClass}>Microsoft</h3>

                  <Field label="ID de cliente de Microsoft">
                    <input
                      className={controlClass}
                      value={watcher.outlook_client_id}
                      autoCapitalize="none"
                      spellCheck={false}
                      onChange={(event) =>
                        updateWatcher({
                          outlook_client_id: event.currentTarget.value,
                        })
                      }
                    />
                  </Field>

                  <Field label="Tenant de Microsoft">
                    <input
                      className={controlClass}
                      value={watcher.outlook_tenant}
                      placeholder="common"
                      autoCapitalize="none"
                      spellCheck={false}
                      onChange={(event) =>
                        updateWatcher({
                          outlook_tenant: event.currentTarget.value,
                        })
                      }
                    />
                  </Field>

                  <div className="space-y-2">
                    <Button
                      type="button"
                      variant="secondary"
                      icon={<Link2 size={16} />}
                      disabled={!outlookConfigured}
                      onClick={() => connectAccount("outlook")}
                    >
                      Conectar Outlook
                    </Button>

                    {!outlookConfigured && (
                      <p className={hintClass}>
                        Guarda el ID de cliente de Microsoft para conectar
                        Outlook.
                      </p>
                    )}
                  </div>
                </div>

                <p className={hintClass}>
                  El navegador se abrirá en el ordenador donde se ejecuta
                  Nova para que autorices el acceso.
                </p>

                <div className={dividerClass}>
                  <Toggle
                    label="Permitir el uso de la nube para el correo"
                    checked={watcher.allow_cloud_email}
                    onChange={(allow_cloud_email) =>
                      updateWatcher({ allow_cloud_email })
                    }
                  />

                  <p className="text-sm leading-5 text-warn">
                    Si activas esta opción, el contenido de tus correos
                    podrá enviarse al proveedor de la nube.
                  </p>
                </div>
              </div>
            </Section>

            <Section title="Avisos">
              <div className="min-w-0 space-y-5">
                <div className="space-y-4">
                  <div className={rowClass}>
                    <h3 className={headingClass}>Telegram</h3>

                    <span
                      className={
                        telegramLinked
                          ? "text-sm font-medium text-good"
                          : "text-sm text-soft"
                      }
                    >
                      {telegramLinked ? "Vinculado" : "Sin vincular"}
                    </span>
                  </div>

                  <SecretField
                    label="Token del bot de Telegram"
                    name="telegram_bot_token"
                    saved={reply.secrets.telegram_bot_token}
                    onSaved={secretSaved}
                  />

                  <Toggle
                    label="Activar avisos por Telegram"
                    checked={bridge.telegram_enabled}
                    onChange={(telegram_enabled) =>
                      updateBridge({ telegram_enabled })
                    }
                  />

                  <div className="space-y-2">
                    <Button
                      type="button"
                      variant="secondary"
                      icon={<Link2 size={16} />}
                      disabled={!reply.secrets.telegram_bot_token}
                      onClick={pairTelegram}
                    >
                      {telegramLinked ? "Volver a vincular" : "Vincular"}
                    </Button>

                    {!reply.secrets.telegram_bot_token && (
                      <p className={hintClass}>
                        Guarda el token del bot antes de vincular Telegram.
                      </p>
                    )}
                  </div>

                  {telegramPairing && (
                    <div className="min-w-0 space-y-4 border-l-2 border-accent pl-3">
                      <p className={hintClass}>
                        Abre Telegram y completa la vinculación con{" "}
                        <span className="break-all font-medium text-ink">
                          {telegramPairing.bot.startsWith("@")
                            ? telegramPairing.bot
                            : `@${telegramPairing.bot}`}
                        </span>
                        .
                      </p>

                      <CopyableText
                        label="Código de vinculación"
                        value={telegramPairing.code}
                      />

                      <CopyableText
                        label="Enlace de Telegram"
                        value={telegramPairing.url}
                      />

                      <Button
                        type="button"
                        variant="ghost"
                        icon={<RefreshCw size={16} />}
                        onClick={refreshTelegram}
                      >
                        Comprobar vinculación
                      </Button>
                    </div>
                  )}
                </div>

                <div className={dividerClass}>
                  <h3 className={headingClass}>ntfy</h3>

                  <Toggle
                    label="Activar avisos por ntfy"
                    checked={bridge.ntfy_enabled}
                    onChange={(ntfy_enabled) =>
                      updateBridge({ ntfy_enabled })
                    }
                  />

                  <Field label="URL del servidor">
                    <input
                      type="url"
                      value={bridge.ntfy_url}
                      placeholder="https://ntfy.sh"
                      className={controlClass}
                      autoCapitalize="none"
                      spellCheck={false}
                      onChange={(event) =>
                        updateBridge({ ntfy_url: event.currentTarget.value })
                      }
                    />
                  </Field>

                  <Field label="Tema">
                    <input
                      value={bridge.ntfy_topic}
                      className={controlClass}
                      autoCapitalize="none"
                      spellCheck={false}
                      onChange={(event) =>
                        updateBridge({
                          ntfy_topic: event.currentTarget.value,
                        })
                      }
                    />
                  </Field>

                  <SecretField
                    label="Token de ntfy"
                    name="ntfy_token"
                    saved={reply.secrets.ntfy_token}
                    onSaved={secretSaved}
                  />
                </div>

                <div className={dividerClass}>
                  <p className={hintClass}>
                    La prueba usa los canales y ajustes que ya has guardado.
                  </p>

                  <Button
                    type="button"
                    variant="secondary"
                    icon={<Send size={16} />}
                    onClick={testNotifications}
                  >
                    Enviar prueba
                  </Button>
                </div>
              </div>
            </Section>

            <Section
              title="Memoria"
              hint="Información que Nova recuerda para futuras conversaciones."
            >
              <div className="min-w-0 space-y-5">
                <div className="space-y-3">
                  <Field label="Nuevo recuerdo">
                    <textarea
                      rows={3}
                      value={memoryText}
                      placeholder="Por ejemplo, prefiero respuestas breves."
                      disabled={memoryBusy}
                      className={`${controlClass} resize-y`}
                      onChange={(event) =>
                        setMemoryText(event.currentTarget.value)
                      }
                    />
                  </Field>

                  <Button
                    type="button"
                    variant="secondary"
                    icon={<Plus size={16} />}
                    disabled={memoryBusy || !memoryText.trim()}
                    onClick={addMemory}
                  >
                    Añadir recuerdo
                  </Button>
                </div>

                <div className={dividerClass}>
                  <h3 className={headingClass}>
                    Recuerdos guardados ({memories.length})
                  </h3>

                  {memories.length === 0 ? (
                    <p className={hintClass}>
                      Nova todavía no tiene recuerdos guardados.
                    </p>
                  ) : (
                    <ul className="min-w-0 divide-y divide-line">
                      {memories.map((memory) => (
                        <li
                          key={memory.id}
                          className="flex min-w-0 items-start gap-3 py-4 first:pt-0 last:pb-0"
                        >
                          <div className="min-w-0 flex-1 space-y-1">
                            <p className="whitespace-pre-wrap break-words text-sm leading-6 text-ink">
                              {memory.text}
                            </p>

                            <time
                              dateTime={memory.created_at}
                              className="block text-xs text-soft"
                            >
                              {formatDate(memory.created_at)}
                            </time>
                          </div>

                          <IconButton
                            type="button"
                            label="Borrar recuerdo"
                            disabled={memoryBusy}
                            onClick={() => deleteMemory(memory.id)}
                          >
                            <Trash2 size={17} />
                          </IconButton>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              </div>
            </Section>

            <SkillsSection />

            <Section
              title="Red"
              hint="Los cambios se aplican al guardar."
            >
              <div className="min-w-0 space-y-5">
                <div className={gridClass}>
                  <Field label="Nombre del nodo">
                    <input
                      value={draft.node_name}
                      className={controlClass}
                      onChange={(event) =>
                        updateDraft({
                          node_name: event.currentTarget.value,
                        })
                      }
                    />
                  </Field>

                  <NumberField
                    label="Puerto"
                    min={1}
                    max={65535}
                    value={server.port}
                    onChange={(port) => updateServer({ port })}
                  />
                </div>

                <Toggle
                  label="Exponer en Tailscale"
                  hint="Permite conectarse desde otros dispositivos de tu red Tailscale."
                  checked={server.expose_tailscale}
                  onChange={(expose_tailscale) =>
                    updateServer({ expose_tailscale })
                  }
                />

                <Toggle
                  label="Exponer en la red local"
                  hint="Permite el acceso desde otros dispositivos de la misma red."
                  checked={server.expose_lan}
                  onChange={(expose_lan) =>
                    updateServer({ expose_lan })
                  }
                />

                <p className="text-sm leading-5 text-warn">
                  En la red local, los datos viajan sin cifrar. Activa esta
                  opción solo en redes de confianza.
                </p>

                {reply.public_url && (
                  <div className={dividerClass}>
                    <CopyableText
                      label="Dirección actual del nodo"
                      value={reply.public_url}
                    />
                  </div>
                )}
              </div>
            </Section>
          </fieldset>
        </div>

        {dirty && (
          <div className="sticky bottom-0 z-10 border-t border-line bg-page px-4 pt-3 pb-[max(0.75rem,env(safe-area-inset-bottom))] sm:px-6">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <p
                role="status"
                className="hidden text-sm text-soft sm:block"
              >
                Cambios sin guardar
              </p>

              <div className="flex w-full min-w-0 items-center justify-end gap-2 sm:w-auto">
                <Button
                  type="button"
                  variant="ghost"
                  disabled={saving}
                  onClick={discard}
                >
                  Descartar
                </Button>

                <Button
                  type="button"
                  variant="primary"
                  icon={<Save size={16} />}
                  disabled={saving}
                  onClick={save}
                >
                  {saving ? "Guardando…" : "Guardar cambios"}
                </Button>
              </div>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

/** Ajustes sin ordenador: los demás viven en él. */
export function DeviceSettings() {
  const build = useBuild();
  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto max-w-2xl space-y-6 px-4 py-6 sm:px-6">
        <h1 className="font-serif text-3xl">Ajustes</h1>
        <Section title="Tu ordenador"><Computers settings /></Section>
        <DeviceModelSection />
        <Section title="Apariencia">
          <ThemePicker />
        </Section>
        <p className="text-sm text-soft">Los demás ajustes están en tu ordenador y aparecen al conectarte a él.</p>
        {build && <p className="text-sm text-soft">{build}</p>}
      </div>
    </div>
  );
}

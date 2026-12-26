import { Check, Copy, LoaderCircle, RotateCw } from "./icons";
import { type ButtonHTMLAttributes, type ReactNode, useState } from "react";
import { api } from "../lib/api";
import { useStore } from "../store";

const variants = {
  primary: "bg-fill text-fill-ink hover:opacity-90",
  secondary: "border border-line bg-card hover:bg-hover",
  ghost: "text-soft hover:bg-hover hover:text-ink",
  danger: "border border-line bg-card text-bad hover:bg-hover",
};

interface ButtonProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "onClick"> {
  variant?: keyof typeof variants;
  icon?: ReactNode;
  /** Si devuelve una promesa, el botón se bloquea hasta que termina. */
  onClick?: () => unknown;
}

export function Button({ variant = "secondary", icon, onClick, className = "", children, disabled, ...rest }: ButtonProps) {
  const [busy, setBusy] = useState(false);
  const run = async () => {
    setBusy(true);
    try {
      await onClick?.();
    } finally {
      setBusy(false);
    }
  };
  return (
    <button
      type="button"
      disabled={disabled || busy}
      onClick={onClick && (() => void run())}
      className={`inline-flex min-h-10 items-center justify-center gap-2 rounded-lg px-3.5 text-sm font-medium disabled:opacity-50 ${variants[variant]} ${className}`}
      {...rest}
    >
      {busy ? <LoaderCircle size={16} className="animate-spin" aria-hidden /> : icon}
      {children}
    </button>
  );
}

export function IconButton({ label, children, className = "", ...rest }: ButtonHTMLAttributes<HTMLButtonElement> & { label: string }) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      className={`inline-flex size-10 shrink-0 items-center justify-center rounded-lg text-soft hover:bg-hover hover:text-ink disabled:opacity-40 ${className}`}
      {...rest}
    >
      {children}
    </button>
  );
}

/** El asa de una hoja: solo existe donde se puede arrastrar. */
export const Grabber = () => <span aria-hidden className="absolute top-1.5 left-1/2 h-1 w-9 -translate-x-1/2 rounded-full bg-line lg:hidden" />;

/** Copia `text`, o lo que devuelva. Con `children`, el botón lleva también texto. */
export function CopyButton({ label, text, children, className = "" }: {
  label: string;
  text: string | (() => string);
  children?: ReactNode;
  className?: string;
}) {
  const [copied, setCopied] = useState(false);
  const Icon = copied ? Check : Copy;
  return (
    <button
      type="button"
      aria-label={copied ? "Copiado" : label}
      title={label}
      onClick={() => void useStore.getState().attempt(async () => {
        await navigator.clipboard.writeText(typeof text === "string" ? text : text());
        setCopied(true);
        setTimeout(() => setCopied(false), 1500);
      })}
      className={`inline-flex size-11 shrink-0 items-center justify-center gap-2 rounded-lg text-sm text-soft hover:bg-hover hover:text-ink ${children ? "w-auto px-3.5" : ""} ${className}`}
    >
      <Icon size={17} aria-hidden />
      {children && (copied ? "Copiado" : children)}
    </button>
  );
}

export const inputClass =
  "w-full rounded-lg border border-line bg-card px-3 py-2 text-sm text-ink placeholder:text-soft disabled:opacity-60";

export function Field({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <label className="block space-y-1.5">
      <span className="block text-sm font-medium">{label}</span>
      {children}
      {hint && <span className="block text-sm text-soft">{hint}</span>}
    </label>
  );
}

export function Toggle({ label, hint, checked, onChange, disabled }: {
  label: string;
  hint?: ReactNode;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
}) {
  return (
    <label className="flex min-h-10 items-start gap-3">
      <input
        type="checkbox"
        role="switch"
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
        className="mt-0.5 size-5 shrink-0 accent-accent"
      />
      <span>
        <span className="block text-sm font-medium">{label}</span>
        {hint && <span className="block text-sm text-soft">{hint}</span>}
      </span>
    </label>
  );
}

/** Lista de frases editable: reglas, intereses, remitentes. */
export function TagList({ label, hint, placeholder, items, onChange }: {
  label: string;
  hint?: ReactNode;
  placeholder: string;
  items: string[];
  onChange: (items: string[]) => void;
}) {
  const [text, setText] = useState("");
  const add = () => {
    const value = text.trim();
    if (value && !items.includes(value)) onChange([...items, value]);
    setText("");
  };
  return (
    <div className="space-y-2">
      <Field label={label} hint={hint}>
        <div className="flex gap-2">
          <input
            value={text}
            placeholder={placeholder}
            onChange={(event) => setText(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && !event.nativeEvent.isComposing) {
                event.preventDefault();
                add();
              }
            }}
            className={inputClass}
          />
          <Button onClick={add} disabled={!text.trim()}>Añadir</Button>
        </div>
      </Field>
      {items.length > 0 && (
        <ul className="divide-y divide-line rounded-lg border border-line">
          {items.map((item) => (
            <li key={item} className="flex items-center justify-between gap-2 py-0.5 pr-1 pl-3 text-sm">
              <span className="min-w-0 break-words">{item}</span>
              <Button variant="ghost" aria-label={`Quitar ${item}`} onClick={() => onChange(items.filter((other) => other !== item))}>
                Quitar
              </Button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

export function Section({ title, hint, children }: { title: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <section className="space-y-4 border-t border-line pt-6 first:border-t-0 first:pt-0">
      <div>
        <h2 className="font-serif text-xl">{title}</h2>
        {hint && <p className="mt-1 text-sm text-soft">{hint}</p>}
      </div>
      {children}
    </section>
  );
}

export function Spinner({ label }: { label: string }) {
  return (
    <p role="status" className="flex items-center gap-2 text-sm text-soft">
      <LoaderCircle size={16} className="animate-spin" aria-hidden /> {label}
    </p>
  );
}

export function timeAgo(iso: string, now = Date.now()): string {
  const minutes = Math.round((now - new Date(iso).getTime()) / 60_000);
  if (minutes < 1) return "ahora mismo";
  if (minutes < 60) return `hace ${minutes} min`;
  if (minutes < 24 * 60) return `hace ${Math.round(minutes / 60)} h`;
  return new Date(iso).toLocaleDateString("es-ES", { day: "numeric", month: "short" });
}

/** Solo en el propio Mac: macOS no aplica los permisos nuevos hasta que la app se reabre. */
export function ReopenButton() {
  const attempt = useStore((state) => state.attempt);
  const shown = useStore(
    (state) => state.info?.platform === "macos" && state.connection?.state === "connected" && state.connection.mode === "local",
  );
  if (!shown) return null;
  return (
    <Button icon={<RotateCw size={16} aria-hidden />} onClick={() => attempt(api.reopenApp).then(() => undefined)}>
      Reabrir Nova
    </Button>
  );
}

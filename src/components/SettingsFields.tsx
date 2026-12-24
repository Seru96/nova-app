import { useState } from "react";
import { Check, KeyRound } from "lucide-react";
import { api } from "../lib/api";
import type { SecretName } from "../lib/protocol";
import { useStore } from "../store";
import { Button, Field, inputClass } from "./ui";

export const controlClass = `${inputClass} w-full min-w-0`;
export const actionsClass = "flex flex-wrap items-center gap-2";

export function InlineConfirmation({
  label,
  question,
  confirmLabel,
  onConfirm,
  disabled = false,
}: {
  label: string;
  question: string;
  confirmLabel: string;
  onConfirm: () => Promise<boolean>;
  disabled?: boolean;
}) {
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);

  async function confirm() {
    setBusy(true);

    try {
      if (await onConfirm()) {
        setConfirming(false);
      }
    } finally {
      setBusy(false);
    }
  }

  if (!confirming) {
    return (
      <Button
        type="button"
        variant="ghost"
        disabled={disabled}
        onClick={() => setConfirming(true)}
      >
        {label}
      </Button>
    );
  }

  return (
    <div className="w-full min-w-0 space-y-3">
      <p className="text-sm leading-5 text-warn">{question}</p>

      <div className={actionsClass}>
        <Button
          type="button"
          variant="danger"
          disabled={busy || disabled}
          onClick={confirm}
        >
          {confirmLabel}
        </Button>

        <Button
          type="button"
          variant="ghost"
          disabled={busy}
          onClick={() => setConfirming(false)}
        >
          Cancelar
        </Button>
      </div>
    </div>
  );
}

export function SecretField({
  label,
  name,
  saved,
  onSaved,
}: {
  label: string;
  name: SecretName;
  saved: boolean;
  onSaved: (name: SecretName, saved: boolean) => void;
}) {
  const attempt = useStore((state) => state.attempt);
  const notify = useStore((state) => state.notify);

  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);

  async function save(next: string): Promise<boolean> {
    setBusy(true);

    try {
      const success = await attempt(async () => {
        await api.saveSecret(name, next);
        return true;
      });

      if (!success) {
        return false;
      }

      setValue("");
      onSaved(name, next !== "");

      notify(
        "info",
        next === "" ? "Clave borrada." : "Clave guardada.",
      );

      return true;
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="min-w-0 space-y-2">
      <Field
        label={label}
        hint={
          saved ? (
            <span className="inline-flex items-center gap-1 text-good">
              <Check size={14} />
              Guardada
            </span>
          ) : (
            "Sin guardar"
          )
        }
      >
        <input
          type="password"
          autoComplete="new-password"
          autoCapitalize="none"
          spellCheck={false}
          placeholder={
            saved ? "Escribe una nueva para sustituirla" : "Introduce la clave"
          }
          value={value}
          disabled={busy}
          onChange={(event) => setValue(event.currentTarget.value)}
          className={controlClass}
        />
      </Field>

      <div className={actionsClass}>
        <Button
          type="button"
          variant="secondary"
          icon={<KeyRound size={16} />}
          disabled={busy || !value.trim()}
          onClick={() => save(value.trim())}
        >
          {saved ? "Sustituir" : "Guardar clave"}
        </Button>

        {saved && (
          <InlineConfirmation
            label="Borrar clave"
            question="¿Quieres borrar la clave guardada?"
            confirmLabel="Borrar"
            disabled={busy}
            onConfirm={() => save("")}
          />
        )}
      </div>
    </div>
  );
}

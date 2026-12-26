import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { ArtifactVersion } from "../lib/protocol";
import { useStore } from "../store";

const when = (iso: string) =>
  `La del ${new Date(iso).toLocaleString("es-ES", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" })}`;

/** Lo que había antes de cada cambio. No se ve si no hay nada que recuperar. */
export function VersionPicker({ id, onPick }: { id: string; onPick: (version: ArtifactVersion) => void }) {
  const attempt = useStore((state) => state.attempt);
  const [versions, setVersions] = useState<ArtifactVersion[]>([]);
  useEffect(() => {
    let current = true;
    void attempt(() => api.versions(id)).then((list) => current && list && setVersions(list));
    return () => {
      current = false;
    };
  }, [id, attempt]);

  return versions.length > 0 && (
    <label className="flex shrink-0 items-center gap-2 border-b border-line px-4 py-1.5 text-sm text-soft">
      Recuperar
      <select
        value=""
        onChange={({ target }) => {
          const version = versions.find((item) => item.id === Number(target.value));
          if (version) onPick(version);
        }}
        className="min-h-10 min-w-0 rounded-lg bg-transparent px-1 text-ink hover:bg-hover"
      >
        <option value="">una versión anterior…</option>
        {versions.map((version) => (
          <option key={version.id} value={version.id}>{when(version.saved_at)}</option>
        ))}
      </select>
    </label>
  );
}

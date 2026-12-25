import { useSyncExternalStore } from "react";

const query = "(min-width: 1024px)";

/** Hay sitio para el chat y un panel al lado. */
export function useWide(): boolean {
  return useSyncExternalStore(
    (changed) => {
      const media = window.matchMedia(query);
      media.addEventListener("change", changed);
      return () => media.removeEventListener("change", changed);
    },
    () => window.matchMedia(query).matches,
  );
}

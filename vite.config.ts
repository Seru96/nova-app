import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const page = (name: string) => fileURLToPath(new URL(name, import.meta.url));

/** Commit de esta compilación, o vacío si no se sabe. `NOVA_COMMIT` manda sobre Git. */
function commit(): string {
  const given = process.env.NOVA_COMMIT?.trim();
  if (given) return given.slice(0, 7);
  const git = (...args: string[]) =>
    execFileSync("git", args, { cwd: page("."), encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
  try {
    // Sin «.git» propio, el commit sería el de otro repositorio que la contenga.
    if (git("rev-parse", "--show-prefix")) return "";
    const changed = git("status", "--porcelain", "--untracked-files=no") !== "";
    return git("rev-parse", "HEAD").slice(0, 7) + (changed ? "+" : "");
  } catch {
    return "";
  }
}

export default defineConfig({
  define: { __NOVA_COMMIT__: JSON.stringify(commit()) },
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    // Lo define «tauri ios dev» para que el dispositivo llegue al servidor.
    host: process.env.TAURI_DEV_HOST ?? false,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: {
    target: ["es2022", "safari15"],
    rollupOptions: { input: { main: page("index.html"), overlay: page("overlay.html") } },
  },
});

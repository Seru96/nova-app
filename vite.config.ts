import { fileURLToPath } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const page = (name: string) => fileURLToPath(new URL(name, import.meta.url));

export default defineConfig({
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

// Pide a iOS más memoria para los modelos del iPhone y el iPad. Se ejecuta
// después de `tauri ios init`, que crea el proyecto de Xcode. Con `--off` lo quita.
import { globSync, readFileSync, writeFileSync } from "node:fs";

const entry = "\t<key>com.apple.developer.kernel.increased-memory-limit</key>\n\t<true/>\n";
const off = process.argv.includes("--off");
const [file] = globSync("src-tauri/gen/apple/*_iOS/*.entitlements");
if (!file) {
  console.error("Falta el proyecto de Xcode: ejecuta antes `npm run tauri -- ios init`.");
  process.exit(1);
}
const without = readFileSync(file, "utf8")
  .replace(/\s*<key>com\.apple\.developer\.kernel\.increased-memory-limit<\/key>\s*<(true|false)\s*\/>/g, "")
  .replace(/<dict\s*\/>/, "<dict>\n</dict>")
  .replace(/\s*<\/dict>/, "\n</dict>");
const at = without.lastIndexOf("</dict>");
if (at < 0) throw new Error(`${file} no es un archivo de permisos válido`);
writeFileSync(file, off ? without : without.slice(0, at) + entry + without.slice(at));
console.log(`${file}: ${off ? "sin" : "con"} más memoria para los modelos`);

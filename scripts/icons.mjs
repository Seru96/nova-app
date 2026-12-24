// Dibuja el búho de Nova y genera con él todos los iconos: `npm run icons`.
import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const icons = join(root, "src-tauri/icons");
const cli = join(root, "node_modules/@tauri-apps/cli/tauri.js");
const work = mkdtempSync(join(tmpdir(), "nova-icons-"));

const BODY =
  "M272 206C338 250 420 268 512 268S686 250 752 206C784 272 796 352 796 456V542C796 710 670 830 512 830S228 710 228 542V456C228 352 240 272 272 206Z";

const outline = (color, width, shapes) =>
  `<g fill="none" stroke="${color}" stroke-width="${width}" stroke-linecap="round" stroke-linejoin="round">${shapes}</g>`;

const owl = (color) =>
  outline(color, 44, `<path d="${BODY}"/><circle cx="394" cy="452" r="82"/><circle cx="630" cy="452" r="82"/>`) +
  `<path d="M480 560H544L512 604Z" fill="${color}" stroke="${color}" stroke-width="24" stroke-linejoin="round"/>`;

// Por debajo de 48 px los aros se emborronan: trazo más grueso y ojos macizos.
const smallOwl = (color) =>
  outline(color, 78, `<path d="${BODY}"/>`) +
  `<g fill="${color}"><circle cx="388" cy="470" r="76"/><circle cx="636" cy="470" r="76"/>` +
  `<path d="M476 590H548L512 640Z" stroke="${color}" stroke-width="30" stroke-linejoin="round"/></g>`;

/** Coloca el búho, centrado y a escala, sobre un fondo opcional. */
function svg(drawing, { scale, tile }) {
  const background = tile
    ? `<defs><linearGradient id="g" x2="0" y2="1"><stop stop-color="#2a2a2c"/><stop offset="1"/></linearGradient></defs>` +
      `<rect x="${tile.inset}" y="${tile.inset}" width="${1024 - 2 * tile.inset}" height="${1024 - 2 * tile.inset}" rx="${tile.radius}" fill="url(#g)"/>`
    : "";
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">${background}` +
    `<g transform="translate(512 512) scale(${scale}) translate(-512 -518)">${drawing}</g></svg>\n`
  );
}

/** Convierte un SVG con la herramienta de Tauri y devuelve la carpeta del resultado. */
function render(name, source, ...options) {
  const out = join(work, name);
  mkdirSync(out);
  writeFileSync(`${out}.svg`, source);
  execFileSync(process.execPath, [cli, "icon", `${out}.svg`, "-o", out, ...options], { cwd: root, stdio: ["ignore", "ignore", "inherit"] });
  return out;
}

const pngs = (sizes) => sizes.flatMap((size) => ["-p", String(size)]);

/** Un .ico es una cabecera, un índice y los PNG uno detrás de otro. */
function ico(images) {
  const header = Buffer.alloc(6 + 16 * images.length);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(images.length, 4);
  let offset = header.length;
  images.forEach(({ size, data }, index) => {
    const entry = 6 + 16 * index;
    header.writeUInt8(size % 256, entry);
    header.writeUInt8(size % 256, entry + 1);
    header.writeUInt16LE(1, entry + 4);
    header.writeUInt16LE(32, entry + 6);
    header.writeUInt32LE(data.length, entry + 8);
    header.writeUInt32LE(offset, entry + 12);
    offset += data.length;
  });
  return Buffer.concat([header, ...images.map(({ data }) => data)]);
}

try {
  const rounded = { inset: 0, radius: 229 };
  const app = svg(owl("#fff"), { scale: 0.9, tile: rounded });
  const SMALL = [16, 20, 24, 32, 40];
  const LARGE = [48, 64, 128, 256];

  // Windows y Linux: baldosa redondeada.
  const base = render("app", app);
  const large = render("large", app, ...pngs(LARGE));
  const small = render("small", svg(smallOwl("#fff"), { scale: 1.2, tile: rounded }), ...pngs(SMALL));
  for (const file of ["32x32", "64x64", "128x128", "128x128@2x", "icon", "StoreLogo", ...[30, 44, 71, 89, 107, 142, 150, 284, 310].map((n) => `Square${n}x${n}Logo`)]) {
    cpSync(join(base, `${file}.png`), join(icons, `${file}.png`));
  }
  cpSync(join(small, "32x32.png"), join(icons, "32x32.png"));
  // Tauri usa la primera imagen del .ico en la ventana y en la bandeja: 32 px.
  const frames = [32, ...SMALL.filter((size) => size !== 32), ...LARGE];
  writeFileSync(
    join(icons, "icon.ico"),
    ico(frames.map((size) => ({ size, data: readFileSync(join(SMALL.includes(size) ? small : large, `${size}x${size}.png`)) }))),
  );

  // macOS no recorta el icono: la baldosa lleva el margen de la plantilla de Apple.
  const mac = render("mac", svg(owl("#fff"), { scale: 0.725, tile: { inset: 100, radius: 185 } }));
  cpSync(join(mac, "icon.icns"), join(icons, "icon.icns"));

  // iOS sí lo recorta: cuadrado completo y sin transparencia.
  const ios = render("ios", svg(owl("#fff"), { scale: 0.9, tile: { inset: 0, radius: 0 } }), "--ios-color", "#000");
  cpSync(join(ios, "ios"), join(icons, "ios"), { recursive: true });

  // Barra de menús de macOS: silueta que el sistema tiñe según el fondo.
  const tray = render("tray", svg(smallOwl("#000"), { scale: 1.42 }), ...pngs([36]));
  cpSync(join(tray, "36x36.png"), join(icons, "tray-macos.png"));

  writeFileSync(join(root, "public/nova.svg"), app);
} finally {
  rmSync(work, { recursive: true, force: true });
}

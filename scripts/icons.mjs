// Genera todos los iconos de Nova con el dibujo de src/logo.json: `npm run icons`.
import { execFileSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const icons = join(root, "src-tauri/icons");
const cli = join(root, "node_modules/@tauri-apps/cli/tauri.js");
const work = mkdtempSync(join(tmpdir(), "nova-icons-"));

const logo = JSON.parse(readFileSync(join(root, "src/logo.json"), "utf8"));
const LIGHT = { from: "#fff", to: "#ececee", ink: "#000", edge: "#000" };
const DARK = { from: "#2a2a2c", to: "#000", ink: "#fff", edge: "#fff" };

// El trazo original mide 9. En tamaños pequeños se pierde, así que ahí engorda.
const LARGE_LINE = { stroke: 9, scale: 2.6 };
const MEDIUM_LINE = { stroke: 12, scale: 2.7 };
const SMALL_LINE = { stroke: 17, scale: 3.1 };

/** Coloca el dibujo, centrado, sobre una baldosa opcional. */
function svg({ stroke, scale }, { colors = LIGHT, tile } = {}) {
  const box = tile && `x="${tile.inset}" y="${tile.inset}" width="${1024 - 2 * tile.inset}" height="${1024 - 2 * tile.inset}" rx="${tile.radius}"`;
  // El borde separa la baldosa de un fondo de su mismo color; iOS recorta la suya.
  const edge = tile?.radius ? ` stroke="${colors.edge}" stroke-opacity=".12" stroke-width="6"` : "";
  const background = tile
    ? `<defs><linearGradient id="g" x2="0" y2="1"><stop stop-color="${colors.from}"/><stop offset="1" stop-color="${colors.to}"/></linearGradient></defs>` +
      `<rect ${box} fill="url(#g)"${edge}/>`
    : "";
  const [x, y] = logo.center;
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">${background}` +
    `<path transform="translate(512 512) scale(${scale}) translate(${-x} ${-y})" d="${logo.path}" fill="none" stroke="${colors.ink}" stroke-width="${stroke}" stroke-linecap="round" stroke-linejoin="round"/></svg>\n`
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

/** Un .icns es una cabecera y bloques de tipo, longitud y datos. */
function icnsBlocks(file) {
  const data = readFileSync(file);
  const blocks = [];
  for (let at = 8; at < data.length; at += data.readUInt32BE(at + 4)) {
    blocks.push(data.subarray(at, at + data.readUInt32BE(at + 4)));
  }
  return blocks;
}

try {
  const rounded = { inset: 3, radius: 226 };
  const SMALL = [16, 20, 24, 32, 40];
  const MEDIUM = [48, 64];
  const LARGE = [128, 256];

  // Windows y Linux: baldosa redondeada.
  const base = render("app", svg(LARGE_LINE, { tile: rounded }));
  const medium = render("medium", svg(MEDIUM_LINE, { tile: rounded }));
  const small = render("small", svg(SMALL_LINE, { tile: rounded }));
  const pick = (size) => (size <= 40 ? small : size <= 89 ? medium : base);
  for (const [file, size] of [["32x32", 32], ["64x64", 64], ["128x128", 128], ["128x128@2x", 256], ["icon", 512], ["StoreLogo", 50], ...[30, 44, 71, 89, 107, 142, 150, 284, 310].map((n) => [`Square${n}x${n}Logo`, n])]) {
    cpSync(join(pick(size), `${file}.png`), join(icons, `${file}.png`));
  }
  const frame = Object.fromEntries([
    ...[["small-ico", SMALL_LINE, SMALL], ["medium-ico", MEDIUM_LINE, MEDIUM], ["large-ico", LARGE_LINE, LARGE]].flatMap(([name, line, sizes]) => {
      const out = render(name, svg(line, { tile: rounded }), ...pngs(sizes));
      return sizes.map((size) => [size, readFileSync(join(out, `${size}x${size}.png`))]);
    }),
  ]);
  // Tauri usa la primera imagen del .ico en la ventana y en la bandeja: 32 px.
  writeFileSync(join(icons, "icon.ico"), ico([32, 16, 20, 24, 40, ...MEDIUM, ...LARGE].map((size) => ({ size, data: frame[size] }))));

  // macOS no recorta el icono: la baldosa lleva el margen de la plantilla de Apple.
  const macTile = { inset: 100, radius: 185 };
  const mac = (name, line) => icnsBlocks(join(render(name, svg({ ...line, scale: line.scale * 0.805 }, { tile: macTile })), "icon.icns"));
  const thick = new Map(mac("mac-small", SMALL_LINE).map((block) => [block.toString("latin1", 0, 4), block]));
  const blocks = mac("mac", LARGE_LINE).map((block) => {
    const type = block.toString("latin1", 0, 4);
    return ["is32", "s8mk", "il32", "l8mk", "ic11", "ic12"].includes(type) ? thick.get(type) : block;
  });
  const header = Buffer.from("icns\0\0\0\0", "latin1");
  header.writeUInt32BE(blocks.reduce((total, block) => total + block.length, 8), 4);
  writeFileSync(join(icons, "icon.icns"), Buffer.concat([header, ...blocks]));

  // iOS recorta la baldosa y elige la clara o la oscura según el aspecto del sistema.
  rmSync(join(icons, "ios"), { recursive: true, force: true });
  mkdirSync(join(icons, "ios"));
  const square = { inset: 0, radius: 0 };
  for (const [name, colors] of [["AppIcon", LIGHT], ["AppIcon-dark", DARK]]) {
    const out = render(name, svg(LARGE_LINE, { colors, tile: square }), "--ios-color", colors.to);
    cpSync(join(out, "ios/AppIcon-512@2x.png"), join(icons, `ios/${name}.png`));
  }
  const image = (filename, appearance) => ({
    filename,
    idiom: "universal",
    platform: "ios",
    size: "1024x1024",
    ...(appearance && { appearances: [{ appearance: "luminosity", value: appearance }] }),
  });
  writeFileSync(
    join(icons, "ios/Contents.json"),
    `${JSON.stringify({ images: [image("AppIcon.png"), image("AppIcon-dark.png", "dark"), image("AppIcon-dark.png", "tinted")], info: { author: "xcode", version: 1 } }, null, 2)}\n`,
  );

  // Barra de menús de macOS: silueta que el sistema tiñe según el fondo.
  const tray = render("tray", svg({ stroke: 17, scale: 3.55 }), ...pngs([36]));
  cpSync(join(tray, "36x36.png"), join(icons, "tray-macos.png"));

  writeFileSync(join(root, "public/nova.svg"), svg(MEDIUM_LINE, { tile: rounded }));
} finally {
  rmSync(work, { recursive: true, force: true });
}

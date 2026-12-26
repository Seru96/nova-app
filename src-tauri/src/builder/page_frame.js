// Va delante de los programas de la app mientras se prueba.
(() => {
  const host = window.parent;
  if (host === window || !host.__novaError) return;
  const MINE = 0;
  const show = (value) => {
    if (value && value.stack !== undefined && value.message !== undefined) return `${value.name}: ${value.message}`;
    try { return typeof value === "string" ? value : JSON.stringify(value); } catch { return String(value); }
  };
  const place = (file, line) => {
    const name = String(file || "").split("/app/").pop().split(/[?#]/)[0];
    // Este programa va dentro de la página y corre sus líneas.
    if (/\.html?$/.test(name) && line > MINE) line -= MINE;
    return name && line ? ` (${name}, línea ${line})` : name ? ` (${name})` : "";
  };
  addEventListener("error", (event) => {
    if (event.target && event.target !== window) {
      const address = event.target.getAttribute?.("src") || event.target.getAttribute?.("href");
      host.__novaError(`No se ha podido cargar «${address}».`);
    } else host.__novaError(`${event.message}${place(event.filename, event.lineno)}`);
  }, true);
  addEventListener("unhandledrejection", (event) => host.__novaError(`Promesa sin atender: ${show(event.reason)}`));
  addEventListener("securitypolicyviolation", (event) => {
    if (/^https?:/.test(event.blockedURI)) host.__novaError(`La app pide algo de internet y tiene que funcionar sin conexión: ${event.blockedURI}`);
  });
  const old = console.error.bind(console);
  console.error = (...all) => { host.__novaError(`console.error: ${all.map(show).join(" ")}`.slice(0, 400)); old(...all); };
  window.alert = () => {};
  window.confirm = () => !!host.__novaAnswer("confirm");
  window.prompt = () => host.__novaAnswer("prompt");
  window.print = () => {};
  window.open = () => null;
  // La ventana está oculta y ahí el sistema no dibuja: sin esto, un juego se queda parado.
  window.requestAnimationFrame = (run) => setTimeout(() => run(performance.now()), 16);
  window.cancelAnimationFrame = (id) => clearTimeout(id);
})();

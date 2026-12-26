// Prueba una página de verdad, como la usaría una persona. La app va en un marco
// que se carga de nuevo en cada prueba y las pruebas van fuera, así que pueden
// recargarla y seguir.
(() => {
  const report = window.__nova = { done: false, errors: [], warnings: [], tests: [] };
  const STEP = 5000;
  let frame;
  let answers;
  const app = () => frame.contentWindow;
  const show = (value) => {
    try { return typeof value === "string" ? JSON.stringify(value) : JSON.stringify(value) ?? String(value); } catch { return String(value); }
  };
  window.__novaError = (text) => {
    if (report.errors.length < 12 && !report.errors.includes(text)) report.errors.push(text);
  };
  window.__novaAnswer = (kind) => answers[kind];
  const pause = (ms) => new Promise((done) => setTimeout(done, ms));

  const load = (width = 1100) => new Promise((done, fail) => {
    frame?.remove();
    frame = document.createElement("iframe");
    frame.style.cssText = `border:0;width:${width}px;height:800px`;
    const timer = setTimeout(() => fail(new Error("La página no termina de cargar.")), STEP);
    frame.onload = () => { clearTimeout(timer); setTimeout(done, 60); };
    frame.src = "app/index.html";
    document.body.append(frame);
  });
  const clean = () => { answers = { confirm: true, prompt: "" }; localStorage.clear(); sessionStorage.clear(); };

  // Lo que más confunde a quien escribe la prueba: un id que la página no tiene.
  let strange;
  const look = (selector, all = false) => {
    const page = app().document;
    try {
      const found = all ? page.querySelectorAll(selector) : page.querySelector(selector);
      for (const [, id] of selector.matchAll(/#([\p{L}\p{N}_-]+)/gu)) if (!page.getElementById(id)) strange.add(id);
      return found;
    } catch {
      throw new Error(`«${selector}» no es un selector de CSS. El primero de una lista es «#lista li:nth-child(1)».`);
    }
  };
  const hint = () => {
    if (!strange.size) return "";
    const ids = [...app().document.querySelectorAll("[id]")].slice(0, 25).map((item) => `#${item.id}`).join(", ");
    return `. En la página no hay ${[...strange].map((id) => `#${id}`).join(" ni ")}. Los id que hay son: ${ids || "ninguno"}`;
  };

  const find = (target) => {
    if (typeof target !== "string") {
      if (!target) throw new Error("El elemento no existe.");
      return target;
    }
    const found = look(target);
    if (!found) throw new Error(`No hay ningún elemento «${target}» en la página.`);
    return found;
  };
  const usable = (target) => {
    const found = find(target);
    const name = typeof target === "string" ? target : found.outerHTML?.slice(0, 80);
    if (!found.getClientRects().length) throw new Error(`«${name}» existe, pero no está a la vista.`);
    if (found.disabled) throw new Error(`«${name}» está desactivado.`);
    return found;
  };
  const settle = () => pause(30);

  const helpers = {
    click: async (target) => { const found = usable(target); found.focus?.(); found.click(); await settle(); },
    type: async (target, text) => {
      const found = usable(target);
      found.focus();
      const kind = found.tagName === "TEXTAREA" ? "HTMLTextAreaElement" : found.tagName === "SELECT" ? "HTMLSelectElement" : "HTMLInputElement";
      if ("value" in found) Object.getOwnPropertyDescriptor(app()[kind].prototype, "value").set.call(found, String(text));
      else found.textContent = String(text);
      found.dispatchEvent(new (app().Event)("input", { bubbles: true }));
      found.dispatchEvent(new (app().Event)("change", { bubbles: true }));
      await settle();
    },
    press: async (target, key) => {
      const given = key === undefined ? [app().document.activeElement ?? app().document.body, target] : [usable(target), key];
      const event = (name) => new (app().KeyboardEvent)(name, { key: given[1], code: given[1].length === 1 ? `Key${given[1].toUpperCase()}` : given[1], bubbles: true, cancelable: true });
      const goes = given[0].dispatchEvent(event("keydown"));
      if (goes && given[1] === "Enter" && given[0].tagName === "INPUT") given[0].form?.requestSubmit();
      given[0].dispatchEvent(event("keyup"));
      await settle();
    },
    // Con un selector que cumplen varios, el texto de todos.
    text: (target) => {
      const first = find(target);
      const all = typeof target === "string" ? [...look(target, true)] : [first];
      return all.map((found) => (found.innerText ?? found.textContent ?? "").trim()).join("\n");
    },
    count: (selector) => look(selector, true).length,
    visible: (selector) => { const found = look(selector); return !!found && found.getClientRects().length > 0; },
    wait: pause,
    reload: () => load(),
    answer: (kind, value) => { answers[kind] = value; },
    assert: (value, message) => { if (!value) throw new Error(message ?? "La comprobación no se cumple."); },
  };
  const same = (a, b) => a === b || Object.is(a, b) || show(a) === show(b) && typeof a === typeof b;
  helpers.expect = (value) => {
    const make = (not) => {
      const check = (name, passes, wanted) => {
        if (passes === not) {
          const said = [not && "que no fuera", name, wanted !== undefined && show(wanted)].filter(Boolean).join(" ");
          throw new Error(`Se esperaba ${said}, y es ${show(value)}`);
        }
      };
      const size = () => value?.length ?? value?.size;
      return {
        toBe: (x) => check("", value === x || Object.is(value, x), x),
        toEqual: (x) => check("", same(value, x), x),
        toStrictEqual: (x) => check("", same(value, x), x),
        toContain: (x) => check("algo con", typeof value === "string" ? value.includes(x) : Array.from(value ?? []).some((y) => same(x, y)), x),
        toMatch: (x) => check("algo como", x instanceof RegExp || Object.prototype.toString.call(x) === "[object RegExp]" ? x.test(value) : String(value).includes(x), String(x)),
        toBeTruthy: () => check("cierto", !!value),
        toBeFalsy: () => check("falso", !value),
        toBeNull: () => check("null", value === null),
        toBeUndefined: () => check("undefined", value === undefined),
        toBeDefined: () => check("algo definido", value !== undefined),
        toBeGreaterThan: (x) => check("mayor que", value > x, x),
        toBeGreaterThanOrEqual: (x) => check("al menos", value >= x, x),
        toBeLessThan: (x) => check("menor que", value < x, x),
        toBeLessThanOrEqual: (x) => check("como mucho", value <= x, x),
        toBeCloseTo: (x, digits = 2) => check("cerca de", Math.abs(value - x) < 10 ** -digits / 2, x),
        toHaveLength: (x) => check("de tamaño", size() === x, x),
      };
    };
    return Object.assign(make(false), { not: make(true) });
  };

  // Lo declarado con `let` y `const` no cuelga de la ventana, pero existe.
  const declared = (key) => {
    if (typeof key !== "string" || !/^[\p{L}_$][\p{L}\p{N}_$]*$/u.test(key)) return false;
    try { return app().eval(`typeof ${key}`) !== "undefined"; } catch { return false; }
  };

  const register = () => {
    const tests = [];
    const test = (name, run) => {
      if (typeof run === "function") tests.push({ name: String(name), run });
      // Nombrarla otra vez para «lanzarla» no hace falta ni estorba.
      else if (!tests.some((known) => known.name === String(name))) {
        tests.push({ name: String(name), run: () => { throw new Error("La prueba no tiene código: test(\"nombre\", async () => { … })."); } });
      }
    };
    const scope = new Proxy({ ...helpers, test, it: test, describe: (_, run) => run() }, {
      has: (own, key) => key !== Symbol.unscopables && (key in own || key === "window" || key === "document" || key in app() || declared(key)),
      get: (own, key) => {
        if (key === Symbol.unscopables) return undefined;
        if (key in own) return own[key];
        const inside = app();
        if (key === "window" || key === "globalThis" || key === "self") return inside;
        if (!(key in inside)) return declared(key) ? inside.eval(key) : undefined;
        const value = inside[key];
        // `setTimeout` y compañía necesitan su propia ventana.
        return typeof value === "function" && !value.prototype ? value.bind(inside) : value;
      },
      set: (own, key, value) => {
        const inside = app();
        if (key in inside || !declared(key)) inside[key] = value;
        else inside.eval(`(value) => { ${key} = value; }`)(value);
        return true;
      },
    });
    const run = new Function("__scope", `with (__scope) {\n${window.__novaTests}\n}`);
    try { run(scope); } catch (error) {
      // Lo que falla detrás de la última prueba, como un bucle para lanzarlas, da igual.
      const written = window.__novaTests.match(/^[ \t]*(?:test|it)\([^\n]*(?:=>|function)/gm)?.length ?? 0;
      if (!tests.length || tests.length < written) throw error;
    }
    return tests;
  };

  const limited = (work) => Promise.race([work, pause(STEP).then(() => { throw new Error("La prueba no termina en 5 segundos."); })]);

  (async () => {
    clean();
    await load(390);
    await pause(200);
    const page = app().document;
    const drawn = page.body && (page.body.innerText.trim() || page.querySelector("canvas,svg,img,input,button,video"));
    if (!drawn) window.__novaError("La página se ve vacía.");
    const root = page.documentElement;
    if (root.scrollWidth > app().innerWidth + 2) {
      const wide = [...page.body.querySelectorAll("*")].find((item) => item.getBoundingClientRect().right > app().innerWidth + 2);
      report.warnings.push(`En un iPhone se sale por la derecha${wide ? `: ${wide.outerHTML.slice(0, 80)}` : "."}`);
    }
    if (window.__novaTests === null) return;
    await load();
    let tests;
    try { tests = register(); } catch (error) {
      window.__novaError(`pruebas.js no se puede leer: ${error}`);
      return;
    }
    if (!tests.length) window.__novaError("pruebas.js no contiene ninguna prueba: usa test(\"nombre\", async () => { … }).");
    for (const { name, run } of tests) {
      const before = report.errors.length;
      const result = { name, error: null };
      strange = new Set();
      try {
        clean();
        await load();
        await limited(Promise.resolve().then(run));
        await pause(20);
        const blank = [...app().document.querySelectorAll("button")].find((item) => item.getClientRects().length && !item.innerText.trim()
          && !item.querySelector("img,svg,canvas") && app().getComputedStyle(item).backgroundImage === "none"
          && ["::before", "::after"].every((part) => ["none", "normal"].includes(app().getComputedStyle(item, part).content)));
        const said = blank && `Hay un botón sin texto ni icono, que se ve vacío: ${blank.outerHTML.slice(0, 120)}`;
        if (said && !report.warnings.some((known) => known.startsWith("Hay un botón sin texto"))) report.warnings.push(said);
        if (report.errors.length > before) result.error = `La página da un error durante la prueba: ${report.errors[before]}`;
      } catch (error) {
        const more = hint();
        const said = error?.message ?? String(error);
        result.error = more ? said.replace(/\.$/, "") + more : said;
      }
      report.tests.push(result);
    }
  })().catch((error) => window.__novaError(error?.message ?? String(error))).finally(() => { report.done = true; });
})();

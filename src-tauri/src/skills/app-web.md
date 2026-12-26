---
name: app-web
description: App o página web con HTML, CSS y JavaScript, sin instalar nada. Lo mejor para casi todo lo que se ve en pantalla, también en el iPhone.
---
Archivos, todos en la carpeta de la app: `index.html`, `app.js` y `pruebas.js`. El CSS y el JavaScript van en sus archivos, nunca dentro de `index.html`. Con más de 250 líneas, parte `app.js` en varios archivos.

Reglas:
- Tiene que abrirse con doble clic y sin internet. Nada de CDN, bibliotecas ni letras de fuera.
- Carga los programas al final de `<body>` con `<script src="app.js"></script>`. No uses `type="module"`, `import` ni `export`: al abrir el archivo no funcionan. Los archivos comparten las funciones globales y se cargan en orden.
- `<html lang="es">`, `<meta charset="utf-8">` y `<meta name="viewport" content="width=device-width, initial-scale=1">`.
- Guarda los datos en `localStorage` como JSON cada vez que cambien y léelos al empezar, contando con que puede no haber nada.
- Un solo sitio con los datos y una función `pintar()` que dibuja la pantalla a partir de ellos. Cada acción cambia los datos, guarda y llama a `pintar()`.
- El texto del usuario se escribe con `textContent`, nunca con `innerHTML`.
- Los formularios usan `submit` con `event.preventDefault()`. No aceptes textos vacíos.
- Da un `id` a cada botón, campo y lista importantes. Los botones con solo un icono llevan `aria-label`.
- Lo que se repite en cada elemento de una lista (texto, botón de borrar) lleva `class`, nunca `id`, y sus eventos se ponen al crearlo en `pintar()`.
- El aviso de lista vacía va fuera de la lista, con su propio `id`: así contar los elementos es fiable.
- Un estado, como «hecha», es una clase del elemento. Las pruebas miran la clase con `count("#lista li.hecha")`, no el texto.
- El estilo ya está hecho en `base.css`, que está en la carpeta: cárgalo con `<link rel="stylesheet" href="base.css">` y no lo escribas otra vez. Da forma a `header`, `main`, `form`, `input`, `button`, `ul`, `li` y `table`. En una lista, el texto va en un `<span>` y ocupa lo que queda. Clases listas: `.hecha` en un `li` lo tacha, `button.suave`, `button.peligro` para borrar, `.fila`, `.tarjeta`, `.aviso` para la lista vacía, `.error` y `.oculto`.
- Crea `estilo.css`, corto y cargado después, solo si la app necesita algo más o el usuario pide otro aspecto. Colores de `base.css`: `--fondo`, `--tarjeta`, `--texto`, `--suave`, `--borde`, `--acento` y `--peligro`. Todo tiene que caber en 390 px de ancho.

`pruebas.js` no se carga en `index.html`. Nova lo ejecuta aparte: abre la página de nuevo y sin datos en cada prueba, y la usa como una persona. Solo puedes usar esto, que ya existe (no lo definas tú):
- `test("nombre", async () => { … })`
- `await click("#id")`, `await type("#campo", "texto")`, `await press("#campo", "Enter")`, `await wait(100)`
- `text("#id")`, `count(".clase")`, `visible("#id")` y `document.querySelector(…)`
- `await reload()` recarga la página con sus datos guardados. `answer("prompt", "texto")` y `answer("confirm", false)` deciden qué se contesta.
- `expect(valor)` con `.toBe`, `.toEqual`, `.toContain`, `.toBeGreaterThan` y `.not`.

Una prueba corta por cada cosa que puede hacer el usuario, seis como mucho. No mires colores ni estilos. El texto de un `li` incluye el de sus botones: compáralo con `toContain`.

Usa los `id` y las clases que hay de verdad en tu página. Lo de dentro de una lista se busca por su clase. No hace falta lanzar las pruebas: Nova las ejecuta todas.

Ejemplo de `pruebas.js` entero, para una página con `#texto`, `#guardar` y `#lista`:
```js
test("una nota nueva sigue ahí al recargar", async () => {
  await type("#texto", "Comprar pan");
  await click("#guardar");
  expect(count("#lista li")).toBe(1);
  await reload();
  expect(text("#lista")).toContain("Comprar pan");
});

test("se borra una nota", async () => {
  await type("#texto", "Comprar pan");
  await click("#guardar");
  await click("#lista li .borrar");
  expect(count("#lista li")).toBe(0);
});
```

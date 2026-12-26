---
name: app-web
description: App o página web con HTML, CSS y JavaScript, sin instalar nada. Lo mejor para casi todo lo que se ve en pantalla, también en el iPhone.
---
Archivos, todos en la carpeta de la app: `index.html`, `estilo.css`, `app.js` y `pruebas.js`. El CSS y el JavaScript van en sus archivos, nunca dentro de `index.html`. Un estilo sencillo de unas 80 líneas basta. Con más de 250 líneas, parte `app.js` en varios archivos.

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
- Diseño cuidado: colores en variables de `:root`, espacios regulares, letra del sistema, botones de 44 px de alto, y que quepa en 390 px de ancho. Di algo útil cuando la lista está vacía.

`pruebas.js` no se carga en `index.html`. Nova lo ejecuta aparte: abre la página de nuevo y sin datos en cada prueba, y la usa como una persona. Solo puedes usar esto, que ya existe (no lo definas tú):
- `test("nombre", async () => { … })`
- `await click("#id")`, `await type("#campo", "texto")`, `await press("#campo", "Enter")`, `await wait(100)`
- `text("#id")`, `count(".clase")`, `visible("#id")` y `document.querySelector(…)`
- `await reload()` recarga la página con sus datos guardados. `answer("prompt", "texto")` y `answer("confirm", false)` deciden qué se contesta.
- `expect(valor)` con `.toBe`, `.toEqual`, `.toContain`, `.toBeGreaterThan` y `.not`.

Ejemplo:
```js
test("una nota nueva sigue ahí al recargar", async () => {
  await type("#texto", "Comprar pan");
  await click("#guardar");
  expect(count("#lista li")).toBe(1);
  await reload();
  expect(text("#lista")).toContain("Comprar pan");
});
```

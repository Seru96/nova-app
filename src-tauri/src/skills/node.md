---
name: node
description: Servidor, API u orden de terminal con Node.js. Solo si hace falta un servidor. Una app que se usa en pantalla va mejor con app-web.
---
Archivos: `package.json`, `index.js` para empezar, módulos en `src/` y pruebas en `test/*.test.js`.

- `package.json` lleva `"type": "module"` y `"scripts": { "start": "node index.js", "test": "node --test" }`.
- Usa lo que trae Node: `node:http`, `node:fs/promises`, `node:path`, `node:test`, `node:assert/strict`. Evita las dependencias. Si una es imprescindible, ponla en `package.json`.
- Separa `crearServidor()`, que devuelve el servidor sin arrancarlo, de `index.js`, que llama a `listen`. Las pruebas usan `listen(0)` y lo cierran al acabar.
- Escucha en `127.0.0.1`, salvo que el usuario pida otra cosa. El puerto sale de `process.env.PORT` o es el 3000.
- Comprueba lo que llega de fuera y contesta 400 con un mensaje si está mal. Nunca uses una ruta recibida para leer archivos sin comprobar que no sale de su carpeta.
- No ejecutes `npm start` para probar: no termina. Se comprueba con `npm test`.
- Escribe un `LEEME.md` corto con cómo se arranca.

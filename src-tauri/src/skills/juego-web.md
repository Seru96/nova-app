---
name: juego-web
description: Juego para el navegador con canvas o con elementos de la página, con teclado y pantalla táctil. Úsala junto con app-web.
---
- Separa la lógica del dibujo. `actualizar(segundos)` cambia el estado sin tocar la pantalla y `dibujar()` lo pinta. Así las pruebas pueden comprobar la lógica.
- Guarda todo el estado en una variable `var juego = { … }`, con `var`, para que las pruebas puedan leer `juego.puntos`. Una función `nuevaPartida()` lo deja como al empezar.
- El bucle usa `requestAnimationFrame` y el tiempo transcurrido, con un máximo de 0,05 s por paso. No supongas 60 imágenes por segundo.
- Teclado con `keydown` y `keyup`, y también botones o gestos táctiles. Usa `event.preventDefault()` con las flechas y el espacio.
- El canvas se adapta al ancho de la pantalla: tamaño interno fijo y `max-width: 100%` en el CSS.
- Tiene pantalla de inicio, puntuación, final de partida y botón para volver a jugar. Guarda el récord en `localStorage`.
- Prueba en `pruebas.js` la puntuación, el choque, el final de la partida y volver a empezar, llamando a `actualizar()` con el estado preparado en vez de esperar.

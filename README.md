<img src="public/nova.svg" alt="" width="96" />

# Nova

Agentes autónomos que viven en tu ordenador y te acompañan en el iPhone y el iPad.

- **Nodo Cerebro (Windows y macOS):** modelo local integrado con llama.cpp,
  agente recursivo, control de pantalla, vigilancia de Gmail y Outlook, y
  servidor privado para tus otros dispositivos.
- **Cliente (iOS y iPadOS):** la misma interfaz, conectada por Tailscale. Sin
  conexión, o si lo prefieres, contesta el modelo de Apple Intelligence que ya
  trae el dispositivo, un modelo GGUF tuyo guardado en él o uno de la nube.

Hecha con Tauri 2, Rust, React y Tailwind. Sin Python ni servicios externos obligatorios.

## Modelos de la nube en el iPhone y el iPad

En **Ajustes → Modelos de la nube**, configura y elige quién contesta.
Con internet puedes chatear aunque el ordenador esté apagado. El proveedor
recibe la conversación sin adjuntos. Las claves se guardan en el llavero.

| Motor | Cómo se conecta | Quién paga |
|---|---|---|
| `chatgpt` | Continuar con ChatGPT | Tu plan de ChatGPT |
| `openai` | Clave de la API | Saldo de la API |
| `claude` | Clave de la API | Saldo de la API |
| `gemini` | Clave de la API | API de Google |

## Tus modelos dentro del iPhone y el iPad

En **Ajustes → Modelos en este iPhone** elige un archivo GGUF o una carpeta de la
app Archivos. Nova dice cuáles caben en la memoria y los ejecuta dentro del
dispositivo, sin internet y sin el ordenador. No los copia ni los borra. También
sugiere modelos ligeros, y busca y descarga otros con un filtro por tamaño. Solo
admite texto y se para al salir de la app. Más en [XCODE_IOS.md](XCODE_IOS.md).

## Instalar

Los instaladores están en **Releases**:

| Sistema | Archivo | La primera vez |
|---|---|---|
| Windows 10/11 x64 | `.exe` o `.msi` | No está firmado: en SmartScreen pulsa **Más información → Ejecutar de todas formas**. |
| macOS 13+, Apple Silicon | `.dmg` | No está notarizado: **Ajustes del Sistema → Privacidad y seguridad → Abrir igualmente**. |
| iPhone y iPad, iOS 15+ | Con Xcode | [XCODE_IOS.md](XCODE_IOS.md) |

En Windows, la aceleración por GPU usa Vulkan y necesita el controlador normal
de NVIDIA, AMD o Intel.

## Primeros pasos

1. Abre Nova en el ordenador y elige **Este ordenador**.
2. En **Ajustes → Modelo**, instala un modelo local o añade una clave de Claude, OpenAI o Gemini.
3. Para usarla en el móvil, pulsa **Mostrar código QR** en **Ajustes → Este dispositivo** del ordenador y escanéalo con Nova en el iPhone o el iPad.

Para añadir un segundo equipo, pulsa el nombre del actual al pie del menú y escanea el código QR del segundo ordenador.
También puedes copiar a mano la dirección y el token, desde **Ajustes → Este dispositivo**. En el mismo menú puedes cambiar de equipo, incluso si el actual está apagado.

### Proyectos
Cada proyecto tiene un chat general, donde pides las cosas. Nova reparte lo que haga falta en hilos y, cuando acaban, responde en ese chat con el resultado. Los hilos comparten la meta, las instrucciones, los apuntes y los archivos.
En el panel del proyecto, «Modelos» deja elegir uno para el coordinador (planifica, reparte y repasa) y otro para los agentes. Si los dos están en el ordenador, se cargan por turnos.

Los proyectos se guardan en el ordenador y requieren conexión con él desde el iPhone o el iPad. Encontrarás el Centro Proactivo en Ajustes.

### Aplicaciones desde cero (en pruebas)
Todavía falla a menudo con modelos pequeños: puede dejar la app a medias. Entonces entrega la última copia que se abre y dice qué falta.

Pide «hazme una app de…» en un proyecto. Fuera de ellos, Nova hace una página de una vez, como siempre. En el proyecto prepara un plan de tareas pequeñas y, en cada una, escribe el código, lo prueba, corrige lo que falla y guarda una copia. Lo que no sale se deshace. Las páginas web se prueban en una ventana oculta, sin instalar nada. Lo que Nova tiene que recordar está en la carpeta `memoria/` de la app, en texto.

Después puedes pedir cambios en el mismo chat, decir «sigue» si quedó algo pendiente o volver a una versión anterior. Con un modelo pequeño tarda bastante.

### Skills
Son guías que Nova lee cuando le hacen falta. Trae las suyas para apps, y en Ajustes → Skills puedes escribir las tuyas. Usan el formato `SKILL.md`, igual que otros agentes, dentro de la carpeta `skills` de los datos de Nova.

### Apariencia

En **Ajustes → Apariencia** eliges **Sistema**, **Claro** u **Oscuro**. Cada
dispositivo recuerda el suyo.

### Modelo

**Tus modelos** usa los que ya tienes en el ordenador, sin internet. Elige su
carpeta en **Ajustes → Modelo** y los GGUF que haya en ella, o en sus
subcarpetas, salen en el selector del chat. Nova reúne los divididos en partes
(`-00001-of-…`), usa el `mmproj` que tengan al lado y explica por qué no puede
usar alguno. También puedes añadir un archivo suelto. Nova solo los lee: no los
copia, los cambia ni los borra.

**Buscar más modelos** consulta Hugging Face en directo y enseña solo los modelos
GGUF que entiende el llama.cpp de Nova y que caben en el equipo. En cada uno
recomienda una versión según la gráfica, la RAM y el disco.

| Política | Qué sale de tu equipo |
|---|---|
| Local | Nada. |
| Híbrida | Lo complejo del chat y los agentes, al proveedor que elijas. |
| Nube | El chat y los agentes. |

Se pueden adjuntar hasta 6 imágenes o archivos por mensaje: con el botón,
pegándolos o arrastrándolos; en el iPhone y el iPad, también con la cámara.
Nova lee PDF, Word (`.docx`), Excel (`.xlsx`), CSV, texto y código, hasta 20 MB
en total. Los archivos que no caben enteros en el modelo los lee por partes,
trabajando como agente. Para las imágenes, un modelo local necesita su archivo `mmproj` (**Ajustes → Modelo**). En modo híbrido, si el local
no entiende imágenes, van a la API junto con esa conversación.

El correo se analiza siempre con el modelo local, salvo que actives lo contrario.

Con Claude se usa `claude-opus-5-6`, que exige retención de datos de 30 días en
tu organización. Si sus filtros rechazan una petición, la API la reintenta con
otro modelo de Claude.

### Gmail

1. En [Google Cloud Console](https://console.cloud.google.com/) crea un proyecto y activa **Gmail API**.
2. En **Google Auth Platform**, configura la app como externa y añádete como usuario de prueba.
3. Crea un cliente OAuth de tipo **Aplicación de escritorio**.
4. Copia el ID y el secreto en **Ajustes → Correo**, guarda y pulsa **Conectar Gmail**.

Mientras la app de Google esté «en prueba», el permiso caduca a los 7 días.
Publícala en **Audience** para evitarlo; para uso personal no hace falta
verificarla, aunque Google mostrará un aviso.

### Outlook

1. En [Microsoft Entra](https://entra.microsoft.com/) registra una aplicación que
   admita cuentas personales y de organización.
2. Añade la plataforma **Aplicaciones móviles y de escritorio** con la URI `http://localhost`.
3. En permisos delegados de Microsoft Graph añade `Mail.ReadWrite`, `Mail.Send`,
   `User.Read` y `offline_access`.
4. Copia el ID de aplicación en **Ajustes → Correo**, guarda y pulsa **Conectar Outlook**.

### Avisos en el móvil

- **Telegram:** crea un bot con [@BotFather](https://t.me/BotFather), pega su token y pulsa **Vincular**.
  Desde el chat puedes aprobar, guardar o descartar cada respuesta. Los
  mensajes de los bots no van cifrados de extremo a extremo.
- **ntfy:** los avisos solo llevan un texto genérico y un enlace que abre Nova.

### Lo que puede hacer el agente

Nova decide sola cuándo responder y cuándo actuar como agente. Si eliges rutas
de archivos o carpetas, pasa directamente al agente. Para cambiar de modelo,
pulsa su nombre junto al cuadro de texto del chat.

- **Abrir aplicaciones, páginas y búsquedas:** «Abre Safari y busca un Mac mini».
  Si el archivo puede ejecutar algo, pregunta antes.
- **Enseñar imágenes** de una dirección, de tu equipo o buscadas en
  [Wikimedia Commons](https://commons.wikimedia.org/), que solo tiene fotos libres.
  Se guardan reducidas con la conversación.
- **Trabajar con tus archivos:** usa los botones de archivo y carpeta del chat o
  escribe la ruta. Lee texto, PDF, Word (`.docx`) y Excel (`.xlsx`).
- **Crear documentos:** «Hazme un presupuesto en Excel y una carta en PDF». Escribe
  Word, Excel y PDF sin tener Office, y modifica los Word y Excel que ya tienes sin
  perder su formato. Los nuevos no se preguntan dentro de la carpeta de trabajo;
  cambiar o sustituir uno tuyo, sí. Se ven en el chat y desde ahí se abren o se
  descargan, también en el iPhone y el iPad (**Archivos → Nova**).
- **Carpetas fijas:** añádelas en **Ajustes → Agente → Tus carpetas**. Nova pide
  permiso para cambiar algo, salvo que lo actives en esa carpeta. Aun así pregunta por
  los archivos ocultos, las claves y, si ha leído internet o correo, por los que ya existen.

También puedes pedir un Word, un Excel o un PDF: Nova crea el archivo con lo que
escribe el modelo, aunque sea uno pequeño que no sepa usar herramientas.
Cualquier otro documento del chat se guarda en esos formatos con el botón de guardar.

### Control de pantalla

Viene en **Simulación**: decide y señala, pero no toca nada. **Control real** usa
el ratón y el teclado.

- `Esc` dos veces seguidas lo detiene desde cualquier aplicación.
- El ratón de Nova se ve como una flecha con resplandor azul que va hasta cada sitio
  y marca dónde pulsa. Se quita en Ajustes y no sale en las capturas del modelo.
- Antes de comprar, enviar o borrar se para y te pregunta.
- En macOS hay que autorizar **Grabación de pantalla** y **Accesibilidad**
  (en algunas versiones, **Control de dispositivos y acceso a datos**).
- macOS liga esos permisos a la firma de la app. Sin firma de desarrollador, cada
  compilación cuenta como una app distinta y hay que quitarla de la lista y
  volver a añadirla. Para conservarlos, compila siempre con el mismo certificado
  en `APPLE_SIGNING_IDENTITY` y ten una sola copia de Nova instalada.
- En Windows no puede manejar ventanas abiertas como administrador.

El botón **Usar la pantalla**, junto al de adjuntar, hace el mensaje siguiente en la
pantalla. `Ctrl+Mayús+Espacio` (`⌃⇧Espacio` en Mac) abre Nova con él encendido desde
cualquier programa. Si el modelo no ve imágenes, Nova le lee los botones y textos; en
algunos programas no se puede.

En el Mac, si delante hay una web en Safari, Chrome u otro navegador basado en Chromium,
Nova lee la página entera por Accesibilidad, numera lo que se puede usar y lleva el ratón
hasta lo que elige, desplazando la página si hace falta. En una página de pago pregunta
antes de cada botón, y nunca escribe contraseñas ni tarjetas. También vale pedirlo en el
chat, sin el botón: Nova se aparta mientras trabaja. En **Simulación** pregunta si puede
actuar de verdad solo en ese encargo. En Windows aún usa solo lo que se ve en pantalla.

La pantalla se envía al modelo activo. Si es de la nube, Nova te pide permiso la primera
vez, y puedes retirarlo en Ajustes.

## Crear imágenes

Pídele a Nova «hazme una imagen de un búho en la nieve». Con el ordenador conectado la crea él. Sin él,
el iPhone y el iPad la crean solos si descargas su modelo en **Ajustes › Crear imágenes** (Bonsai Image 4B, 4,3 GB).
En **Ajustes › Imágenes** puedes instalar FLUX.2 klein 4B (5,3 GB, Windows x64 o Mac con Apple Silicon y macOS 26 o posterior)
o guardar una clave de OpenAI o Gemini. Automático prefiere el motor instalado. La nube puede cobrarte
por imagen y Nova te pide permiso de serie. «Nada sale del equipo» bloquea la nube.
El original queda en la subcarpeta `Imágenes/` de tu carpeta de trabajo.

## Seguridad

- Tokens y claves se guardan en el llavero del sistema.
- El servidor solo escucha en este equipo y en Tailscale. La red local es
  opcional y ahí el tráfico viaja sin cifrar.
- Lo que Nova lee en correos, páginas y pantallas se trata como datos. Después
  de leerlos, las acciones con efectos necesitan tu aprobación.
- Enviar un correo siempre necesita tu aprobación.

### Modo automático

Se activa en **Ajustes → Agente** y viene apagado. Con él, el agente no pregunta
en lo cotidiano: comandos habituales dentro de la carpeta de trabajo, compilar y
probar un proyecto, o crear documentos nuevos en tus carpetas.

Sigue preguntando siempre antes de:

- borrar, o modificar archivos que ya existen fuera de la carpeta de trabajo;
- pagar, enviar correos o publicar;
- instalar programas, cambiar el sistema o usar privilegios;
- leer claves o tocar los ajustes de Nova;
- abrir una web nueva después de leer datos tuyos;
- ejecutar código escrito después de leer un correo, una web o la pantalla;
- usar un servidor MCP que no hayas marcado como de confianza.

Estos límites son reglas fijas (`autonomy.rs`, `tools.rs` y `computer/safety.rs`):
no los decide el modelo, así que un correo malicioso no puede convencerlo de
saltárselos. Reconocen los comandos por su forma, así que reducen el riesgo pero
no lo eliminan. Si no respondes en 15 minutos, la acción no se hace y el agente
sigue con lo demás. En la pantalla, `Esc` dos veces lo para todo.

El agente ejecuta órdenes con los permisos de tu usuario: no hay un entorno
aislado. Lee lo que apruebas.

## Desarrollo

### Requisitos

- [Node.js](https://nodejs.org/) 22 o posterior, [Rust](https://rustup.rs/) estable, Git, [GitHub CLI](https://cli.github.com/), CMake y LLVM (libclang).
- **Windows:** Visual Studio Build Tools con «Desarrollo para el escritorio con C++».
  Para la GPU, el [SDK de Vulkan](https://vulkan.lunarg.com/).
- **macOS:** Xcode y sus herramientas de línea de comandos.

```bash
npm ci
npm run tauri dev                              # desarrollo
npm run tauri build                            # instalador local
npm run tauri build -- --features gpu-vulkan   # Windows, con GPU
npm run tauri build -- --features gpu-cuda     # NVIDIA, con el CUDA Toolkit
npm run tauri dev -- --no-default-features     # sin modelo local: compila mucho antes

npm test
cd src-tauri && cargo test
```

### Saber qué compilación es

Ajustes muestra la versión y el commit, como `Nova 0.2.11 (fab77ff)`. Un `+` detrás
indica que había cambios sin guardar en Git. Al compilar sin la carpeta `.git`, pásalo así:

```bash
NOVA_COMMIT=fab77ff npm run tauri build
```

### Publicar una versión

Cambia `version` en `package.json` y sube la etiqueta correspondiente:

```bash
git tag v0.2.11
git push origin v0.2.11
```

GitHub Actions compila Windows y macOS a la vez, comprueba el cliente de iOS y
publica la versión si todo termina bien. En un repositorio privado, los minutos
de macOS cuentan ×10 y los de Windows ×2.

### Estructura

| Archivo de `src-tauri/src` | Función |
|---|---|
| `protocol.rs` | Mensajes entre el Nodo Cerebro y los clientes |
| `client.rs` | Cliente remoto, compartido con iOS |
| `model_engine.rs`, `local_engine.rs`, `cloud_engines.rs` | Motor local y en la nube |
| `device_chat.rs`, `device_cloud.rs`, `device_local.rs`, `device_llama.rs`, `device_images.rs` | Chat propio del iPhone y el iPad: Apple, nube, modelos GGUF e imágenes |
| `agent_loop.rs`, `tools.rs`, `mcp.rs` | Agente recursivo, herramientas y MCP |
| `autonomy.rs` | Límites del modo automático |
| `office/`, `documents.rs`, `requested_files.rs`, `tools/office_files.rs` | Leer, crear y modificar Word, Excel y PDF |
| `computer/` | Captura, ratón, teclado y seguridad del control de pantalla |
| `proactive_watcher.rs`, `email/`, `oauth.rs` | Vigilancia del correo |
| `mobile_bridge.rs`, `telegram.rs` | Avisos |
| `server.rs` | API REST, WebSocket y SSE |

La interfaz está en `src/`.

## Créditos

El control de pantalla toma ideas de
[walidboulanouar/freefall](https://github.com/walidboulanouar/freefall) y
[colonelpanic8/freefall](https://github.com/colonelpanic8/freefall), ambos con
licencia MIT. La inferencia local usa [llama.cpp](https://github.com/ggml-org/llama.cpp), también MIT. Las imágenes usan
[stable-diffusion.cpp](https://github.com/leejet/stable-diffusion.cpp), MIT; en iOS va dentro de la app (`src-tauri/device-images`), con su
propio ggml oculto para que no choque con el de llama.cpp.

Los PDF llevan dentro las letras Carlito, Liberation Mono y DejaVu Sans; sus
licencias están en `src-tauri/fonts/LICENSES.txt`.

## Créditos del control de pantalla

Nova toma ideas de Freefall (MIT) para las capturas y las decisiones de seguridad. Adapta código de [DeskDive](https://github.com/lymvista/DeskDive/tree/2320d68f77058261735b6211170a01c660d8c362) para leer controles y recuperar la ventana activa ([licencia MIT](src-tauri/licencias/DeskDive-MIT.txt)).

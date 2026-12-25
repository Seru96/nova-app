# Nova en iPhone y iPad con Xcode

En iOS, Nova es un cliente ligero: se conecta por Tailscale al ordenador donde
vive tu Nodo Cerebro. El correo, los agentes y el control de pantalla se quedan
en el ordenador. Sin él, el iPhone y el iPad pueden chatear con el modelo de
Apple, con uno de la nube o con un modelo GGUF tuyo guardado en el dispositivo.

## Qué necesitas

- Un Mac con macOS y Xcode actuales. Abre Xcode una vez y acepta su licencia.
- Un Apple ID. Uno gratuito sirve para tus propios dispositivos, pero la app
  caduca a los 7 días y hay que volver a instalarla. Con el Apple Developer
  Program dura un año y puedes usar TestFlight.
- [Tailscale](https://tailscale.com/download) en el iPhone y en el ordenador, con la misma cuenta.

```bash
xcode-select --install
sudo xcode-select -s /Applications/Xcode.app/Contents/Developer
xcodebuild -runFirstLaunch
brew install cocoapods node rustup
rustup default stable
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
rustup component add llvm-tools
brew install cmake
cargo install tauri-cli --version "^2" --locked
```

## Compilar

```bash
git clone https://github.com/Seru96/nova-app.git
cd nova-app
npm ci
cargo tauri ios init
npm run ios:icons
npm run ios:memory   # opcional: ver «Más memoria para tus modelos»
export IPHONEOS_DEPLOYMENT_TARGET=15.0
cargo tauri ios open
```

`ios init` crea el proyecto en `src-tauri/gen/apple`. Esa carpeta no está en Git:
se puede borrar y volver a crear cuando quieras. `ios init` pone el logotipo de
Tauri, así que después de cada uno ejecuta `npm run ios:icons` para poner el icono de Nova.

`ios open` abre Xcode y **se queda en marcha en la terminal**. No la cierres
mientras compilas: Xcode le pide a ese proceso la parte escrita en Rust.

En Xcode:

1. Selecciona `nova_iOS` en el panel izquierdo y abre **Signing & Capabilities**.
2. Marca **Automatically manage signing** y elige tu equipo en **Team**.
3. Si Xcode dice que `com.nova.brain` no está disponible, cambia `identifier` en
   `src-tauri/tauri.conf.json` por uno tuyo, borra `src-tauri/gen/apple` y repite
   `cargo tauri ios init` y `npm run ios:icons`.
4. Conecta el iPhone, elígelo arriba como destino y pulsa **Run**.
5. La primera vez, en el iPhone: **Ajustes → Privacidad y seguridad → Modo de
   desarrollador**, y reinicia. Con un Apple ID gratuito, además, confía en tu
   perfil en **Ajustes → General → VPN y gestión de dispositivos**.

### Más memoria para tus modelos

iOS limita la memoria de cada app. Con el permiso **Increased Memory Limit** Nova
puede usar más y caben modelos más grandes. La app funciona con él y sin él: mide
lo que le dejan usar antes de cargar cada modelo.

| Quieres | Ejecuta, después de `ios init` |
|---|---|
| Firmar con el permiso | `npm run ios:memory` |
| Firmar sin él | `npm run ios:memory -- --off` |

Si Xcode dice que tu perfil no incluye `com.apple.developer.kernel.increased-memory-limit`,
tu cuenta no lo admite: quítalo con la segunda orden y compila otra vez. `ios init`
no lo pone, así que hay que repetirlo cada vez que recreas el proyecto.

Para no elegir el equipo cada vez que recreas el proyecto:

```bash
export APPLE_DEVELOPMENT_TEAM=TU_TEAM_ID
```

Otras órdenes útiles:

```bash
cargo tauri ios dev "iPhone 17"                          # simulador, con recarga
cargo tauri ios dev --host                               # iPhone por cable
cargo tauri ios build --export-method debugging          # .ipa para tus dispositivos
cargo tauri ios build --export-method app-store-connect  # TestFlight
```

## Info.plist

Está en `src-tauri/Info.ios.plist` y Tauri lo une al generado en cada
compilación. No edites el de `gen/apple`: se pierde al recrear el proyecto.

```xml
<key>NSLocalNetworkUsageDescription</key>
<string>Nova usa la red local para conectarse con tu Nodo Cerebro.</string>
<key>UIFileSharingEnabled</key>
<true/>
<key>LSSupportsOpeningDocumentsInPlace</key>
<true/>
```

| Función | Qué hace falta |
|---|---|
| Tailscale | Nada. La VPN la pone la app de Tailscale; Nova no necesita Network Extension. |
| Red local sin Tailscale | `NSLocalNetworkUsageDescription`. iOS pregunta la primera vez. |
| `http://` hacia tu ordenador | Nada. La conexión la hace Rust y App Transport Security no interviene. |
| Notificaciones locales | Ninguna clave: iOS pide permiso al usarlas. |
| Guardar artefactos | Las dos claves de archivos: aparecen en Archivos, en la carpeta Nova. |
| Enlaces `nova://` | Los registra Tauri a partir de `tauri.conf.json`. |

No añadas **Push Notifications**, **Background Modes** ni **Network
Extensions**: Nova no las usa y con un Apple ID gratuito impiden firmar.

## Avisos con la app cerrada

iOS suspende la app poco después de salir de ella, y entonces no puede mostrar
avisos propios. Con Nova cerrada te llegan por Telegram o ntfy, desde donde
puedes aprobar una respuesta. Se configuran en **Ajustes → Avisos**.

## Conectar el iPhone

1. En el ordenador, abre **Ajustes → Este dispositivo** y pulsa **Mostrar código QR**.
2. En el iPhone, abre Nova y pulsa **Escanear código QR**. Los dos equipos tienen que estar en la misma Wi-Fi o en Tailscale.

El código sirve una vez y caduca a los cinco minutos. Si no puedes usar la cámara,
copia la dirección y el token del mismo apartado.

El token queda en el llavero del iPhone. Si lo cambias en el ordenador, todos
los dispositivos tienen que volver a vincularse.

## Usar Nova sin el ordenador

En **Ajustes → Quién contesta**:

| Opción | Qué hace |
|---|---|
| Automático | Contesta el ordenador. Sin conexión contesta el iPhone o el iPad, y al volver le pasa la conversación. |
| Solo este dispositivo | No se conecta al ordenador. Una conversación solo pasa a él si la sigues allí más adelante. |
| Solo el ordenador | Sin conexión, espera. |

Usa el modelo de Apple Intelligence a través de
[Foundation Models](https://developer.apple.com/documentation/foundationmodels),
siempre dentro del dispositivo. Nova no usa Siri ni los servidores de Apple.

- **Dispositivos:** iPhone 15 Pro o posterior, iPad con M1 o A17 Pro o posterior.
- **Sistema:** iOS o iPadOS 26. La app sigue abriéndose desde iOS 15, sin esta función.
- **Memoria:** de 4.000 a 8.000 tokens, según el dispositivo. Lo más antiguo de una
  conversación larga se queda fuera.
- **No puede:** manejar el ordenador, leer correo, usar internet ni el modo Agente.

### Con tus propios modelos

En **Ajustes → Modelos en este iPhone** (o iPad) puedes:

- copiar archivos GGUF en **Archivos → En mi iPhone → Nova → Modelos**;
- elegir una carpeta tuya de Archivos, o un solo archivo;
- descargar uno de los **Ligeros para empezar** (de 0,5 a 2,7 GB) con un toque;
- buscar un modelo en Hugging Face, filtrar por tamaño y descargarlo con Nova
  abierta. Solo salen los que caben en el dispositivo. Una descarga
  a medias se puede continuar otro día.

Tus archivos se usan donde están: Nova no los copia, no los mueve ni los borra.
Solo borra, si se lo pides, los que ha descargado ella. Los que caben
aparecen en el selector del chat; los demás explican por qué no. Todo ocurre
dentro del dispositivo.

- **Solo texto:** no ven imágenes ni trabajan como agentes.
- **Con Nova abierta:** al salir de la app la respuesta se para y la memoria se
  libera, porque iOS no deja usar la GPU en segundo plano.
- **En iCloud Drive:** un modelo sin descargar se marca y tiene un botón para bajarlo.
- **Si Nova se cierra a mitad**, la próxima vez avisa y no lo carga hasta que lo elijas de nuevo.

### Crear imágenes

En **Ajustes → Crear imágenes en este iPhone** (o iPad) descargas Bonsai Image 4B
(4,3 GB). Después, «hazme una imagen de…» la crea dentro del dispositivo. Nova
elige el tamaño según la memoria libre: 1.024 px si puede usar 3,5 GB, y si no
768 o 512. El motor, `src-tauri/device-images`, se descarga de GitHub y se
compila con CMake la primera vez: tarda varios minutos.

El ordenador también necesita esta versión de Nova para recibir lo hablado sin conexión.
El puente en Swift está en `src-tauri/device-model`. Se compila con Xcode 26 o posterior.

## Si algo falla

| Mensaje | Solución |
|---|---|
| `Signing for "nova_iOS" requires a development team` | Elige **Team** en Signing & Capabilities. |
| `No profiles for 'com.nova.brain' were found` | Cambia el identificador (paso 3) y conecta el iPhone antes de compilar. |
| `Sandbox: bash deny(1) file-write-create` | En **Build Settings**, pon **User Script Sandboxing** en **No**. |
| `Connection refused` o `failed to read CLI options` en **Build Rust Code** | Vuelve a lanzar `cargo tauri ios open` y deja abierta la terminal. |
| `cargo: command not found` en **Build Rust Code** | Abre Xcode con `cargo tauri ios open`, no desde el Dock. |
| `can't find crate for core` | `rustup target add aarch64-apple-ios aarch64-apple-ios-sim` |
| `Undefined symbol: _init_plugin_device_model` | `rustup component add llvm-tools`, después `cargo clean` dentro de `src-tauri`, y compila otra vez. |
| `Provisioning profile … doesn't include the com.apple.developer.kernel.increased-memory-limit entitlement` | `npm run ios:memory -- --off`. |
| La app no llega al ordenador | Abre `http://IP-DE-TAILSCALE:8787/api/v1/status` en Safari. Si responde «Token no válido», la red funciona. Si no carga, comprueba que Tailscale está activo en los dos equipos y que **Exponer en Tailscale** está marcado. |
| `maximum number of installed apps using a free developer profile` | Con un Apple ID gratuito solo caben tres apps propias por dispositivo. Borra una y repite. |
| La app deja de abrirse a los 7 días | Es el límite del Apple ID gratuito. Pulsa **Run** otra vez. |

La compilación para el simulador se comprueba en GitHub Actions. La firma y la
instalación en un iPhone real dependen de tu cuenta de Apple y solo se pueden
probar en tu Mac.

//! Crear imágenes dentro del iPhone o el iPad, sin ordenador ni internet.
//!
//! El modelo se descarga solo cuando el usuario lo pide. Mientras crea una
//! imagen, el modelo de texto sale de la memoria: los dos a la vez no caben.

use crate::client::ClientSink;
use crate::device_local::LocalModels;
use crate::downloads;
use crate::model_search::disk_free;
use crate::protocol::{DownloadProgress, ServerEvent};
use anyhow::{bail, ensure, Context, Result};
use futures_util::future::BoxFuture;
use regex::Regex;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

/// Con este nombre viaja el avance de la descarga.
const DOWNLOAD: &str = "device-images";
/// Con este otro se apunta que se está usando, por si iOS cierra Nova a mitad.
const IN_USE: &str = "images";
const STEPS: u32 = 4;
const MB: u64 = 1 << 20;

pub struct ModelFile {
    pub url: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

impl ModelFile {
    pub fn name(&self) -> &'static str {
        self.url.rsplit('/').next().unwrap_or_default()
    }
}

/// FLUX.2 klein 4B comprimido a unos dos bits por PrismML. Apache 2.0.
const BONSAI: ModelFile = ModelFile {
    url: "https://huggingface.co/Green-Sky/bonsai-image-ternary-4B-GGUF/resolve/b601cdc738033bd55275343570aad4380392c2d6/bonsai_image_4b-q2_0.gguf",
    sha256: "c0b2f645213fcd0bd15c8ba565fd445aa8a2f71990ccbedd18c6aefbf8103828",
    size: 1_425_237_440,
};
/// Entiende lo que se pide. El mismo archivo que usa el ordenador.
pub const TEXT: ModelFile = ModelFile {
    url: "https://huggingface.co/unsloth/Qwen3-4B-GGUF/resolve/22c9fc8a8c7700b76a1789366280a6a5a1ad1120/Qwen3-4B-Q4_K_M.gguf",
    sha256: "f6f851777709861056efcdad3af01da38b31223a3ba26e61a4f8bf3a2195813a",
    size: 2_497_281_312,
};
/// Convierte el resultado en una imagen. También el mismo que en el ordenador.
pub const VAE: ModelFile = ModelFile {
    url: "https://huggingface.co/Comfy-Org/Flux-2-Klein-4B/resolve/5b3abca5c0dc1ecd4eaf3340868d09063fc1c965/split_files/vae/flux2-vae.safetensors",
    sha256: "868fe7b343cc8f3a19dbcfcafbc3d5f888802be3f89bd81b65b3621a066ce8f3",
    size: 336_211_292,
};
const FILES: [&ModelFile; 3] = [&BONSAI, &TEXT, &VAE];

fn total() -> u64 {
    FILES.iter().map(|file| file.size).sum()
}

/// Lado de la imagen según la memoria libre. En Linux, crear una de 1.024 ocupa unos 2,2 GB.
const SIZES: [(u64, u32); 3] = [(3_500 * MB, 1_024), (2_900 * MB, 768), (2_500 * MB, 512)];

fn side(room: u64) -> Result<u32> {
    let fits = SIZES.iter().find(|(needed, _)| room >= *needed);
    fits.map(|(_, side)| *side).with_context(|| {
        let room = format!("{:.1}", room as f64 / (1_u64 << 30) as f64).replace('.', ",");
        format!("No hay memoria para crear la imagen: hacen falta 2,5 GB y Nova puede usar {room} GB. Cierra otras apps y prueba otra vez.")
    })
}

/// Ancho y alto, en múltiplos de 16 y sin pasar de la superficie del cuadrado.
fn shape(request: &str, side: u32) -> (u32, u32) {
    static TALL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?iu)\b(?:vertical(?:es)?|p[oó]ster|cartel|fondo de pantalla|portada de libro|para (?:una )?historias?|portrait|poster)\b").unwrap()
    });
    static WIDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?iu)\b(?:horizontal(?:es)?|apaisad[oa]s?|panor[aá]mic[oa]s?|paisajes?|landscape|wide)\b").unwrap()
    });
    let (long, short) = (side * 19 / 16, side * 13 / 16);
    if TALL.is_match(request) && !WIDE.is_match(request) {
        (short, long)
    } else if WIDE.is_match(request) && !TALL.is_match(request) {
        (long, short)
    } else {
        (side, side)
    }
}

pub struct Order {
    pub diffusion: PathBuf,
    pub text: PathBuf,
    pub vae: PathBuf,
    pub prompt: String,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
}

/// El motor que crea la imagen. Devuelve un PNG.
pub trait Painter: Send + Sync + 'static {
    /// `steps` recibe los pasos hechos y el total.
    fn paint(
        &self,
        order: Order,
        steps: UnboundedSender<(u32, u32)>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<Vec<u8>>>;
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImagesState {
    pub installed: bool,
    pub downloading: bool,
    pub size_bytes: u64,
    /// Lo que ya está descargado.
    pub saved_bytes: u64,
    /// Lo que hay que saber antes de usarlo.
    pub warning: Option<&'static str>,
}

pub struct DeviceImages {
    folder: PathBuf,
    pub(crate) local: Arc<LocalModels>,
    painter: Arc<dyn Painter>,
    sink: Arc<dyn ClientSink>,
    http: reqwest::Client,
    download: Mutex<Option<CancellationToken>>,
    /// Descargar, borrar y usar los archivos, de uno en uno.
    files: Arc<tokio::sync::Mutex<()>>,
}

fn size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |data| data.len())
}

impl DeviceImages {
    pub fn new(
        folder: PathBuf,
        local: Arc<LocalModels>,
        painter: Arc<dyn Painter>,
        sink: Arc<dyn ClientSink>,
    ) -> Result<Self> {
        Ok(Self {
            folder,
            local,
            painter,
            sink,
            http: reqwest::Client::builder().build()?,
            download: Mutex::default(),
            files: Arc::default(),
        })
    }

    pub fn installed(&self) -> bool {
        // Cada archivo se comprueba entero antes de recibir su nombre definitivo.
        FILES.iter().all(|file| size(&self.folder.join(file.name())) == file.size)
    }

    fn saved(&self) -> u64 {
        let saved = |file: &&ModelFile| {
            let path = self.folder.join(file.name());
            size(&path).max(size(&self.folder.join(format!("{}.part", file.name()))))
        };
        FILES.iter().map(saved).sum()
    }

    pub fn state(&self) -> ImagesState {
        ImagesState {
            installed: self.installed(),
            downloading: self.download.lock().unwrap().is_some(),
            size_bytes: total(),
            saved_bytes: self.saved(),
            warning: self.local.crashed(IN_USE).then_some(
                "La última vez, Nova se cerró mientras creaba una imagen. Puede que faltara memoria: cierra otras apps antes de repetirlo.",
            ),
        }
    }

    fn exclusive(&self) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let busy = "Espera a que termine la descarga o la imagen que está en marcha.";
        self.files.clone().try_lock_owned().context(busy)
    }

    fn emit(&self, download: DownloadProgress) {
        match serde_json::to_value(ServerEvent::DownloadProgress { download }) {
            Ok(event) => self.sink.event(event),
            Err(error) => tracing::error!(%error, "evento sin enviar"),
        }
    }

    /// Sigue por donde se quedó, si se había parado.
    pub fn install(self: &Arc<Self>) -> Result<()> {
        let guard = self.exclusive()?;
        ensure!(!self.installed(), "El modelo de imágenes ya está descargado.");
        std::fs::create_dir_all(&self.folder).context("No se pudo crear la carpeta del modelo.")?;
        let needed = total().saturating_sub(self.saved()) + 300_000_000;
        if disk_free(&self.folder) < needed {
            bail!(
                "Hacen falta {} GB libres para descargarlo.",
                format!("{:.1}", needed as f64 / 1e9).replace('.', ",")
            );
        }
        if let Err(error) = keep_out_of_backups(&self.folder) {
            tracing::warn!(%error, "el modelo de imágenes entrará en las copias de seguridad");
        }
        let cancel = CancellationToken::new();
        *self.download.lock().unwrap() = Some(cancel.clone());
        let images = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            // Con la pantalla bloqueada, iOS pararía la descarga.
            images.local.awake(true).await;
            let result = images.fetch(&cancel).await;
            images.local.awake(false).await;
            *images.download.lock().unwrap() = None;
            drop(guard);
            images.emit(DownloadProgress {
                id: DOWNLOAD.into(),
                file: String::new(),
                received: images.saved(),
                total: Some(total()),
                done: true,
                error: result.err().filter(|_| !cancel.is_cancelled()).map(|error| format!("{error:#}")),
            });
        });
        Ok(())
    }

    async fn fetch(&self, cancel: &CancellationToken) -> Result<()> {
        let mut before = 0;
        for file in FILES {
            let path = self.folder.join(file.name());
            // Ya comprobado al descargarlo: leerlo otra vez entero tarda.
            if size(&path) != file.size {
                let report = |progress: downloads::Progress| {
                    self.emit(DownloadProgress {
                        id: DOWNLOAD.into(),
                        file: file.name().into(),
                        received: before + progress.received,
                        total: Some(total()),
                        done: false,
                        error: None,
                    });
                };
                downloads::checked(&self.http, file.url, &path, cancel, report, Some(file.sha256)).await?;
            }
            before += file.size;
        }
        Ok(())
    }

    pub fn pause(&self) {
        if let Some(cancel) = &*self.download.lock().unwrap() {
            cancel.cancel();
        }
    }

    pub fn delete(&self) -> Result<()> {
        let _guard = self.exclusive()?;
        if self.folder.exists() {
            std::fs::remove_dir_all(&self.folder).context("No se pudo borrar el modelo de imágenes.")?;
        }
        Ok(())
    }

    /// `request` es lo que ha escrito el usuario; `prompt`, la descripción para el modelo.
    pub async fn create(
        &self,
        run: &str,
        request: &str,
        prompt: String,
        steps: UnboundedSender<(u32, u32)>,
    ) -> Result<Vec<u8>> {
        let _guard = self.exclusive()?;
        ensure!(self.installed(), "Falta descargar el modelo de imágenes en Ajustes.");
        self.local
            .occupy(run, IN_USE, |room, cancel| async move {
                let (width, height) = shape(request, side(room)?);
                let order = Order {
                    diffusion: self.folder.join(BONSAI.name()),
                    text: self.folder.join(TEXT.name()),
                    vae: self.folder.join(VAE.name()),
                    prompt,
                    width,
                    height,
                    steps: STEPS,
                };
                tracing::info!(width, height, room_mb = room / MB, "creando una imagen");
                self.painter.paint(order, steps, cancel).await
            })
            .await
    }
}

/// Se puede volver a descargar: no tiene que ocupar sitio en iCloud.
#[cfg(target_os = "ios")]
fn keep_out_of_backups(folder: &Path) -> Result<()> {
    use objc2_foundation::{NSNumber, NSString, NSURLIsExcludedFromBackupKey, NSURL};
    let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&folder.to_string_lossy()), true);
    // SAFETY: esa clave admite un número.
    unsafe { url.setResourceValue_forKey_error(Some(&NSNumber::new_bool(true)), NSURLIsExcludedFromBackupKey) }
        .map_err(|error| anyhow::anyhow!("{}", error.localizedDescription()))
}

#[cfg(not(target_os = "ios"))]
fn keep_out_of_backups(_: &Path) -> Result<()> {
    Ok(())
}

/// stable-diffusion.cpp, enlazado en la app.
#[cfg(any(target_os = "ios", all(test, feature = "device-images")))]
pub struct StableDiffusion {
    /// Memoria que la app puede ocupar todavía, en bytes.
    pub left: fn() -> u64,
}

#[cfg(any(target_os = "ios", all(test, feature = "device-images")))]
impl Painter for StableDiffusion {
    fn paint(
        &self,
        order: Order,
        steps: UnboundedSender<(u32, u32)>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<Vec<u8>>> {
        use crate::device_local::{LOW_MEMORY, STOP_ROOM};
        use crate::engine::CANCELLED;
        let left = self.left;
        let work = move || {
            let request = nova_device_images::Request {
                diffusion: &order.diffusion,
                text: &order.text,
                vae: &order.vae,
                prompt: &order.prompt,
                width: order.width,
                height: order.height,
                steps: order.steps,
                seed: rand::random::<u32>() >> 1,
            };
            let full = std::sync::atomic::AtomicBool::new(false);
            let stop = || {
                if left() <= STOP_ROOM {
                    full.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                full.load(std::sync::atomic::Ordering::Relaxed) || cancel.is_cancelled()
            };
            let report = |done, all| {
                let _ = steps.send((done, all));
            };
            let picture = match nova_device_images::create(&request, stop, report) {
                Ok(picture) => picture,
                Err(_) if cancel.is_cancelled() => bail!(CANCELLED),
                Err(_) if full.load(std::sync::atomic::Ordering::Relaxed) => bail!(LOW_MEMORY),
                Err(error) => {
                    tracing::warn!(?error, "stable-diffusion.cpp ha fallado");
                    bail!("El modelo de imágenes ha fallado. Prueba otra vez y, si se repite, bórralo en Ajustes y vuelve a descargarlo.");
                }
            };
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_raw(picture.width, picture.height, picture.rgb)
                .context("La imagen ha salido incompleta.")?
                .write_to(&mut png, image::ImageFormat::Png)?;
            Ok(png.into_inner())
        };
        Box::pin(async move {
            tokio::task::spawn_blocking(work)
                .await
                .map_err(|_| anyhow::anyhow!("El motor de imágenes se ha detenido."))?
        })
    }
}

#[cfg(all(test, not(target_os = "ios")))]
pub(crate) mod testing {
    use super::*;
    use crate::device_chat::DeviceRequest;
    use crate::device_local::{Event, Picked, Plan, Runner, Shelf, Start};
    use std::sync::atomic::{AtomicU64, Ordering};

    type OnEvent = Box<dyn Fn(Event) + Send + Sync>;

    /// Un móvil sin nada más que memoria: el mismo objeto hace de todo.
    #[derive(Default)]
    pub struct Phone {
        pub room: AtomicU64,
        pub on_event: Mutex<Option<OnEvent>>,
        pub orders: Mutex<Vec<(String, u32, u32)>>,
        /// Se queda creando la imagen hasta que lo paran.
        pub hang: bool,
        pub awake: Mutex<Vec<bool>>,
        pub unloads: AtomicU64,
    }

    impl Shelf for Phone {
        fn start(&self, on_event: OnEvent) -> BoxFuture<'_, Result<Start>> {
            *self.on_event.lock().unwrap() = Some(on_event);
            Box::pin(async { Ok(Start { folder: String::new(), gpu: 0 }) })
        }
        fn pick(&self, _: bool) -> BoxFuture<'_, Result<Vec<Picked>>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn open(&self, _: String) -> BoxFuture<'_, Result<Picked>> {
            Box::pin(async { bail!("no hay") })
        }
        fn close(&self, _: String) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn awake(&self, on: bool) -> BoxFuture<'_, ()> {
            self.awake.lock().unwrap().push(on);
            Box::pin(async {})
        }
        fn download(&self, _: String) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    impl Runner for Phone {
        fn left(&self) -> u64 {
            self.room.load(Ordering::Relaxed)
        }
        fn room(&self) -> u64 {
            self.left()
        }
        fn loaded(&self) -> Option<Plan> {
            None
        }
        fn run(
            &self,
            _: Plan,
            _: DeviceRequest,
            _: UnboundedSender<String>,
            _: CancellationToken,
        ) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn unload(&self) -> BoxFuture<'_, ()> {
            self.unloads.fetch_add(1, Ordering::Relaxed);
            Box::pin(async {})
        }
        fn release(&self) {}
    }

    impl Painter for Phone {
        fn paint(
            &self,
            order: Order,
            steps: UnboundedSender<(u32, u32)>,
            cancel: CancellationToken,
        ) -> BoxFuture<'_, Result<Vec<u8>>> {
            self.orders.lock().unwrap().push((order.prompt, order.width, order.height));
            Box::pin(async move {
                for step in 0..=order.steps {
                    let _ = steps.send((step, order.steps));
                    tokio::task::yield_now().await;
                }
                if self.hang {
                    cancel.cancelled().await;
                    bail!(crate::engine::CANCELLED);
                }
                Ok(crate::pictures::testing::png(16, 16, [10, 20, 30, 255]))
            })
        }
    }

    pub fn images(root: &Path, phone: &Arc<Phone>, sink: Arc<dyn ClientSink>, installed: bool) -> DeviceImages {
        let folder = root.join("device-image-model");
        if installed {
            std::fs::create_dir_all(&folder).unwrap();
            for file in FILES {
                // Del tamaño real, pero sin ocupar disco.
                std::fs::File::create(folder.join(file.name())).unwrap().set_len(file.size).unwrap();
            }
        }
        let local = LocalModels::new(phone.clone(), phone.clone(), root.join("device-models.json")).unwrap();
        DeviceImages::new(folder, Arc::new(local), phone.clone(), sink).unwrap()
    }
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
    use super::testing::{images, Phone};
    use super::*;
    use crate::client::ConnectionState;
    use crate::device_local::Event;
    use serde_json::Value;
    use std::sync::atomic::Ordering;

    struct Quiet;
    impl ClientSink for Quiet {
        fn event(&self, _: Value) {}
        fn connection(&self, _: ConnectionState) {}
    }

    fn phone(room: u64, hang: bool) -> Arc<Phone> {
        Arc::new(Phone { room: room.into(), hang, ..Phone::default() })
    }

    #[test]
    fn the_picture_fits_the_memory_and_the_request() {
        assert_eq!(side(6_000 * MB).unwrap(), 1_024);
        assert_eq!(side(3_300 * MB).unwrap(), 768);
        assert_eq!(side(2_600 * MB).unwrap(), 512);
        assert!(side(1_536 * MB).unwrap_err().to_string().contains("puede usar 1,5 GB"));
        assert!(side(0).is_err());
        assert_eq!(shape("hazme una imagen de un gato", 1_024), (1_024, 1_024));
        assert_eq!(shape("un póster de un concierto", 1_024), (832, 1_216));
        assert_eq!(shape("Dibuja un paisaje nevado", 768), (912, 624));
        assert_eq!(shape("un paisaje en vertical", 512), (512, 512));
        for (_, side) in SIZES {
            for request in ["vertical", "horizontal", ""] {
                let (width, height) = shape(request, side);
                assert!(width % 16 == 0 && height % 16 == 0 && width * height <= side * side);
            }
        }
    }

    #[tokio::test]
    async fn takes_the_memory_and_gives_it_back() {
        let root = tempfile::tempdir().unwrap();
        let phone = phone(6_000 * MB, false);
        let images = images(root.path(), &phone, Arc::new(Quiet), true);
        assert!(images.installed());
        let (steps, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let png = images.create("run", "un gato", "A cat".into(), steps).await.unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        assert_eq!(seen.recv().await, Some((0, STEPS)));
        assert_eq!(*phone.orders.lock().unwrap(), [("A cat".to_string(), 1_024, 1_024)]);
        assert_eq!(phone.unloads.load(Ordering::Relaxed), 1);
        assert_eq!(*phone.awake.lock().unwrap(), [true, false]);
        assert_eq!(images.state().warning, None);

        phone.room.store(1_000 * MB, Ordering::Relaxed);
        let (steps, _seen) = tokio::sync::mpsc::unbounded_channel();
        let error = images.create("run", "un gato", "A cat".into(), steps).await.unwrap_err();
        assert!(error.to_string().contains("No hay memoria"));
        assert_eq!(phone.orders.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn leaving_the_app_stops_the_picture() {
        let root = tempfile::tempdir().unwrap();
        let phone = phone(6_000 * MB, true);
        let images = images(root.path(), &phone, Arc::new(Quiet), true);
        let (steps, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let work = images.create("run", "un gato", "A cat".into(), steps);
        let leave = async {
            seen.recv().await;
            // Mientras tanto no se puede borrar ni empezar otra.
            assert!(images.delete().is_err());
            phone.on_event.lock().unwrap().as_ref().unwrap()(Event::Background);
        };
        let (result, ()) = tokio::join!(work, leave);
        assert!(result.unwrap_err().to_string().contains("Se paró al salir de Nova"));
        images.delete().unwrap();
        assert!(!images.installed() && images.state().saved_bytes == 0);
    }

    #[tokio::test]
    async fn a_crash_is_remembered_until_a_picture_works() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("device-models.json"), r#"{"loading":"images"}"#).unwrap();
        let images = images(root.path(), &phone(6_000 * MB, false), Arc::new(Quiet), true);
        assert!(images.state().warning.unwrap().contains("se cerró"));
        let (steps, _seen) = tokio::sync::mpsc::unbounded_channel();
        images.create("run", "un gato", "A cat".into(), steps).await.unwrap();
        assert_eq!(images.state().warning, None);
    }

    /// `NOVA_TEST_IMAGES=/carpeta cargo test --features device-images real_picture -- --ignored --nocapture`
    #[cfg(feature = "device-images")]
    #[tokio::test]
    #[ignore = "necesita el modelo descargado; en CPU tarda varios minutos"]
    async fn real_picture_next_to_llama() {
        let folder = PathBuf::from(std::env::var("NOVA_TEST_IMAGES").unwrap());
        let painter = StableDiffusion { left: || 64 << 30 };
        let order = |steps| Order {
            diffusion: folder.join(BONSAI.name()),
            text: folder.join(TEXT.name()),
            vae: folder.join(VAE.name()),
            prompt: "Una habitación acogedora con una estantería azul y un gato naranja".into(),
            width: 256,
            height: 256,
            steps,
        };
        let cancel = CancellationToken::new();
        cancel.cancel();
        let (steps, _seen) = tokio::sync::mpsc::unbounded_channel();
        let stopped = painter.paint(order(1), steps, cancel).await.unwrap_err();
        assert_eq!(stopped.to_string(), crate::engine::CANCELLED);
        let (steps, mut seen) = tokio::sync::mpsc::unbounded_channel();
        let png = painter.paint(order(STEPS), steps, CancellationToken::new()).await.unwrap();
        while let Some(step) = seen.recv().await {
            println!("{step:?}");
        }
        let out = std::env::temp_dir().join("nova-imagen.png");
        std::fs::write(&out, png).unwrap();
        println!("{}", out.display());
    }
}

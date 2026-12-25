//! Crear imágenes dentro del iPhone o el iPad, sin ordenador ni internet.
//!
//! El modelo se descarga solo cuando el usuario lo pide. Mientras crea una
//! imagen, el modelo de texto sale de la memoria: los dos a la vez no caben.

use crate::client::ClientSink;
use crate::device_local::LocalModels;
use crate::downloads;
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
    local: Arc<LocalModels>,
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
        if free_space(&self.folder).is_some_and(|free| free < needed) {
            bail!("Hacen falta {} GB libres para descargarlo.", format!("{:.1}", needed as f64 / 1e9).replace('.', ","));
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

#[cfg(unix)]
fn free_space(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` rellena la estructura, que solo se lee si ha ido bien.
    unsafe {
        let mut disk: libc::statvfs = std::mem::zeroed();
        #[allow(clippy::unnecessary_cast)]
        (libc::statvfs(path.as_ptr(), &mut disk) == 0).then(|| disk.f_bavail as u64 * disk.f_frsize as u64)
    }
}

#[cfg(not(unix))]
fn free_space(_: &Path) -> Option<u64> {
    None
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
            tokio::task::spawn_blocking(work).await.map_err(|_| anyhow::anyhow!("El motor de imágenes se ha detenido."))?
        })
    }
}

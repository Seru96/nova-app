//! Crear imágenes: motor local en un proceso aparte, u OpenAI y Gemini.

use crate::brain::Brain;
use crate::protocol::{Artifact, ArtifactKind, DownloadProgress, Role, ServerEvent};
use crate::settings::{CloudProvider, EnginePolicy, EngineSettings, ImageSettings, ImageSource, Settings};
use crate::{downloads, shell};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

const TAG: &str = "master-1300-43c763e";
const CLI: &str = if cfg!(windows) { "sd-cli.exe" } else { "sd-cli" };
const SIZE_MB: u64 = 5300;
const PROGRAM: (&str, &str, u64) = if cfg!(windows) {
    (
        "sd-master-43c763e-bin-win-vulkan-x64.zip",
        "cf6b9b5a947d8f718fa1a1473ebadcc82658d300082cb5eceb071ca72f06d3a5",
        32961382,
    )
} else {
    (
        "sd-master-43c763e-bin-Darwin-macOS-26.7.3-arm64.zip",
        "17b1414e04cbf4de047200d71b1163440ac5cb8cb71a8537896975a23f0c680d",
        48836939,
    )
};
const MODELS: [(&str, &str); 3] = [
    ("https://huggingface.co/leejet/FLUX.2-klein-4B-GGUF/resolve/3b1f5a9dc3abb32238b053aeb3d823c30afdacbd/flux-2-klein-4b-Q4_0.gguf",
     "d1023499ef3f2f82ff7c50e6778495195c1b6cc34835741778868428111f9ff4"),
    ("https://huggingface.co/unsloth/Qwen3-4B-GGUF/resolve/22c9fc8a8c7700b76a1789366280a6a5a1ad1120/Qwen3-4B-Q4_K_M.gguf",
     "f6f851777709861056efcdad3af01da38b31223a3ba26e61a4f8bf3a2195813a"),
    ("https://huggingface.co/Comfy-Org/Flux-2-Klein-4B/resolve/5b3abca5c0dc1ecd4eaf3340868d09063fc1c965/split_files/vae/flux2-vae.safetensors",
     "868fe7b343cc8f3a19dbcfcafbc3d5f888802be3f89bd81b65b3621a066ce8f3"),
];

/// El programa para Mac está compilado para macOS 26: en uno anterior no arranca.
fn supported() -> bool {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        static RECENT: LazyLock<bool> = LazyLock::new(|| {
            std::process::Command::new("/usr/bin/sw_vers")
                .arg("-productVersion")
                .output()
                .is_ok_and(|output| recent_enough(&String::from_utf8_lossy(&output.stdout)))
        });
        *RECENT
    } else {
        cfg!(all(windows, target_arch = "x86_64"))
    }
}

fn recent_enough(version: &str) -> bool {
    version.trim().split('.').next().and_then(|major| major.parse::<u32>().ok()).is_some_and(|major| major >= 26)
}

fn name(url: &str) -> &str {
    url.rsplit('/').next().unwrap()
}

#[derive(Default)]
pub struct Images {
    download: Mutex<Option<CancellationToken>>,
    files: Arc<tokio::sync::Mutex<()>>,
    stop: CancellationToken,
    #[cfg(test)]
    pub endpoint: Mutex<Option<String>>,
}

impl Images {
    pub fn pause(&self) {
        if let Some(token) = self.download.lock().unwrap().as_ref() {
            token.cancel();
        }
    }

    pub fn shutdown(&self) {
        self.stop.cancel();
        self.pause();
    }

    fn exclusive(&self) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        self.files.clone().try_lock_owned().context("Espera a que termine la descarga o la creación de la imagen.")
    }
}

fn root(brain: &Brain) -> PathBuf {
    brain.data_dir.join("images")
}

fn installed(dir: &Path) -> bool {
    if dir.is_symlink() {
        return false;
    }
    let Ok(data) = fs::read(dir.join(TAG)) else { return false };
    let Ok(files) = serde_json::from_slice::<Vec<(String, u64)>>(&data) else { return false };
    files.iter().any(|(file, _)| file == CLI)
        && MODELS.iter().all(|(url, _)| files.iter().any(|(file, _)| file == name(url)))
        && files.iter().all(|(file, size)| {
            *size > 0 && fs::symlink_metadata(dir.join(file)).is_ok_and(|m| m.is_file() && m.len() == *size)
        })
}

pub fn delete(brain: &Brain) -> Result<()> {
    let _guard = brain.images.exclusive()?;
    let dir = root(brain);
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    brain.emit(ServerEvent::EngineStatus { status: brain.engine_status() });
    Ok(())
}

pub fn start(brain: &Arc<Brain>) -> Result<()> {
    ensure!(supported(), "Este equipo no admite el motor local.");
    let guard = brain.images.exclusive()?;
    let dir = root(brain);
    ensure!(!installed(&dir), "Ya tienes el motor instalado.");
    let cancel = brain.images.stop.child_token();
    *brain.images.download.lock().unwrap() = Some(cancel.clone());
    let brain = brain.clone();
    brain.emit(ServerEvent::DownloadProgress {
        download: DownloadProgress {
            id: "images-local".into(),
            file: PROGRAM.0.into(),
            received: 0,
            total: None,
            done: false,
            error: None,
        },
    });
    tokio::spawn(async move {
        let result = install(&brain, &dir, &cancel).await;
        *brain.images.download.lock().unwrap() = None;
        brain.emit(ServerEvent::DownloadProgress {
            download: DownloadProgress {
                id: "images-local".into(),
                file: if result.is_err() { PROGRAM.0.into() } else { String::new() },
                received: 0,
                total: None,
                done: true,
                error: result.err().filter(|_| !cancel.is_cancelled()).map(|e| format!("{e:#}")),
            },
        });
        brain.emit(ServerEvent::EngineStatus { status: brain.engine_status() });
        drop(guard);
    });
    Ok(())
}

async fn install(brain: &Brain, dir: &Path, cancel: &CancellationToken) -> Result<()> {
    let url = format!("https://github.com/leejet/stable-diffusion.cpp/releases/download/{TAG}/{}", PROGRAM.0);
    ensure!(!dir.is_symlink(), "Revisa la carpeta del motor local.");
    let sources = std::iter::once((url.as_str(), PROGRAM.1)).chain(MODELS);
    let saved: u64 = sources
        .clone()
        .map(|(url, _)| {
            let file = dir.join(name(url));
            fs::metadata(&file)
                .or_else(|_| fs::metadata(dir.join(format!("{}.part", name(url)))))
                .map_or(0, |m| m.len())
        })
        .sum();
    ensure!(
        crate::model_search::disk_free(dir) >= 5_800_000_000u64.saturating_sub(saved),
        "Necesitas 5,8 GB libres para descargar y descomprimir el motor completo."
    );
    let mut received = 0u64;
    let mut files = Vec::new();
    for (url, sha) in sources {
        let file = name(url);
        let path = dir.join(file);
        ensure!(!path.is_symlink(), "Revisa el archivo {file} del motor local.");
        downloads::checked(
            &brain.http,
            url,
            &path,
            cancel,
            |p| {
                brain.emit(ServerEvent::DownloadProgress {
                    download: DownloadProgress {
                        id: "images-local".into(),
                        file: file.into(),
                        received: received + p.received,
                        total: Some(SIZE_MB * 1_000_000 + PROGRAM.2),
                        done: false,
                        error: None,
                    },
                });
            },
            Some(sha),
        )
        .await?;
        let size = fs::metadata(&path)?.len();
        received += size;
        if file != PROGRAM.0 {
            files.push((file.to_owned(), size));
        }
    }
    let folder = dir.to_owned();
    files.extend(tokio::task::spawn_blocking(move || unpack(&folder)).await??);
    ensure!(!cancel.is_cancelled(), "Descarga pausada.");
    fs::remove_file(dir.join(PROGRAM.0))?;
    remove_old(&dir.join(TAG))?;
    fs::write(dir.join(TAG), serde_json::to_vec(&files)?)?;
    Ok(())
}

fn unpack(dir: &Path) -> Result<Vec<(String, u64)>> {
    let mut zip = zip::ZipArchive::new(fs::File::open(dir.join(PROGRAM.0))?)?;
    let mut files = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let file = entry.name()?.into_owned();
        ensure!(
            !file.contains(['/', '\\', ':'])
                && file != "."
                && file != ".."
                && entry.is_file()
                && entry.unix_mode().is_none_or(|m| matches!(m & 0o170000, 0 | 0o100000)),
            "Ruta no permitida en el archivo del motor."
        );
        let path = dir.join(&file);
        remove_old(&path)?;
        let mut out = fs::File::create_new(&path)?;
        let size = std::io::copy(&mut entry, &mut out)?;
        ensure!(size == entry.size() && size > 0, "Archivo incompleto en el motor.");
        #[cfg(unix)]
        if file == CLI {
            use std::os::unix::fs::PermissionsExt;
            out.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        files.push((file, size));
    }
    ensure!(files.iter().any(|(file, _)| file == CLI), "Falta sd-cli en el archivo del motor.");
    Ok(files)
}

fn remove_old(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

#[derive(PartialEq)]
pub struct Plan {
    source: ImageSource,
    pub provider: &'static str,
    model: String,
    key: String,
    ask: bool,
}

pub fn generated(item: &Artifact) -> bool {
    item.kind == ArtifactKind::Image && item.created_in.is_some()
}

pub struct Source {
    pub id: String,
    pub photo: bool,
    label: String,
    current: bool,
    parents: Vec<String>,
    content: Option<String>,
}

pub struct Catalog(Vec<Source>);

fn prefix(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

impl Catalog {
    pub fn load(brain: &Brain, conversation: &str) -> Result<Self> {
        let messages = brain.store.messages(conversation)?;
        let current = messages.iter().rposition(|m| m.role == Role::User);
        let mut entries = Vec::new();
        for (index, message) in messages.into_iter().enumerate() {
            for image in message.images {
                entries.push((
                    message.created_at,
                    Source {
                        id: image.id,
                        photo: true,
                        current: Some(index) == current,
                        label: format!("foto adjunta por el usuario · {}×{}", image.width, image.height),
                        parents: Vec::new(),
                        content: None,
                    },
                ));
            }
        }
        for item in brain.store.artifacts(conversation)?.into_iter().filter(|a| a.kind == ArtifactKind::Image) {
            let origin = if generated(&item) { "creada por Nova" } else { "mostrada por Nova" };
            entries.push((
                item.updated_at,
                Source {
                    label: format!("{origin} · «{}»", item.title),
                    id: item.id,
                    current: false,
                    photo: item.from_photo,
                    parents: item.image_sources,
                    content: Some(item.content),
                },
            ));
        }
        entries.sort_by_key(|e| e.0);
        Ok(Self(entries.into_iter().map(|e| e.1).collect()))
    }

    pub fn short<'a>(&self, id: &'a str) -> &'a str {
        if self.0.iter().any(|s| s.id != id && prefix(&s.id) == prefix(id)) {
            id
        } else {
            prefix(id)
        }
    }

    pub fn describe(&self, s: &Source) -> String {
        let mut line = format!("{} · {}", self.short(&s.id), s.label);
        if s.current {
            line.push_str(" · en este mensaje");
        }
        if !s.parents.is_empty() {
            let ids = s.parents.iter().map(|id| self.short(id)).collect::<Vec<_>>();
            line.push_str(&format!(" · a partir de {}", ids.join(", ")));
        }
        line
    }

    pub fn list(&self) -> String {
        self.0
            .iter()
            .enumerate()
            .filter(|(i, s)| s.current || i + 12 >= self.0.len())
            .map(|(_, s)| self.describe(s))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn select(&self, from: Option<&Value>) -> Result<Vec<&Source>> {
        let ids = match from {
            None => return Ok(Vec::new()),
            Some(Value::Array(ids)) if (1..=3).contains(&ids.len()) => ids.as_slice(),
            Some(id @ Value::String(_)) => std::slice::from_ref(id),
            _ => bail!("Usa de uno a tres ids en from."),
        };
        ids.iter()
            .map(|value| {
                let id = value.as_str().context("Cada id debe ser texto.")?;
                self.0.iter().find(|s| s.id == id || self.short(&s.id) == id).with_context(|| {
                    format!("No encuentro «{id}» en esta conversación. Imágenes disponibles:\n{}", self.list())
                })
            })
            .collect()
    }
}

impl Source {
    pub fn bytes(&self, brain: &Brain) -> Result<Vec<u8>> {
        match &self.content {
            None => brain.store.image(&self.id)?.context("No encuentro la foto adjunta."),
            Some(data) => Ok(STANDARD.decode(data.split_once(";base64,").context("Imagen dañada.")?.1)?),
        }
    }
}

impl Plan {
    pub fn edit_approval(&self, images: &str, prompt: &str) -> Option<(String, String)> {
        if self.source == ImageSource::Local {
            return None;
        }
        let company = if self.source == ImageSource::Gemini { "Google" } else { "OpenAI" };
        Some((
            format!("¿Envío tu foto a {company} para rediseñarla? Puede costar dinero."),
            format!(
                "Tu foto sale de este equipo y la recibe {company}. Modelo {} · unos céntimos.\n{images}\n\n{prompt}",
                self.model
            ),
        ))
    }

    pub fn approval(&self, prompt: &str, exposed: bool) -> Option<(String, String)> {
        if self.source == ImageSource::Local || (!self.ask && !exposed) {
            return None;
        }
        let defaults = ImageSettings::default();
        let price = match self.source {
            ImageSource::Openai if self.model == defaults.openai_model => "unos 0,01 $",
            ImageSource::Gemini if self.model == defaults.gemini_model => "unos 0,03 $",
            _ => "consulta su tarifa",
        };
        Some((
            format!("¿Creo esta imagen con {}? Puede costar dinero.", self.provider),
            format!("{} · {price}\n\n{prompt}", self.model),
        ))
    }
}

fn choose(brain: &Brain, settings: Settings, local: bool, supported: bool) -> Result<Plan> {
    use ImageSource::*;
    let images = settings.images;
    let engine = settings.engine;
    let source = images.source;
    if source == Local || source == Auto && local {
        ensure!(supported, "El motor local solo funciona en Windows x64 y Mac con Apple Silicon y macOS 26 o posterior.");
        ensure!(local, "Instala el motor local en Ajustes › Imágenes (gratis, 5,3 GB).");
        return Ok(Plan {
            source: Local,
            provider: "FLUX.2 klein 4B",
            key: String::new(),
            model: String::new(),
            ask: false,
        });
    }
    ensure!(
        engine.policy != EnginePolicy::Local,
        "Con «Solo local» no puedes crear imágenes en la nube. {}",
        if supported {
            "Elige e instala el motor local en Ajustes › Imágenes o cambia la política."
        } else {
            "Tu equipo no admite el motor local. Cambia la política para usar la nube."
        }
    );
    let custom = engine.openai_base_url != EngineSettings::default().openai_base_url;
    let key = |id| brain.secrets.get(id).map(|k| k.unwrap_or_default());
    let openai = if custom || source == Gemini { String::new() } else { key("openai_api_key")? };
    let gemini = if source == Openai { String::new() } else { key("gemini_api_key")? };
    let chosen = match source {
        Auto if !gemini.is_empty() && (engine.cloud_provider == CloudProvider::Gemini || openai.is_empty()) => Gemini,
        Auto if !openai.is_empty() => Openai,
        other => other,
    };
    let (provider, model, key) = match chosen {
        Gemini => ("Gemini", images.gemini_model, gemini),
        _ if custom => bail!("La dirección de OpenAI apunta a otro servidor. Su clave no sirve para crear imágenes con OpenAI. Restaura la dirección de serie y guarda una clave de OpenAI o elige otro motor."),
        Openai => ("OpenAI", images.openai_model, openai),
        _ => {
            let options = if supported {
                "tienes dos opciones: instalar el motor local (gratis, 5,3 GB) o añadir una clave de OpenAI o Gemini (de pago)."
            } else {
                "puedes añadir una clave de OpenAI o Gemini (de pago). Este equipo no admite el motor local."
            };
            let claude = if key("claude_api_key")?.is_empty() { "" } else { " Claude no crea imágenes." };
            bail!("Nova todavía no puede crear imágenes. En Ajustes › Imágenes {options}{claude}");
        }
    };
    ensure!(!key.is_empty(), "Añade una clave de {provider} en Ajustes › Imágenes (de pago).");
    ensure!(
        !model.is_empty() && model.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c)),
        "Revisa el nombre del modelo de {provider} en Ajustes › Imágenes."
    );
    Ok(Plan { source: chosen, provider, model, key, ask: !images.cloud_without_asking })
}

pub fn plan(brain: &Brain) -> Result<Plan> {
    choose(brain, brain.settings(), supported() && installed(&root(brain)), supported())
}

/// Solo falta descargar el motor local: ni está ni se ha elegido la nube.
pub fn can_install(brain: &Brain) -> bool {
    let source = brain.settings().images.source;
    supported() && !installed(&root(brain)) && matches!(source, ImageSource::Local | ImageSource::Auto)
}

pub fn installing(brain: &Brain) -> bool {
    brain.images.download.lock().unwrap().is_some()
}

pub fn status(brain: &Brain) -> Value {
    let supported = supported();
    let local = supported && installed(&root(brain));
    let choice = choose(brain, brain.settings(), local, supported);
    json!({
        "local": { "installed": local, "supported": supported,
            "downloading": brain.images.download.lock().unwrap().is_some(), "size_mb": SIZE_MB },
        "ready": choice.as_ref().ok().map(|p| p.source),
        "problem": choice.err().map(|e| e.to_string())
    })
}

struct Shape {
    references: Vec<Vec<u8>>,
    steps: u32,
    width: u32,
    height: u32,
    size: String,
    ratio: &'static str,
}

fn shape(value: &str) -> Result<Shape> {
    let (width, height, size, ratio) = match value {
        "square" => (1024, 1024, "1024x1024", "1:1"),
        "landscape" => (1216, 832, "1536x1024", "3:2"),
        "portrait" => (832, 1216, "1024x1536", "2:3"),
        _ => bail!("Elige square, landscape o portrait."),
    };
    Ok(Shape { width, height, size: size.into(), ratio, references: Vec::new(), steps: 4 })
}

fn edit_shape(format: Option<&str>, references: Vec<Vec<u8>>, local: bool) -> Result<Shape> {
    let mut result = shape(format.unwrap_or("square"))?;
    for bytes in references {
        let (jpeg, original) = crate::pictures::reference(&bytes, local)?;
        if result.references.is_empty() {
            let ratio = match format {
                Some("square") => 1.0,
                Some("landscape") => 1.5,
                Some("portrait") => 2.0 / 3.0,
                _ => original,
            };
            (result.width, result.height) = crate::pictures::edit_size(ratio);
            let (mut w, mut h) = crate::pictures::edit_size(ratio.clamp(1.0 / 3.0, 3.0));
            w = w.min(3 * h);
            h = h.min(3 * w);
            result.size = format!("{w}x{h}");
            result.ratio = [
                (1., 1., "1:1"),
                (3., 2., "3:2"),
                (2., 3., "2:3"),
                (4., 3., "4:3"),
                (3., 4., "3:4"),
                (16., 9., "16:9"),
                (9., 16., "9:16"),
            ]
            .into_iter()
            .min_by_key(|(w, h, _)| ((ratio - w / h).abs() * 1e6) as u64)
            .unwrap()
            .2;
        }
        result.references.push(jpeg);
    }
    Ok(result)
}

pub async fn create(
    brain: &Brain,
    selected: &Plan,
    prompt: &str,
    format: Option<&str>,
    references: Vec<Vec<u8>>,
    cancel: &CancellationToken,
) -> Result<Vec<u8>> {
    let stop = &brain.images.stop;
    let cancelled = async {
        tokio::select! { _ = cancel.cancelled() => (), _ = stop.cancelled() => () }
    };
    let local_engine = selected.source == ImageSource::Local;
    let format = format.map(str::to_owned);
    tokio::pin!(cancelled);
    let shape = tokio::select! {
        biased;
        _ = &mut cancelled => bail!("Cancelado"),
        result = tokio::task::spawn_blocking(move || edit_shape(format.as_deref(), references, local_engine)) => result??,
    };
    if local_engine {
        let _lock = tokio::select! {
            biased;
            _ = cancelled => bail!("Cancelado"),
            lock = brain.images.files.lock() => lock,
        };
        let dir = root(brain);
        ensure!(installed(&dir), "Instala el motor local en Ajustes › Imágenes.");
        let _loan = tokio::select! {
            _ = cancel.cancelled() => bail!("Cancelado"),
            _ = stop.cancelled() => bail!("Cancelado"),
            guard = brain.engines.lend_local() => guard?,
        };
        return local(&dir, &brain.data_dir, prompt, shape, cancel, stop).await;
    }
    ensure!(plan(brain)? == *selected, "Han cambiado tus ajustes. Vuelve a pedir la imagen.");
    let url = if selected.source == ImageSource::Openai {
        let action = if shape.references.is_empty() { "generations" } else { "edits" };
        format!("https://api.openai.com/v1/images/{action}")
    } else {
        format!("https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent", selected.model)
    };
    #[cfg(test)]
    let url = {
        let base = brain.images.endpoint.lock().unwrap().clone().context("Falta el servidor de prueba")?;
        format!("{base}{}", url::Url::parse(&url)?.path())
    };
    tokio::select! {
        biased;
        _ = cancelled => bail!("Cancelado"),
        result = timeout(Duration::from_secs(300), cloud(brain, selected, prompt, shape, &url)) =>
            result.context("Han pasado cinco minutos sin recibir la imagen.")?,
    }
}

async fn cloud(brain: &Brain, plan: &Plan, prompt: &str, shape: Shape, url: &str) -> Result<Vec<u8>> {
    let openai = plan.source == ImageSource::Openai;
    let builder = reqwest::Client::builder();
    #[cfg(test)]
    let builder = builder.no_proxy();
    let client = builder
        .timeout(Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()?;
    let request = || {
        let post = client.post(url);
        if openai {
            let mut body = json!({
                "model": plan.model, "prompt": prompt, "size": shape.size, "quality": "medium", "output_format": "png"
            });
            if !shape.references.is_empty() {
                body["images"] = Value::Array(shape.references.iter().map(|jpeg|
                    json!({"image_url":format!("data:image/jpeg;base64,{}",STANDARD.encode(jpeg))})).collect());
            }
            post.bearer_auth(&plan.key).json(&body)
        } else {
            let mut parts = vec![json!({"text":prompt})];
            parts.extend(shape.references.iter().map(|jpeg|
                json!({"inlineData":{"mimeType":"image/jpeg","data":STANDARD.encode(jpeg)}})));
            post.header("x-goog-api-key", &plan.key).json(&json!({
                "contents":[{"role":"user","parts":parts}],
                "generationConfig":{"responseModalities":["TEXT","IMAGE"],"imageConfig":{"aspectRatio":shape.ratio,"imageSize":"1K"}}
            }))
        }.send()
    };
    let mut response = request().await.map_err(|_| anyhow::anyhow!("No se pudo contactar con {}.", plan.provider))?;
    if response.status().as_u16() == 429 {
        sleep(Duration::from_secs(2)).await;
        ensure!(self::plan(brain)? == *plan, "Han cambiado tus ajustes. Vuelve a pedir la imagen.");
        response = request().await.map_err(|_| anyhow::anyhow!("No se pudo contactar con {}.", plan.provider))?;
    }
    let status = response.status();
    if openai && status.as_u16() == 403 {
        bail!("OpenAI ha denegado el acceso (403). Puede que tengas que verificar tu organización en https://platform.openai.com/settings/organization/general");
    }
    let body: Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        let reason = body["promptFeedback"]["blockReason"]
            .as_str()
            .or_else(|| body["error"]["message"].as_str())
            .unwrap_or_default()
            .replace(&plan.key, "…");
        bail!("{} ha respondido con el código {}. {reason}", plan.provider, status.as_u16());
    }
    let data = if openai {
        body["data"][0]["b64_json"].as_str().context("OpenAI no ha enviado una imagen.")?
    } else {
        let candidate = &body["candidates"][0];
        let mut parts = candidate["content"]["parts"].as_array().into_iter().flatten().filter(|p| p["thought"] != true);
        let Some(data) = parts.clone().rev().find_map(|p| p["inlineData"]["data"].as_str()) else {
            let reason = body["promptFeedback"]["blockReason"]
                .as_str()
                .or_else(|| parts.find_map(|p| p["text"].as_str()))
                .or_else(|| candidate["finishReason"].as_str())
                .unwrap_or("Sin motivo indicado");
            bail!("Gemini no ha creado la imagen. {}", reason.replace(&plan.key, "…"));
        };
        data
    };
    STANDARD.decode(data).context("La imagen recibida está dañada.")
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn local(
    dir: &Path,
    data: &Path,
    prompt: &str,
    shape: Shape,
    cancel: &CancellationToken,
    stop: &CancellationToken,
) -> Result<Vec<u8>> {
    invoke_cli(shell::command(&dir.join(CLI)), dir, data, prompt, shape, cancel, stop).await
}

async fn invoke_cli(
    mut command: tokio::process::Command,
    dir: &Path,
    data: &Path,
    prompt: &str,
    shape: Shape,
    cancel: &CancellationToken,
    stop: &CancellationToken,
) -> Result<Vec<u8>> {
    let path = data.join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&path)?;
    let temp = Temporary(path);
    let input = temp.0.join("prompt.txt");
    let output = temp.0.join("image.png");
    let log = temp.0.join("stderr.txt");
    fs::write(&input, prompt)?;
    command
        .current_dir(dir)
        .arg("--diffusion-model")
        .arg(name(MODELS[0].0))
        .arg("--llm")
        .arg(name(MODELS[1].0))
        .arg("--vae")
        .arg(name(MODELS[2].0))
        .arg("--prompt-file")
        .arg(input)
        .args([
            "--cfg-scale",
            "1.0",
            "--steps",
            &shape.steps.to_string(),
            "--sampling-method",
            "euler",
            "--offload-to-cpu",
            "--seed",
            "-1",
        ])
        .arg("-W")
        .arg(shape.width.to_string())
        .arg("-H")
        .arg(shape.height.to_string());
    for (index, jpeg) in shape.references.iter().enumerate() {
        let reference = temp.0.join(format!("ref-{index}.jpg"));
        fs::write(&reference, jpeg)?;
        command.arg("-r").arg(reference);
    }
    command.arg("-o").arg(&output);
    run(command, &log, cancel, stop).await?;
    fs::read(output).context("El motor no ha guardado la imagen.")
}

async fn run(
    mut command: tokio::process::Command,
    log: &Path,
    cancel: &CancellationToken,
    stop: &CancellationToken,
) -> Result<()> {
    ensure!(!cancel.is_cancelled() && !stop.is_cancelled(), "Cancelado");
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(fs::File::create(log)?)
        .spawn()
        .context("No se pudo iniciar sd-cli")?;
    drop(command);
    let result = tokio::select! {
        _ = cancel.cancelled() => None,
        _ = stop.cancelled() => None,
        result = timeout(Duration::from_secs(600), child.wait()) => Some(result),
    };
    let message = match result {
        Some(Ok(Ok(status))) if status.success() => return Ok(()),
        Some(Ok(Ok(status))) => format!("sd-cli ha fallado ({status})."),
        other => {
            shell::kill_tree(&mut child).await;
            match other {
                None => bail!("Cancelado"),
                Some(Err(_)) => "sd-cli ha superado los diez minutos.".into(),
                _ => "Se ha perdido el proceso de sd-cli.".into(),
            }
        }
    };
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(log)?;
    let start = file.metadata()?.len().saturating_sub(4096);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let tail = String::from_utf8_lossy(&bytes);
    let lines: Vec<_> = tail.lines().rev().take(8).collect();
    bail!("{message}\n{}", lines.into_iter().rev().collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::TestBrain;
    use crate::local_engine::LocalEngine;
    use crate::model_engine::{EngineMessage, GenerateRequest, ModelEngine, OutputFormat};
    use axum::{
        http::{HeaderMap, StatusCode},
        routing::post,
        Json, Router,
    };

    #[test]
    fn catalog_disambiguates_collisions_and_keeps_current_photos() {
        let catalog = Catalog(
            (0..15)
                .map(|i| Source {
                    id: format!("12345678-{i}"),
                    label: format!("foto {i}"),
                    photo: true,
                    current: i == 0,
                    parents: Vec::new(),
                    content: None,
                })
                .collect(),
        );
        assert_eq!(catalog.list().lines().count(), 13);
        assert!(catalog.list().contains("12345678-0 · foto 0 · en este mensaje"));
        assert!(catalog.select(Some(&json!("12345678"))).is_err());
        assert_eq!(catalog.select(Some(&json!("12345678-1"))).unwrap()[0].label, "foto 1");
    }

    #[test]
    fn providers_and_policy() {
        use ImageSource::*;
        let test = TestBrain::new(&[]);
        let brain = &test.brain;
        let mut settings = brain.settings();
        let pick = |s: &Settings, local| choose(brain, s.clone(), local, true).map(|p| p.source);
        assert!(pick(&settings, false).unwrap_err().to_string().contains("dos opciones"));
        brain.secrets.set("claude_api_key", "clave").unwrap();
        assert!(pick(&settings, false).unwrap_err().to_string().contains("Claude"));
        brain.secrets.set("openai_api_key", "clave").unwrap();
        assert_eq!(pick(&settings, false).unwrap(), Openai);
        settings.images.source = Gemini;
        assert!(pick(&settings, true).is_err());
        brain.secrets.set("gemini_api_key", "clave").unwrap();
        assert_eq!(pick(&settings, true).unwrap(), Gemini);
        let selected = choose(brain, settings.clone(), false, true).unwrap();
        assert!(selected.approval("texto", false).unwrap().1.contains("0,03 $"));
        settings.images.gemini_model = "otro".into();
        let selected = choose(brain, settings.clone(), false, true).unwrap();
        assert!(selected.approval("texto", false).unwrap().1.contains("consulta su tarifa"));
        settings.images.source = Auto;
        settings.engine.cloud_provider = CloudProvider::Gemini;
        assert_eq!(pick(&settings, false).unwrap(), Gemini);
        assert_eq!(pick(&settings, true).unwrap(), Local);
        settings.images.source = Local;
        assert!(pick(&settings, false).is_err());
        assert_eq!(pick(&settings, true).unwrap(), Local);
        settings.images.source = Openai;
        assert_eq!(pick(&settings, true).unwrap(), Openai);
        settings.engine.policy = EnginePolicy::Local;
        assert!(pick(&settings, true).is_err());
        settings.images.source = Auto;
        assert!(pick(&settings, false).is_err());
        assert_eq!(pick(&settings, true).unwrap(), Local);
        settings.engine.policy = EnginePolicy::Hybrid;
        settings.engine.openai_base_url = "https://otro.example".into();
        settings.engine.cloud_provider = CloudProvider::Openai;
        assert_eq!(pick(&settings, false).unwrap(), Gemini);
        settings.images.source = Openai;
        assert!(pick(&settings, true).unwrap_err().to_string().contains("otro servidor"));
    }

    #[tokio::test]
    async fn providers_send_exact_requests_and_never_repeat_a_server_error() {
        let test = TestBrain::new(&[]);
        let brain = &test.brain;
        brain.secrets.set("openai_api_key", "secreto").unwrap();
        brain.secrets.set("gemini_api_key", "secreto").unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let requests = calls.clone();
        let app = Router::new().route(
            "/{*path}",
            post(move |headers: HeaderMap, uri: axum::http::Uri, Json(body): Json<Value>| {
                let mut list = requests.lock().unwrap();
                list.push((headers, uri, body));
                let index = list.len();
                async move {
                    let (code, value) = match index {
                        1 | 9 => (200, json!({"data":[{"b64_json":"YWJj"}]})),
                        2 => (403, json!({})),
                        3 => (500, json!({"error":{"message":"secreto"}})),
                        4 | 10 => (
                            200,
                            json!({"candidates":[{"content":{"parts":[
                                {"inlineData":{"data":"AA=="}}, {"inlineData":{"data":"YWJj"}},
                                {"thought":true,"inlineData":{"data":"AA=="}}
                            ]}}]}),
                        ),
                        5 => (200, json!({"promptFeedback":{"blockReason":"SAFETY"}})),
                        6 => (200, json!({"candidates":[{"finishReason":"BLOCKED"}]})),
                        7 => (429, json!({})),
                        _ => (200, json!({"candidates":[{"content":{"parts":[{"text":"Rechazo"}]}}]})),
                    };
                    (StatusCode::from_u16(code).unwrap(), Json(value))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        *brain.images.endpoint.lock().unwrap() = Some(format!("http://{}", listener.local_addr().unwrap()));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let send = || async {
            create(brain, &plan(brain)?, "Búho", Some("portrait"), Vec::new(), &CancellationToken::new()).await
        };
        assert_eq!(send().await.unwrap(), b"abc");
        assert!(send().await.unwrap_err().to_string().contains("verificar"));
        let err = send().await.unwrap_err().to_string();
        assert!(err.contains("500") && !err.contains("secreto"));
        assert_eq!(calls.lock().unwrap().len(), 3);
        brain.settings.write().unwrap().images.source = ImageSource::Gemini;
        assert_eq!(send().await.unwrap(), b"abc");
        for reason in ["SAFETY", "BLOCKED", "Rechazo"] {
            assert!(send().await.unwrap_err().to_string().contains(reason));
        }
        let png = crate::pictures::testing::png(40, 30, [1, 2, 3, 255]);
        let jpeg = STANDARD.encode(crate::pictures::reference(&png, false).unwrap().0);
        for source in [ImageSource::Openai, ImageSource::Gemini] {
            brain.settings.write().unwrap().images.source = source;
            let selected = plan(brain).unwrap();
            create(brain, &selected, "Editar", None, vec![png.clone(), png.clone()], &CancellationToken::new())
                .await
                .unwrap();
        }
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 10);
        assert_eq!(calls[8].1.path(), "/v1/images/edits");
        let url = format!("data:image/jpeg;base64,{jpeg}");
        assert_eq!(
            calls[8].2,
            json!({"model":"gpt-image-2.6-flare","prompt":"Editar","quality":"medium",
            "output_format":"png","size":"1152x864","images":[{"image_url":url},{"image_url":url}]})
        );
        let part = json!({"inlineData":{"mimeType":"image/jpeg","data":jpeg}});
        assert_eq!(
            calls[9].2,
            json!({"contents":[{"role":"user","parts":[{"text":"Editar"},part,part]}],
            "generationConfig":{"responseModalities":["TEXT","IMAGE"],"imageConfig":{"aspectRatio":"4:3","imageSize":"1K"}}})
        );
        assert_eq!(calls[0].0["authorization"], "Bearer secreto");
        assert_eq!(calls[0].1.path(), "/v1/images/generations");
        assert_eq!(
            calls[0].2,
            json!({"model":"gpt-image-2.6-flare","prompt":"Búho","quality":"medium","size":"1024x1536","output_format":"png"})
        );
        assert_eq!(calls[3].0["x-goog-api-key"], "secreto");
        assert_eq!(calls[3].1.path(), "/v1beta/models/gemini-nano-banana-3:generateContent");
        assert_eq!(
            calls[3].2,
            json!({"contents":[{"role":"user","parts":[{"text":"Búho"}]}],
            "generationConfig":{"responseModalities":["TEXT","IMAGE"],"imageConfig":{"aspectRatio":"2:3","imageSize":"1K"}}})
        );
    }

    #[tokio::test]
    async fn installation_needs_every_file_and_deletion_waits_for_generation() {
        let test = TestBrain::new(&[]);
        let dir = root(&test.brain);
        fs::create_dir(&dir).unwrap();
        let mut files = vec![(CLI, 1)];
        files.extend(MODELS.iter().map(|(url, _)| (name(url), 1)));
        for (file, _) in &files {
            fs::write(dir.join(file), [1]).unwrap();
        }
        assert!(!installed(&dir));
        fs::write(dir.join(TAG), serde_json::to_vec(&files).unwrap()).unwrap();
        assert!(installed(&dir));
        let lock = test.brain.images.files.lock().await;
        assert!(delete(&test.brain).is_err());
        assert!(timeout(Duration::from_millis(20), test.brain.images.files.lock()).await.is_err());
        drop(lock);
        fs::write(dir.join(CLI), []).unwrap();
        assert!(!installed(&dir));
        delete(&test.brain).unwrap();
        assert!(!dir.exists());
    }

    /// Con `NOVA_TEST_MODELS`, una carpeta con los tres modelos ya descargados,
    /// comprueba además que copiarlos ahorra la descarga.
    #[tokio::test]
    #[ignore = "descarga 5,3 GB"]
    async fn a_real_installation_downloads_checks_and_unpacks_everything() -> Result<()> {
        let test = TestBrain::new(&[]);
        let dir = root(&test.brain);
        if let Ok(models) = std::env::var("NOVA_TEST_MODELS") {
            fs::create_dir_all(&dir)?;
            for (url, _) in MODELS {
                fs::copy(Path::new(&models).join(name(url)), dir.join(name(url)))?;
            }
        }
        let start = std::time::Instant::now();
        install(&test.brain, &dir, &CancellationToken::new()).await?;
        println!("Instalado en {:.0} s", start.elapsed().as_secs_f32());
        assert!(installed(&dir) && !dir.join(PROGRAM.0).exists());
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            println!("{:>12} {}", entry.metadata()?.len(), entry.file_name().to_string_lossy());
        }
        if let Ok(output) = std::env::var("NOVA_TEST_OUTPUT") {
            fs::create_dir_all(&output)?;
            for (url, _) in MODELS {
                fs::copy(dir.join(name(url)), Path::new(&output).join(name(url)))?;
            }
        }
        Ok(())
    }

    #[test]
    fn older_macs_are_told_before_downloading() {
        assert!(recent_enough("26.0\n") && recent_enough("27.1.2"));
        assert!(!recent_enough("15.7") && !recent_enough(""));
    }

    #[test]
    fn zip_cannot_escape() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().join("images");
        fs::create_dir(&dir).unwrap();
        let mut zip = zip::ZipWriter::new(fs::File::create(dir.join(PROGRAM.0)).unwrap());
        zip.start_file("../fuera", zip::write::SimpleFileOptions::default()).unwrap();
        drop(zip.finish().unwrap());
        assert!(unpack(&dir).is_err());
        assert!(!folder.path().join("fuera").exists());
    }

    fn request() -> GenerateRequest {
        GenerateRequest {
            system: "Responde en español.".into(),
            messages: vec![EngineMessage::user("¿Cuánto es dos más dos?")],
            max_tokens: 200,
            format: OutputFormat::Text,
            meter: Default::default(),
        }
    }

    #[tokio::test]
    async fn local_references_are_jpeg_and_removed() {
        let data = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        #[cfg(windows)]
        let mut command = shell::command(Path::new("cmd.exe"));
        #[cfg(windows)]
        {
            fs::write(dir.path().join("edit.cmd"), "@echo off\r\n:next\r\nif \"%1\"==\"-r\" goto refs\r\nif \"%1\"==\"-o\" exit /b 1\r\nshift\r\ngoto next\r\n:refs\r\nif not exist %2 exit /b 2\r\nif not \"%3\"==\"-r\" exit /b 3\r\nif not \"%5\"==\"-o\" exit /b 4\r\ncopy /b %4 %6 >nul\r\n").unwrap();
            command.args(["/d", "/c", r".\edit.cmd"]);
        }
        #[cfg(unix)]
        let mut command = shell::command(Path::new("/bin/sh"));
        #[cfg(unix)]
        command.args(["-c",r#"while [ "$1" != "-r" ]; do shift || exit 1; done; test -f "$2" && test "$3" = "-r" && test "$5" = "-o" && cp "$4" "$6""#,"edit"]);
        let png = crate::pictures::testing::png(80, 60, [23, 45, 67, 255]);
        let mut jpeg = crate::pictures::reference(&png, false).unwrap().0;
        jpeg.splice(
            2..2,
            b"\xff\xe1\x00\x22Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0"
                .iter()
                .copied(),
        );
        let shape = edit_shape(None, vec![jpeg.clone(), jpeg], true).unwrap();
        assert_eq!((shape.width, shape.height), (864, 1152));
        let result = invoke_cli(command, dir.path(), data.path(), "Foto", shape, &cancel, &cancel).await.unwrap();
        assert!(result.starts_with(&[255, 216]));
        assert!(!result.windows(4).any(|w| w == b"Exif"));
        let image = image::load_from_memory(&result).unwrap();
        assert_eq!((image.width(), image.height()), (864, 1152));
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn fake_cli_reads_utf8_and_leaves_no_temporary_files() {
        let data = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        #[cfg(windows)]
        let mut command = shell::command(Path::new("cmd.exe"));
        #[cfg(windows)]
        {
            fs::write(dir.path().join("fake.cmd"), "@echo off\r\nset input=%8\r\n:next\r\nif \"%1\"==\"-o\" goto save\r\nshift\r\ngoto next\r\n:save\r\ncopy /b %input% %2 >nul\r\n").unwrap();
            command.args(["/d", "/c", r".\fake.cmd"]);
        }
        #[cfg(unix)]
        let mut command = shell::command(Path::new("/bin/sh"));
        #[cfg(unix)]
        command.args(["-c", r#"input="$8"; while [ "$1" != "-o" ]; do shift; done; cp "$input" "$2""#, "fake"]);
        let prompt = "Un búho y una cigüeña";
        let result =
            invoke_cli(command, dir.path(), data.path(), prompt, shape("landscape").unwrap(), &cancel, &cancel)
                .await
                .unwrap();
        assert_eq!(result, prompt.as_bytes());
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn loan_blocks_chat_until_failure_or_cancellation() {
        let folder = tempfile::tempdir().unwrap();
        // Existe, pero no es un modelo: contestar falla sin tumbar el hilo.
        let model = folder.path().join("modelo.gguf");
        fs::write(&model, "no es un modelo").unwrap();
        let mut settings = Settings::default();
        settings.engine.model_path = model.display().to_string();
        let engine = LocalEngine::start(Arc::new(std::sync::RwLock::new(settings)), Arc::new(|| {})).unwrap();
        for mode in ["error", "cancelar", "cerrar"] {
            let loan = engine.lend().await.unwrap();
            let answer = engine.generate(request(), None, CancellationToken::new());
            tokio::pin!(answer);
            assert!(timeout(Duration::from_millis(50), &mut answer).await.is_err());
            let cancel = CancellationToken::new();
            let stop = CancellationToken::new();
            let signal = if mode == "cerrar" { stop.clone() } else { cancel.clone() };
            #[cfg(windows)]
            let mut fake = shell::command(Path::new("cmd.exe"));
            #[cfg(windows)]
            {
                fs::write(folder.path().join("error.cmd"), "@echo fallo 1>&2\r\n@exit /b 7\r\n").unwrap();
                fs::write(folder.path().join("espera.cmd"), "@ping -n 30 127.0.0.1\r\n").unwrap();
                fake.current_dir(folder.path());
            }
            #[cfg(windows)]
            fake.args(["/d", "/c", if mode == "error" { r".\error.cmd" } else { r".\espera.cmd" }]);
            #[cfg(unix)]
            let mut fake = shell::command(Path::new("/bin/sh"));
            #[cfg(unix)]
            fake.args(["-c", if mode == "error" { "echo fallo >&2; exit 7" } else { "sleep 30" }]);
            if mode != "error" {
                tokio::spawn(async move {
                    sleep(Duration::from_millis(150)).await;
                    signal.cancel();
                });
            }
            let log = folder.path().join("log");
            let work = async move {
                let _guard = loan;
                run(fake, &log, &cancel, &stop).await
            };
            let error = timeout(Duration::from_secs(5), work).await.unwrap().unwrap_err().to_string();
            assert!(error.contains(if mode == "error" { "fallo" } else { "Cancelado" }), "{error}");
            let _ = timeout(Duration::from_secs(5), answer).await.unwrap();
            timeout(Duration::from_secs(2), engine.unload()).await.unwrap();
        }
    }

    #[cfg(feature = "local-llm")]
    #[tokio::test]
    #[ignore = "necesita el modelo de chat y el motor de imágenes"]
    async fn a_real_model_creates_images_and_resumes_chat() -> Result<()> {
        let (dir, out, engine) = loaded_engine().await?;
        let cancel = CancellationToken::new();
        for (format, prompt) in [
            ("square", "Un búho sobre una rama nevada al amanecer, fotografía de naturaleza."),
            ("landscape", "Un valle entre montañas con un río y un cielo azul, acuarela."),
            ("portrait", "Cartel ilustrado de una cafetería con el texto grande y legible «CAFÉ DE DÍA»."),
        ] {
            let shape = shape(format)?;
            let start = std::time::Instant::now();
            let loan = engine.lend().await?;
            let expected = (shape.width, shape.height);
            let result = local(&dir, &out, prompt, shape, &cancel, &cancel).await;
            drop(loan);
            println!("{format}: {:.2} s", start.elapsed().as_secs_f32());
            let bytes = result?;
            fs::write(out.join(format!("{format}.png")), &bytes)?;
            let picture = crate::pictures::prepare(&bytes)?;
            assert_eq!((picture.width, picture.height), expected);
        }
        check_chat(&engine).await
    }

    #[cfg(feature = "local-llm")]
    async fn loaded_engine() -> Result<(PathBuf, PathBuf, LocalEngine)> {
        let dir = std::path::absolute(std::env::var("NOVA_TEST_IMAGES")?)?;
        let out = PathBuf::from(std::env::var("NOVA_TEST_OUTPUT")?);
        fs::create_dir_all(&out)?;
        let out = std::path::absolute(out)?;
        let mut settings = Settings::default();
        settings.engine.model_path = std::env::var("NOVA_TEST_MODEL")?;
        settings.engine.mmproj_path = std::env::var("NOVA_TEST_MMPROJ")?;
        let engine = LocalEngine::start(Arc::new(std::sync::RwLock::new(settings)), Arc::new(|| {}))?;
        check_chat(&engine).await?;
        Ok((dir, out, engine))
    }

    #[cfg(feature = "local-llm")]
    async fn check_chat(engine: &LocalEngine) -> Result<()> {
        let answer = engine.generate(request(), None, CancellationToken::new()).await?;
        println!("Chat: {answer}");
        ensure!(!answer.trim().is_empty(), "El chat no ha contestado.");
        Ok(())
    }

    #[cfg(feature = "local-llm")]
    #[tokio::test]
    #[ignore = "necesita el modelo de chat, el motor local y NOVA_TEST_PHOTO"]
    async fn a_real_model_redesigns_a_room() -> Result<()> {
        let (dir, out, engine) = loaded_engine().await?;
        let cancel = CancellationToken::new();
        let original = fs::read(std::env::var("NOVA_TEST_PHOTO")?)?;
        crate::pictures::decode(&original)?.save(out.join("original.png"))?;
        let steps = std::env::var("NOVA_TEST_STEPS").unwrap_or_else(|_| "4".into()).parse::<u32>()?;
        let mut warm = None;
        let keep = "Edita la fotografía de referencia. Conserva exactamente encuadre, perspectiva, paredes, techo, ventanas, puertas, proporciones y distribución. Mantén cada abertura en su sitio y el punto de vista de la cámara. Resultado fotográfico realista.";
        for (name, change) in [
            ("01-nordico","Redecora esta habitación en estilo nórdico luminoso. Sustituye los muebles por piezas de roble claro y un sofá de lino crudo. Usa textiles grises, una alfombra de lana, decoración sencilla y luz natural suave."),
            ("02-calido","Haz otra propuesta nórdica más cálida. Cambia los muebles por piezas de madera color miel y un sofá de lino arena. Añade cojines terracota, una manta de punto y lámparas de luz cálida."),
            ("03-sofa-verde","Cambia únicamente el sofá por uno de tapicería verde bosque del mismo tamaño y en el mismo sitio. Conserva todos los demás muebles, textiles, colores, luz y decoración sin cambios."),
        ] {
            let start = std::time::Instant::now();
            let source = if name == "03-sofa-verde" {
                warm.take().context("Falta la segunda versión")?
            } else {
                original.clone()
            };
            let mut shape = edit_shape(None, vec![source], true)?;
            shape.steps = steps;
            let loan = engine.lend().await?;
            let result = local(&dir, &out, &format!("{keep} {change}"), shape, &cancel, &cancel).await;
            drop(loan);
            let bytes = result?;
            println!("{name} ({steps} pasos): {:.2} s",start.elapsed().as_secs_f32());
            fs::write(out.join(format!("{name}.png")), &bytes)?;
            if name == "02-calido" {
                warm = Some(bytes);
            }
            check_chat(&engine).await?;
        }
        Ok(())
    }
}

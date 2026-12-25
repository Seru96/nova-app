//! Buscador de modelos GGUF en Hugging Face.
//!
//! La lista se pide en cada búsqueda, así que los modelos nuevos aparecen sin
//! actualizar Nova. Solo se enseñan los que entiende el llama.cpp incluido.

use crate::downloads;
use crate::llama_support;
use crate::placement::{Fit, Memory, ModelSize};
use anyhow::{bail, ensure, Context, Result};
use futures_util::StreamExt;
use reqwest::header::RANGE;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::Path;
use url::Url;

pub const HUB: &str = "https://huggingface.co";
const RESULTS: usize = 60;
/// Los metadatos que interesan van antes del vocabulario, al principio.
const HEADER_BYTES: usize = 1 << 20;
/// Hasta aquí se busca la tabla que se lee del disco, tras el vocabulario.
const MAX_HEADER_BYTES: usize = 64 << 20;
/// Tamaño desde el que llama.cpp deja esa tabla en el disco.
const LAZY_TABLE: u64 = 4 * GB;
const GB: u64 = 1 << 30;

// ----------------------------------------------------------------- Equipo ---

/// Lo que limita qué modelos se pueden usar en este equipo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Hardware {
    #[serde(flatten)]
    pub memory: Memory,
    /// Espacio libre donde se guardan los modelos.
    pub disk_free: u64,
}

/// Bloquea: consulta los discos.
pub fn disk_free(folder: &Path) -> u64 {
    // La carpeta puede no existir aún: vale el disco del que colgará.
    sysinfo::Disks::new_with_refreshed_list()
        .iter()
        .filter(|disk| folder.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().as_os_str().len())
        .map_or(0, |disk| disk.available_space())
}

// --------------------------------------------------------------- Búsqueda ---

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Trending,
    Downloads,
    Newest,
}

impl Sort {
    fn key(self) -> &'static str {
        match self {
            Self::Trending => "trendingScore",
            Self::Downloads => "downloads",
            Self::Newest => "createdAt",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HubModel {
    id: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    likes: u64,
    created_at: Option<String>,
    /// `false`, `"auto"` o `"manual"`.
    #[serde(default)]
    gated: serde_json::Value,
    #[serde(rename = "pipeline_tag")]
    pipeline_tag: Option<String>,
    gguf: Option<HubGguf>,
}

#[derive(Debug, Deserialize)]
struct HubGguf {
    /// Número de parámetros.
    total: Option<u64>,
    architecture: Option<String>,
    context_length: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct Found {
    pub repo: String,
    pub name: String,
    pub author: String,
    pub parameters: Option<u64>,
    pub context_length: Option<u64>,
    pub mixture: bool,
    pub vision: bool,
    pub downloads: u64,
    pub likes: u64,
    pub created_at: Option<String>,
    /// Con una cuantización de 4 bits, si se conoce el número de parámetros.
    pub fit: Option<Fit>,
}

#[derive(Debug, Serialize)]
pub struct SearchReply {
    pub hardware: Hardware,
    pub results: Vec<Found>,
    /// Descartados porque Nova no puede usarlos.
    pub unsupported: usize,
    /// Descartados porque no caben en este equipo.
    pub too_big: usize,
}

pub async fn search(http: &Client, hub: &str, text: &str, sort: Sort, hardware: Hardware) -> Result<SearchReply> {
    let mut url = Url::parse(hub)?.join("/api/models")?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("filter", "gguf").append_pair("sort", sort.key()).append_pair("direction", "-1");
        query.append_pair("limit", &RESULTS.to_string());
        if !text.trim().is_empty() {
            query.append_pair("search", text.trim());
        }
        for field in ["gguf", "downloads", "likes", "createdAt", "gated", "pipeline_tag"] {
            query.append_pair("expand[]", field);
        }
    }
    let models: Vec<HubModel> = get_json(http, url).await?;
    let mut reply = SearchReply { hardware, results: Vec::new(), unsupported: 0, too_big: 0 };
    for model in models {
        match describe(model, &hardware) {
            None => reply.unsupported += 1,
            Some(found) if found.fit == Some(Fit::TooBig) => reply.too_big += 1,
            Some(found) => reply.results.push(found),
        }
    }
    Ok(reply)
}

fn describe(model: HubModel, hardware: &Hardware) -> Option<Found> {
    let gguf = model.gguf?;
    let architecture = gguf.architecture?;
    let restricted = !matches!(model.gated, serde_json::Value::Null | serde_json::Value::Bool(false));
    let task = model.pipeline_tag.as_deref();
    let chats = matches!(
        task,
        None | Some("text-generation" | "image-text-to-text" | "any-to-any" | "conversational" | "text2text-generation")
    );
    if restricted || !chats || !llama_support::can_chat(&architecture) {
        return None;
    }
    let (author, name) = model.id.split_once('/')?;
    let mixture = is_mixture(name, &architecture);
    let parameters = gguf.total.filter(|total| is_plausible(*total, name));
    let fit = parameters.and_then(|total| estimate(total, &architecture, hardware.memory));
    Some(Found {
        name: display_name(name),
        author: author.to_string(),
        parameters,
        context_length: gguf.context_length,
        mixture,
        vision: matches!(task, Some("image-text-to-text" | "any-to-any")),
        downloads: model.downloads,
        likes: model.likes,
        created_at: model.created_at,
        fit,
        repo: model.id,
    })
}

/// Hugging Face cuenta los parámetros de un solo archivo, que a veces es una
/// parte pequeña o un accesorio. El tamaño del nombre lo delata: «35B».
fn is_plausible(total: u64, name: &str) -> bool {
    let named = name.split(['-', '_', ' ']).filter_map(|word| {
        let billions: f64 = word.strip_suffix(['B', 'b'])?.parse().ok()?;
        (billions.is_finite() && billions > 0.0).then_some(billions)
    });
    match named.reduce(f64::max) {
        Some(billions) => total as f64 > billions * 0.5e9,
        None => total > 300_000_000,
    }
}

/// Con lo único que da la búsqueda: el número de parámetros. `None` si hay que
/// abrir el modelo para saberlo.
fn estimate(parameters: u64, architecture: &str, memory: Memory) -> Option<Fit> {
    let fit = |hundredths: u64| memory.fit(ModelSize { weights: parameters / 100 * hundredths, ..ModelSize::default() });
    // Bytes por parámetro: 0,6 con 4 bits y 0,35 con lo mínimo aceptable.
    match fit(60) {
        Fit::TooBig if llama_support::DISK_TABLES.contains(&architecture) => None,
        Fit::TooBig => Some(fit(35)),
        fit => Some(fit),
    }
}

/// «Qwen4-35B-A3B-GGUF» se enseña como «Qwen4 35B A3B».
fn display_name(repo_name: &str) -> String {
    let lower = repo_name.to_ascii_lowercase();
    let end = lower.strip_suffix("gguf").map_or(repo_name.len(), str::len);
    repo_name[..end].trim_end_matches(['-', '_', '.']).replace(['-', '_'], " ")
}

/// Antes de leer el archivo solo el nombre delata una mezcla de expertos:
/// «A3B» son los parámetros activos y «8x7B», los expertos.
fn is_mixture(name: &str, architecture: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let named = name.to_ascii_lowercase().split(['-', '_', ' ']).any(|word| {
        let Some(size) = word.strip_suffix('b') else { return word == "moe" };
        size.strip_prefix('a').is_some_and(|active| active.split('.').all(digits))
            || size.split_once('x').is_some_and(|(experts, each)| digits(experts) && digits(each))
    });
    named || architecture.contains("moe") || architecture == "gpt-oss"
}

async fn get_json<T: serde::de::DeserializeOwned>(http: &Client, url: Url) -> Result<T> {
    let response = http
        .get(url)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|error| error.without_url())
        .context("No se pudo consultar Hugging Face. Comprueba la conexión a internet")?;
    match response.status() {
        StatusCode::TOO_MANY_REQUESTS => bail!("Hugging Face ha limitado las consultas. Espera unos minutos."),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
            bail!("Ese modelo ya no está disponible en Hugging Face.")
        }
        status if !status.is_success() => bail!("Hugging Face ha respondido {status}."),
        _ => {}
    }
    response.json().await.map_err(|error| error.without_url()).context("Hugging Face ha dado una respuesta inesperada")
}

// --------------------------------------------------------------- Archivos ---

#[derive(Debug, Deserialize)]
struct TreeEntry {
    #[serde(rename = "type")]
    kind: String,
    path: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Variant {
    /// Ruta del primer archivo dentro del repositorio.
    pub id: String,
    /// Cuantización: «Q4_K_M», «UD-IQ4_XS»…
    pub name: String,
    /// Todo lo que se descarga, con el proyector de visión.
    pub size_bytes: u64,
    /// Parte que no ocupa memoria: se lee del disco según hace falta.
    pub on_disk_bytes: u64,
    pub fit: Fit,
    /// No queda sitio en el disco.
    pub no_space: bool,
    pub recommended: bool,
    #[serde(skip)]
    pub files: Vec<RemoteFile>,
}

#[derive(Debug, Serialize)]
pub struct Details {
    pub repo: String,
    pub name: String,
    pub vision: bool,
    pub mixture: bool,
    pub context_length: Option<u64>,
    pub hardware: Hardware,
    /// Por qué no funcionaría en esta versión de Nova.
    pub problem: Option<String>,
    /// Por qué se descargaría sin visión, si el modelo la ofrece.
    pub vision_problem: Option<String>,
    /// De mayor a menor tamaño.
    pub variants: Vec<Variant>,
    #[serde(skip)]
    pub projector: Option<RemoteFile>,
}

pub fn check_repo(repo: &str) -> Result<()> {
    let valid = |part: &str| {
        !part.is_empty()
            && !part.starts_with('.')
            && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    ensure!(
        repo.split_once('/').is_some_and(|(owner, name)| valid(owner) && valid(name)),
        "El nombre del modelo no es válido."
    );
    Ok(())
}

pub fn file_url(hub: &str, repo: &str, path: &str) -> Result<Url> {
    check_repo(repo)?;
    let mut url = Url::parse(hub)?;
    url.path_segments_mut()
        .map_err(|()| anyhow::anyhow!("dirección de Hugging Face no válida"))?
        .extend(repo.split('/'))
        .extend(["resolve", "main"])
        .extend(path.split('/'));
    Ok(url)
}

/// Versiones descargables de un repositorio. Lee la cabecera de una de ellas
/// para comprobar que llama.cpp la entiende.
pub async fn details(http: &Client, hub: &str, repo: &str, hardware: Hardware) -> Result<Details> {
    check_repo(repo)?;
    let mut url = Url::parse(hub)?.join(&format!("/api/models/{repo}/tree/main"))?;
    url.set_query(Some("recursive=true"));
    let tree: Vec<TreeEntry> = get_json(http, url).await?;
    let (groups, mut projector) = group_files(tree);
    // Todas las versiones comparten vocabulario y arquitectura. Se lee una de 4
    // bits, la más habitual, porque también da el peso de la tabla del disco.
    let sample = groups
        .iter()
        .min_by_key(|(name, files)| (quant_bits(name) != Some(4), total(files)))
        .map(|(_, files)| files)
        .context("Este modelo no tiene archivos que Nova pueda usar.")?;
    let first = &sample[0];
    let header = read_header(http, file_url(hub, repo, &first.path)?, first.size, false).await?;
    ensure!(!header.architecture.is_empty(), "El modelo no indica su arquitectura.");
    let mut table = header.table_bytes;
    if has_disk_table(&header.architecture) {
        // En los modelos en partes, la tabla suele ir sola en la última.
        for part in sample[1..].iter().rev() {
            if table > 0 {
                break;
            }
            table = read_header(http, file_url(hub, repo, &part.path)?, part.size, true).await?.table_bytes;
        }
    }
    let name = repo.split_once('/').map_or(repo, |(_, name)| name);
    let mixture = header.experts.map_or_else(|| is_mixture(name, &header.architecture), |experts| experts > 0);
    let mut vision_problem = None;
    if let Some(file) = &projector {
        vision_problem = read_header(http, file_url(hub, repo, &file.path)?, file.size, false).await?.vision_problem();
    }
    // Descargarlo no serviría de nada: el modelo funciona igual con texto.
    if vision_problem.is_some() {
        projector = None;
    }
    let extra = projector.as_ref().map_or(0, |file| file.size);
    let mut variants: Vec<Variant> = groups
        .into_iter()
        .map(|(name, files)| {
            let weights = total(&files);
            let size_bytes = weights + extra;
            // Con más bits la tabla puede pesar más: así la estimación es prudente.
            let on_disk = if table > LAZY_TABLE { table.min(weights) } else { 0 };
            Variant {
                id: files[0].path.clone(),
                name,
                size_bytes,
                on_disk_bytes: on_disk,
                fit: hardware.memory.fit(ModelSize { weights, on_disk, vision: extra }),
                no_space: size_bytes + GB > hardware.disk_free,
                recommended: false,
                files,
            }
        })
        .collect();
    variants.sort_by_key(|variant| Reverse(variant.size_bytes));
    if let Some(best) = recommend(&variants) {
        variants[best].recommended = true;
    }
    Ok(Details {
        repo: repo.to_string(),
        name: display_name(name),
        vision: projector.is_some(),
        mixture,
        context_length: header.context_length,
        hardware,
        problem: header.problem(),
        vision_problem,
        variants,
        projector,
    })
}

fn total(files: &[RemoteFile]) -> u64 {
    files.iter().map(|file| file.size).sum()
}

/// Junta las partes de cada versión y aparta el proyector de visión.
fn group_files(tree: Vec<TreeEntry>) -> (BTreeMap<String, Vec<RemoteFile>>, Option<RemoteFile>) {
    // Clave: ruta sin el número de parte. Valor: partes esperadas y archivos.
    let mut found: BTreeMap<String, (usize, Vec<RemoteFile>)> = BTreeMap::new();
    let mut projectors = Vec::new();
    for entry in tree {
        let lower = entry.path.to_ascii_lowercase();
        let file_name = lower.rsplit('/').next().unwrap_or_default();
        if entry.kind != "file" || !file_name.ends_with(".gguf") {
            continue;
        }
        let file = RemoteFile { size: entry.size, path: entry.path };
        if file_name.contains("mmproj") {
            projectors.push(file);
            continue;
        }
        // Matrices de cuantización y borradores: no son el modelo.
        if ["imatrix", "draft", "mtp-", "-mtp.", "dflash", "eagle", "lora"].iter().any(|word| file_name.contains(word)) {
            continue;
        }
        let stem = &file.path[..file.path.len() - ".gguf".len()];
        let (key, parts) = split_part(stem);
        found.entry(key.to_string()).or_insert_with(|| (parts, Vec::new())).1.push(file);
    }
    // Una versión a la que le faltan partes no se puede cargar.
    found.retain(|_, (parts, files)| files.len() == *parts);
    // Si las versiones indican su cuantización, lo demás son accesorios.
    if found.keys().any(|key| names_format(base_name(key))) {
        found.retain(|key, _| names_format(base_name(key)));
    }
    let prefix = common_prefix(found.keys().map(|key| base_name(key)));
    let mut groups = BTreeMap::new();
    for (key, (_, mut files)) in found {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let short = base_name(&key)[prefix..].trim_start_matches(['-', '_', '.']);
        let name = if short.is_empty() { base_name(&key) } else { short }.to_string();
        // Dos carpetas pueden repetir nombre: entonces se usa la ruta.
        let name = if groups.contains_key(&name) { key } else { name };
        groups.insert(name, files);
    }
    // F16 funciona en todas las gráficas; BF16 no.
    let projector = projectors.into_iter().min_by_key(|file| {
        let name = file.path.to_ascii_lowercase();
        let half = name.contains("f16") && !name.contains("bf16");
        (!half, name.contains("f32"), file.path.len())
    });
    (groups, projector)
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// «modelo-00001-of-00003» es una de tres partes de «modelo».
pub(crate) fn split_part(stem: &str) -> (&str, usize) {
    let parsed = stem.rsplit_once("-of-").and_then(|(rest, count)| {
        let (name, part) = rest.rsplit_once('-')?;
        part.parse::<usize>().ok()?;
        Some((name, count.parse::<usize>().ok()?))
    });
    parsed.unwrap_or((stem, 1))
}

/// Longitud de lo que comparten todos los nombres, cortado tras un separador.
fn common_prefix<'a>(names: impl Iterator<Item = &'a str>) -> usize {
    let names: Vec<&str> = names.collect();
    let Some(first) = names.first() else { return 0 };
    let position = |name: &str| first.bytes().zip(name.bytes()).take_while(|(a, b)| a == b).count();
    if names.len() == 1 {
        // Con una sola versión, la cuantización empieza en la última «-Q4…».
        let lower = first.to_ascii_lowercase();
        return ["-ud-", "-q", "-iq", "-bf16", "-f16", ".q", ".iq", ".f16"]
            .iter()
            .filter_map(|mark| lower.rfind(mark))
            .min()
            .map_or(0, |start| start + 1);
    }
    let shared = names.iter().map(|name| position(name)).min().unwrap_or(0);
    first.as_bytes()[..shared].iter().rposition(|byte| matches!(byte, b'-' | b'_' | b'.')).map_or(0, |last| last + 1)
}

/// El nombre dice cómo están guardados los números: «Q4_K_M», «BF16», «NVFP4»…
fn names_format(name: &str) -> bool {
    name.to_ascii_uppercase().split(['-', '_', '.']).any(|word| {
        let kind = word.trim_end_matches(|c: char| c.is_ascii_digit());
        kind.len() < word.len() && matches!(kind, "Q" | "IQ" | "TQ" | "F" | "BF" | "FP" | "NVFP" | "MXFP")
    })
}

/// Bits por parámetro según el nombre: 4 en «Q4_K_M» y en «UD-IQ4_XS».
fn quant_bits(name: &str) -> Option<u32> {
    let name = name.to_ascii_uppercase();
    name.split(['-', '_', '.']).find_map(|word| {
        let digits = word.strip_prefix("IQ").or_else(|| word.strip_prefix('Q'))?;
        digits.chars().next()?.to_digit(10)
    })
}

/// La mayor que quepa en la gráfica sin pasar de 6 bits, que ya no mejora de
/// forma apreciable. Si ninguna cabe con al menos 4 bits, la que mejor reparta.
fn recommend(variants: &[Variant]) -> Option<usize> {
    let pick = |fits: &[Fit], bits: std::ops::RangeInclusive<u32>| {
        variants.iter().position(|variant| {
            fits.contains(&variant.fit)
                && !variant.no_space
                && quant_bits(&variant.name).is_some_and(|found| bits.contains(&found))
        })
    };
    let slower = [Fit::Shared, Fit::Cpu];
    pick(&[Fit::Gpu], 4..=6)
        .or_else(|| pick(&slower, 4..=4))
        .or_else(|| pick(&slower, 5..=6))
        .or_else(|| pick(&[Fit::Gpu], 2..=3))
        .or_else(|| pick(&slower, 2..=3))
        .or_else(|| variants.iter().position(|variant| variant.fit != Fit::TooBig && !variant.no_space))
}

// --------------------------------------------------------------- Cabecera ---

#[derive(Debug, Default, PartialEq, Eq)]
struct Header {
    architecture: String,
    experts: Option<u64>,
    context_length: Option<u64>,
    tokenizer: Option<String>,
    pre_tokenizer: Option<String>,
    /// Tipo de proyector, en los archivos `mmproj`.
    projector: Option<String>,
    /// `general.type`: «model», «adapter», «mmproj»…
    kind: Option<String>,
    embedding_length: Option<u64>,
    /// Peso de `per_layer_token_embd`.
    table_bytes: u64,
    /// Se han podido leer también los tensores.
    complete: bool,
}

impl Header {
    fn problem(&self) -> Option<String> {
        if !llama_support::can_chat(&self.architecture) {
            return Some(format!("Nova aún no admite este tipo de modelo ({}).", self.architecture));
        }
        let tokenizer = self.tokenizer.as_deref()?;
        let pre = self.pre_tokenizer.as_deref();
        (!llama_support::knows_tokenizer(tokenizer, pre)).then(|| {
            format!("Este modelo necesita una versión más nueva de Nova (tokenizador {}).", pre.unwrap_or(tokenizer))
        })
    }
}

impl Header {
    fn vision_problem(&self) -> Option<String> {
        let kind = self.projector.as_deref()?;
        (!llama_support::PROJECTORS.contains(&kind)).then(|| {
            format!("No podrá ver imágenes: su archivo de visión es de un tipo que esta versión de Nova aún no conoce ({kind}).")
        })
    }
}

/// Por qué llama.cpp no podría cargar un archivo `mmproj` ya descargado. Un
/// archivo ilegible no se juzga aquí: lo hará llama.cpp.
pub fn projector_problem(path: &Path) -> Option<String> {
    read_file_header(path).ok()?.vision_problem()
}

fn read_file_header(path: &Path) -> Result<Header> {
    use std::io::Read;
    let file = std::fs::File::open(path).context("Nova no puede abrir este archivo.")?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    file.take(HEADER_BYTES as u64).read_to_end(&mut bytes).context("Nova no puede leer este archivo.")?;
    parse_header(&bytes, size)
}

/// Lo que interesa de un modelo que ha traído el usuario.
#[derive(Debug, Clone)]
pub struct OwnHeader {
    pub architecture: String,
    pub width: Option<u64>,
    /// Es la visión de otro modelo.
    pub projector: bool,
    pub problem: Option<String>,
}

pub fn read_own_header(path: &Path) -> Result<OwnHeader> {
    let header = read_file_header(path)?;
    let architecture = header.architecture.clone();
    let kind = header.kind.as_deref().unwrap_or("model");
    let problem = if kind == "adapter" {
        Some("Es un ajuste (LoRA), no un modelo entero. Fusiónalo con su modelo y expórtalo a GGUF.".into())
    } else if architecture.is_empty() {
        Some("No indica qué tipo de modelo es. Puede estar incompleto.".into())
    } else if llama_support::ARCHITECTURES.contains(&architecture.as_str()) && !llama_support::can_chat(&architecture) {
        Some(format!("Es un modelo auxiliar ({architecture}): no sirve para conversar."))
    } else {
        header.problem()
    };
    let projector = kind == "mmproj" || architecture == "clip";
    Ok(OwnHeader { width: header.embedding_length, projector, problem, architecture })
}

fn has_disk_table(architecture: &str) -> bool {
    llama_support::DISK_TABLES.contains(&architecture)
}

/// `tensors` obliga a llegar a la lista de tensores; si no, solo se busca en las
/// arquitecturas con tabla en el disco.
async fn read_header(http: &Client, url: Url, size: u64, tensors: bool) -> Result<Header> {
    let response = http
        .get(url)
        .header(RANGE, format!("bytes=0-{}", MAX_HEADER_BYTES - 1))
        .send()
        .await
        .map_err(|error| error.without_url())
        .context("No se pudo leer el modelo en Hugging Face")?;
    ensure!(
        response.status().is_success(),
        "Hugging Face no deja descargar este modelo ({}).",
        response.status().as_u16()
    );
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    let mut wanted = HEADER_BYTES;
    // Al salir se corta la descarga: casi siempre basta con el primer tramo.
    loop {
        let more = stream.next().await.transpose().map_err(|error| error.without_url())?;
        let ended = more.is_none();
        bytes.extend_from_slice(&more.unwrap_or_default());
        if bytes.len() < wanted && !ended {
            continue;
        }
        let header = parse_header(&bytes, size)?;
        let enough = header.complete || !(tensors || has_disk_table(&header.architecture));
        if ended || enough || wanted >= MAX_HEADER_BYTES {
            return Ok(header);
        }
        wanted *= 2;
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: u64) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(usize::try_from(count).ok()?)?;
        self.0 = tail;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn text(&mut self) -> Option<String> {
        let length = self.u64()?;
        Some(String::from_utf8_lossy(self.take(length)?).into_owned())
    }
}

enum Value {
    Text(String),
    Number(u64),
    Other,
}

const TEXT: u32 = 8;
const ARRAY: u32 = 9;

fn read_value(reader: &mut Reader, kind: u32) -> Option<Value> {
    let width = |kind: u32| match kind {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    };
    Some(match kind {
        TEXT => Value::Text(reader.text()?),
        ARRAY => {
            let (inner, count) = (reader.u32()?, reader.u64()?);
            if inner == TEXT {
                for _ in 0..count {
                    let length = reader.u64()?;
                    reader.take(length)?;
                }
            } else {
                reader.take(count.checked_mul(width(inner)?)?)?;
            }
            Value::Other
        }
        // Enteros sin signo y con signo: aquí nunca son negativos.
        4 | 5 => Value::Number(reader.u32()?.into()),
        10 | 11 => Value::Number(reader.u64()?),
        _ => {
            reader.take(width(kind)?)?;
            Value::Other
        }
    })
}

/// `bytes` es solo el principio de un archivo de `size` bytes: se lee hasta
/// donde llegue.
fn parse_header(bytes: &[u8], size: u64) -> Result<Header> {
    let mut reader = Reader(bytes);
    ensure!(reader.take(4) == Some(b"GGUF".as_slice()), "El archivo no es un modelo GGUF.");
    let version = reader.u32().context("El modelo está incompleto.")?;
    ensure!((2..=3).contains(&version), "El modelo usa una versión de GGUF que Nova no conoce ({version}).");
    let tensors = reader.u64().context("El modelo está incompleto.")?;
    let count = reader.u64().context("El modelo está incompleto.")?;
    let mut header = Header::default();
    let mut seen = 0;
    for _ in 0..count {
        let entry = reader.text().zip(reader.u32()).and_then(|(key, kind)| Some((key, read_value(&mut reader, kind)?)));
        let Some((key, value)) = entry else { break };
        seen += 1;
        match (key.as_str(), value) {
            ("general.architecture", Value::Text(text)) => header.architecture = text,
            ("general.type", Value::Text(text)) => header.kind = Some(text),
            ("tokenizer.ggml.model", Value::Text(text)) => header.tokenizer = Some(text),
            ("clip.projector_type" | "clip.vision.projector_type", Value::Text(text)) => header.projector = Some(text),
            ("tokenizer.ggml.pre", Value::Text(text)) => header.pre_tokenizer = Some(text),
            (key, Value::Number(number)) => match key.strip_prefix(&format!("{}.", header.architecture)) {
                Some("expert_count") => header.experts = Some(number),
                Some("embedding_length") => header.embedding_length = Some(number),
                Some("context_length") => header.context_length = Some(number),
                _ => {}
            },
            _ => {}
        }
    }
    if seen == count {
        if let Some(table_bytes) = read_table(&mut reader, tensors, size) {
            header.table_bytes = table_bytes;
            header.complete = true;
        }
    }
    // Los modelos densos no escriben el número de expertos.
    header.experts = header.experts.or(header.tokenizer.is_some().then_some(0));
    Ok(header)
}

/// Lo que ocupa `per_layer_token_embd`: desde su inicio hasta el del siguiente
/// tensor. `None` si la lista de tensores está cortada.
fn read_table(reader: &mut Reader, tensors: u64, size: u64) -> Option<u64> {
    let mut starts = Vec::new();
    let mut table = None;
    for _ in 0..tensors {
        let name = reader.text()?;
        let dimensions = reader.u32()?;
        reader.take(u64::from(dimensions).checked_mul(8)?)?;
        reader.u32()?;
        let start = reader.u64()?;
        starts.push(start);
        if name == "per_layer_token_embd.weight" {
            table = Some(start);
        }
    }
    let Some(table) = table else { return Some(0) };
    let next = starts.into_iter().filter(|start| *start > table).min().unwrap_or(size);
    Some(next.saturating_sub(table))
}

/// Comprueba que los nombres sirven como archivos locales y no se repiten.
pub fn local_names(files: &[RemoteFile]) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for file in files {
        let name = downloads::file_name(file_url(HUB, "a/b", &file.path)?.as_str())?;
        ensure!(!names.contains(&name), "El modelo repite nombres de archivo.");
        names.push(name);
    }
    Ok(names)
}

#[cfg(test)]
pub mod testing {
    use axum::extract::{Path, Query};
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::{json, Value};
    use std::collections::HashMap;

    fn text(value: &str) -> Vec<u8> {
        [&(value.len() as u64).to_le_bytes(), value.as_bytes()].concat()
    }

    /// Principio de un GGUF con lo que Nova consulta.
    pub fn gguf(architecture: &str, pre: &str, experts: Option<u32>, table: Option<u64>) -> Vec<u8> {
        let string = |key: &str, value: &str| [text(key), 8_u32.to_le_bytes().to_vec(), text(value)].concat();
        let number = |key: &str, value: u32| {
            [text(&format!("{architecture}.{key}")), 4_u32.to_le_bytes().to_vec(), value.to_le_bytes().to_vec()].concat()
        };
        // Una lista de textos y otra de números, para comprobar que se saltan.
        let words = [&9_u32.to_le_bytes()[..], &8_u32.to_le_bytes(), &1_u64.to_le_bytes()].concat();
        let numbers = [&9_u32.to_le_bytes()[..], &6_u32.to_le_bytes(), &2_u64.to_le_bytes(), &[0; 8]].concat();
        let mut entries = vec![
            string("general.architecture", architecture),
            [text("general.tags"), words, text("chat")].concat(),
            [text("general.scores"), numbers].concat(),
            number("context_length", 32_768),
        ];
        entries.extend(experts.map(|count| number("expert_count", count)));
        entries.push(string("tokenizer.ggml.model", "gpt2"));
        entries.push(string("tokenizer.ggml.pre", pre));
        let count = entries.len() as u64;
        let tensor = |name: &str, start: u64| {
            [text(name), 1_u32.to_le_bytes().to_vec(), vec![0; 12], start.to_le_bytes().to_vec()].concat()
        };
        let mut tensors = vec![tensor("output.weight", 0)];
        if let Some(table) = table {
            tensors.push(tensor("blk.0.ffn.weight", 100 + table));
            tensors.push(tensor("per_layer_token_embd.weight", 100));
        }
        [
            b"GGUF".to_vec(),
            3_u32.to_le_bytes().to_vec(),
            (tensors.len() as u64).to_le_bytes().to_vec(),
            count.to_le_bytes().to_vec(),
            entries.concat(),
            tensors.concat(),
        ]
        .concat()
    }

    /// Principio de un `mmproj`.
    pub fn mmproj(kind: &str) -> Vec<u8> {
        let string = |key: &str, value: &str| [text(key), 8_u32.to_le_bytes().to_vec(), text(value)].concat();
        let entries = [string("general.architecture", "clip"), string("clip.vision.projector_type", kind)].concat();
        [&b"GGUF"[..], &3_u32.to_le_bytes(), &0_u64.to_le_bytes(), &2_u64.to_le_bytes(), &entries].concat()
    }

    /// Imita las rutas de Hugging Face que usa Nova.
    pub struct FakeHub {
        pub url: String,
    }

    impl FakeHub {
        pub async fn start() -> Self {
            let app = Router::new()
                .route("/api/models", get(models))
                .route("/api/models/{owner}/{name}/tree/main", get(tree))
                .route("/{owner}/{name}/resolve/main/{*file}", get(file));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            Self { url }
        }
    }

    async fn models(Query(query): Query<HashMap<String, String>>) -> Json<Value> {
        assert_eq!(query["filter"], "gguf");
        let model = |id: &str, architecture: &str, billions: u64, tag: &str, gated: Value| {
            json!({
                "_id": "x", "id": id, "downloads": 10, "likes": 2, "createdAt": "2026-12-20T10:00:00.000Z",
                "gated": gated, "pipeline_tag": tag,
                "gguf": { "total": billions * 1_000_000_000, "architecture": architecture, "context_length": 32768 },
            })
        };
        let chat = "text-generation";
        let all = [
            model("ana/Chat-4B-GGUF", "qwen35", 4, "image-text-to-text", json!(false)),
            model("ana/Mezcla-60B-A3B-GGUF", "qwen4exp", 60, chat, json!(false)),
            model("ana/Denso-400B-GGUF", "llama", 400, chat, json!(false)),
            model("ana/Futuro-4B-GGUF", "arquitectura-nueva", 4, chat, json!(false)),
            model("ana/Privado-4B-GGUF", "llama", 4, chat, json!("manual")),
            model("ana/Vectores-GGUF", "bert", 1, "feature-extraction", json!(false)),
            json!({ "id": "ana/Sin-datos-GGUF", "gated": false }),
        ];
        let search = query.get("search").map(|text| text.to_lowercase()).unwrap_or_default();
        let matching = all.into_iter().filter(|model| model["id"].as_str().unwrap().to_lowercase().contains(&search));
        Json(matching.collect())
    }

    async fn tree(Path((_, name)): Path<(String, String)>) -> Result<Json<Value>, StatusCode> {
        let file = |path: &str, size: u64| json!({ "type": "file", "oid": "x", "path": path, "size": size });
        let gb = 1_u64 << 30;
        match name.as_str() {
            "Chat-4B-GGUF" => Ok(Json(json!([
                { "type": "directory", "oid": "x", "path": "Q8_0", "size": 0 },
                file("README.md", 100),
                file("imatrix_unsloth.gguf", 100),
                file("mmproj-BF16.gguf", 1000),
                file("mmproj-F16.gguf", 1000),
                file("Chat-4B-Q4_K_M.gguf", 3 * gb),
                file("Chat-4B-Q2_K.gguf", 2 * gb),
                file("Q8_0/Chat-4B-Q8_0-00002-of-00002.gguf", 1000),
                file("Q8_0/Chat-4B-Q8_0-00001-of-00002.gguf", 1000),
                file("Chat-4B-F16-00001-of-00002.gguf", 1000),
            ]))),
            "Visor-4B-GGUF" => {
                Ok(Json(json!([file("Visor-4B-Q4_K_M.gguf", 3 * gb), file("mmproj-F16.gguf", 4 * gb)])))
            }
            "Raro-GGUF" => Ok(Json(json!([file("Raro-Q4_K_M.gguf", 1000)]))),
            "Mezcla-60B-A3B-GGUF" => Ok(Json(json!([
                file("Mezcla-60B-A3B-UD-Q8_K_XL.gguf", 60 * gb),
                file("IQ4/Mezcla-60B-A3B-UD-IQ4_XS-00001-of-00002.gguf", 20 * gb),
                file("IQ4/Mezcla-60B-A3B-UD-IQ4_XS-00002-of-00002.gguf", 10 * gb),
                file("Mezcla-60B-A3B-LoRA.gguf", 1000),
                file("Mezcla-60B-A3B-Extra.gguf", 1000),
            ]))),
            _ => Err(StatusCode::NOT_FOUND),
        }
    }

    async fn file(Path((_, name, path)): Path<(String, String, String)>) -> Vec<u8> {
        match name.as_str() {
            _ if path.starts_with("mmproj") => {
                mmproj(if name.starts_with("Visor") { "proyector-nuevo" } else { "qwen3vl_merger" })
            }
            "Raro-GGUF" => gguf("qwen35", "del-futuro", None, None),
            "Mezcla-60B-A3B-GGUF" => {
                let table = path.contains("00002-of").then_some(10 << 30);
                gguf("qwen4exp", "qwen2", Some(64), table)
            }
            _ => gguf("qwen35", "qwen35", None, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{gguf, FakeHub};
    use super::*;

    const PC: Hardware = Hardware {
        memory: Memory { gpu_total: 8 * GB, gpu_free: 7 * GB, ram_total: 32 * GB, unified: false },
        disk_free: 100 * GB,
    };

    fn http() -> Client {
        Client::builder().no_proxy().build().unwrap()
    }

    #[tokio::test]
    async fn search_keeps_only_what_nova_can_run_here() {
        let hub = FakeHub::start().await;
        let reply = search(&http(), &hub.url, "", Sort::Trending, PC).await.unwrap();
        let names: Vec<&str> = reply.results.iter().map(|found| found.name.as_str()).collect();
        assert_eq!(names, ["Chat 4B", "Mezcla 60B A3B"]);
        assert_eq!((reply.unsupported, reply.too_big), (4, 1));
        assert!(reply.results[0].vision && reply.results[0].fit == Some(Fit::Gpu));
        assert!(reply.results[1].mixture && reply.results[1].fit.is_none());
        let reply = search(&http(), &hub.url, "mezcla", Sort::Newest, PC).await.unwrap();
        assert_eq!(reply.results.len(), 1);
    }

    #[tokio::test]
    async fn details_group_parts_and_recommend_one() {
        let hub = FakeHub::start().await;
        let details = details(&http(), &hub.url, "ana/Chat-4B-GGUF", PC).await.unwrap();
        // F16 está incompleto: falta una de sus dos partes.
        let names: Vec<&str> = details.variants.iter().map(|variant| variant.name.as_str()).collect();
        assert_eq!(names, ["Q4_K_M", "Q2_K", "Q8_0"]);
        assert!(details.variants[0].recommended);
        assert_eq!(details.variants[2].files.len(), 2);
        assert_eq!(details.projector.unwrap().path, "mmproj-F16.gguf");
        assert_eq!((details.problem, details.context_length, details.mixture), (None, Some(32_768), false));

        let odd = super::details(&http(), &hub.url, "ana/Raro-GGUF", PC).await.unwrap();
        assert!(odd.problem.unwrap().contains("del-futuro"));
        assert_eq!(odd.variants[0].name, "Q4_K_M");
        for repo in ["ana", "ana/../otro", "ana/x/y", "../x", "ana/x?y"] {
            assert!(super::details(&http(), &hub.url, repo, PC).await.is_err(), "{repo}");
        }
    }

    #[tokio::test]
    async fn the_table_read_from_disk_does_not_need_memory() {
        let hub = FakeHub::start().await;
        let details = details(&http(), &hub.url, "ana/Mezcla-60B-A3B-GGUF", PC).await.unwrap();
        assert!(details.mixture);
        let [large, small] = &details.variants[..] else { panic!("{:?}", details.variants) };
        assert_eq!((small.name.as_str(), small.on_disk_bytes), ("IQ4_XS", 10 * GB));
        assert!(small.fit == Fit::Shared && small.recommended);
        assert_eq!((large.on_disk_bytes, large.fit), (10 * GB, Fit::TooBig));
    }

    #[tokio::test]
    async fn vision_nova_cannot_load_is_not_downloaded() {
        let hub = FakeHub::start().await;
        let details = details(&http(), &hub.url, "ana/Visor-4B-GGUF", PC).await.unwrap();
        assert!(details.problem.is_none() && !details.vision && details.projector.is_none());
        assert!(details.vision_problem.unwrap().contains("proyector-nuevo"));
        assert_eq!((details.variants[0].size_bytes, details.variants[0].fit), (3 * GB, Fit::Gpu));

        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("mmproj.gguf");
        for (kind, problem) in [("proyector-nuevo", true), ("qwen3vl_merger", false)] {
            std::fs::write(&file, super::testing::mmproj(kind)).unwrap();
            assert_eq!(projector_problem(&file).is_some(), problem);
        }
        std::fs::write(&file, "roto").unwrap();
        assert!(projector_problem(&file).is_none());
    }

    /// `cargo test the_real_hub -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "consulta Hugging Face"]
    async fn the_real_hub_answers_as_expected() {
        let http = Client::new();
        for sort in [Sort::Trending, Sort::Downloads, Sort::Newest] {
            let reply = search(&http, HUB, "", sort, PC).await.unwrap();
            println!("{sort:?}: {} sí, {} no, {} grandes", reply.results.len(), reply.unsupported, reply.too_big);
            for found in reply.results.iter().take(8) {
                println!("  {} {:?} {:?}", found.repo, found.parameters, found.fit);
            }
            assert!(!reply.results.is_empty());
        }
        for repo in ["unsloth/Qwen4-35B-A3B-GGUF", "unsloth/Qwen3.5-9B-GGUF", "unsloth/Muse-Glimmer-1.5-30B-GGUF"] {
            let details = details(&http, HUB, repo, PC).await.unwrap();
            println!("{repo}: {:?} {:?} {:?}", details.problem, details.vision_problem, details.projector);
            for variant in &details.variants {
                println!(
                    "  {} {} MB, {} MB en disco, {:?}, recomendada: {}, {} archivos",
                    variant.name,
                    variant.size_bytes >> 20,
                    variant.on_disk_bytes >> 20,
                    variant.fit,
                    variant.recommended,
                    variant.files.len()
                );
            }
            assert!(details.problem.is_none() && details.variants.iter().any(|variant| variant.recommended));
        }
    }

    #[test]
    fn estimates_only_reject_what_surely_does_not_fit() {
        let fit = |billions: u64, architecture: &str| estimate(billions * 1_000_000_000, architecture, PC.memory);
        assert_eq!(fit(4, "llama"), Some(Fit::Gpu));
        assert_eq!(fit(30, "llama"), Some(Fit::Shared));
        assert_eq!(fit(70, "llama"), Some(Fit::Shared));
        assert_eq!(fit(200, "llama"), Some(Fit::TooBig));
        assert_eq!(fit(200, "qwen4exp"), None);
        assert!(is_plausible(35_000_000_000, "Qwen4-35B-A3B") && !is_plausible(26_817_024, "Qwen4-35B-A3B"));
        assert!(is_plausible(7_000_000_000, "Libre") && !is_plausible(114_925_568, "DeepSeek-V4.1-Flash"));
        assert!(names_format("X-NVFP4") && names_format("X-UD-IQ4_XS") && !names_format("X-LoRA"));
        assert_eq!([quant_bits("UD-IQ4_XS"), quant_bits("Q8_0"), quant_bits("F16")], [Some(4), Some(8), None]);
    }

    #[test]
    fn headers_are_read_even_when_cut() {
        let bytes = gguf("qwen4exp", "qwen2", Some(64), Some(5000));
        let header = parse_header(&bytes, 9000).unwrap();
        assert_eq!((header.experts, header.context_length), (Some(64), Some(32_768)));
        assert_eq!((header.pre_tokenizer.as_deref(), header.problem()), (Some("qwen2"), None));
        let cut = parse_header(&bytes[..bytes.len() - 20], 9000).unwrap();
        assert_eq!((header.table_bytes, header.complete), (5000, true));
        assert_eq!((cut.experts, cut.table_bytes, cut.complete), (Some(64), 0, false));
        assert!(parse_header(b"<html>", 6).is_err() && parse_header(&bytes[..10], 10).is_err());
    }

    #[test]
    fn mixtures_are_recognised_by_name() {
        for name in ["Qwen4-35B-A3B-GGUF", "Mixtral-8x7B-v0.1", "Algo-MoE", "Mini-4B-A0.6B"] {
            assert!(is_mixture(name, "llama"), "{name}");
        }
        for name in ["Qwen3.5-9B-GGUF", "Web-7B", "Alba-3B"] {
            assert!(!is_mixture(name, "llama"), "{name}");
        }
        assert!(is_mixture("x", "gpt-oss") && is_mixture("x", "qwen35moe"));
    }
}

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use futures_util::future::{select, Either};
use futures_util::{pin_mut, StreamExt};
use reqwest::header::{
    HeaderMap, HeaderValue, ACCEPT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, ETAG, IF_RANGE, RANGE,
};
use reqwest::{Client, StatusCode};
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{self, Instant};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

const GGUF_MAGIC: &[u8; 4] = b"GGUF";
const MAX_RETRIES_WITHOUT_PROGRESS: u32 = 5;
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(365 * 24 * 60 * 60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const MAX_ETAG_BYTES: u64 = 8192;

#[cfg(not(test))]
const RETRY_BASE: Duration = Duration::from_secs(1);

#[cfg(test)]
const RETRY_BASE: Duration = Duration::from_millis(5);

const INVALID_GGUF: &str = "El servidor no ha devuelto un modelo GGUF.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub received: u64,
    pub total: Option<u64>,
}

#[derive(Debug)]
struct DownloadPaths {
    part: PathBuf,
    etag: PathBuf,
}

impl DownloadPaths {
    fn new(destination: &Path) -> Self {
        Self {
            part: append_suffix(destination, ".part"),
            etag: append_suffix(destination, ".part.etag"),
        }
    }

    async fn clear(&self) -> Result<()> {
        remove_if_exists(&self.etag).await?;
        remove_if_exists(&self.part).await?;
        Ok(())
    }
}

#[derive(Debug)]
struct ResumeState {
    received: u64,
    etag: Option<HeaderValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContentRange {
    start: u64,
    end: u64,
    total: Option<u64>,
}

impl ContentRange {
    fn length(self) -> Result<u64> {
        self.end
            .checked_sub(self.start)
            .and_then(|length| length.checked_add(1))
            .context("El intervalo de descarga está fuera de rango")
    }
}

#[derive(Debug)]
enum AttemptOutcome {
    Complete { received: u64, total: Option<u64> },
    Retry { received: u64, reason: String },
    RangeRejected,
}

struct ProgressReporter<F> {
    callback: F,
    last_report: Option<Instant>,
}

impl<F> ProgressReporter<F>
where
    F: Fn(Progress),
{
    fn new(callback: F) -> Self {
        Self {
            callback,
            last_report: None,
        }
    }

    fn report(&mut self, received: u64, total: Option<u64>) {
        let now = Instant::now();

        if self
            .last_report
            .is_some_and(|last| now.duration_since(last) < PROGRESS_INTERVAL)
        {
            return;
        }

        self.last_report = Some(now);

        (self.callback)(Progress { received, total });
    }

    fn finish(&mut self, received: u64, total: Option<u64>) {
        self.last_report = Some(Instant::now());

        (self.callback)(Progress { received, total });
    }
}

pub fn file_name(url: &str) -> Result<String> {
    let parsed = Url::parse(url).context("La URL del modelo no es válida")?;

    ensure!(
        matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
        "La URL del modelo debe usar HTTP o HTTPS"
    );

    // Se inspecciona el segmento original antes de la normalización de URL.
    let raw_url = url.split(['?', '#']).next().unwrap_or_default();

    ensure!(
        !raw_url.contains('\\') && !raw_url.chars().any(char::is_control),
        "El nombre del modelo contiene caracteres no permitidos"
    );

    let raw_segment = raw_url
        .rsplit('/')
        .next()
        .context("La URL no contiene un nombre de archivo")?;

    ensure!(
        !raw_segment.is_empty(),
        "La URL no contiene un nombre de archivo"
    );

    let segment = parsed
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|segment| !segment.is_empty())
        .context("La URL no contiene un nombre de archivo")?;

    let name = percent_decode(segment)?;

    validate_file_name(&name)?;

    Ok(name)
}

pub async fn download(
    http: &reqwest::Client,
    url: &str,
    destination: &Path,
    cancel: &CancellationToken,
    on_progress: impl Fn(Progress) + Send + Sync,
) -> Result<()> {
    checked(http, url, destination, cancel, on_progress, None).await
}

async fn verify(path: &Path, expected: &str, cancel: &CancellationToken) -> Result<()> {
    use sha2::{Digest, Sha256};
    let mut file = File::open(path).await?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        check_cancelled(cancel)?;
        let n = file.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    drop(file);
    let actual: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if actual != expected {
        remove_if_exists(path).await?;
        bail!("El SHA-256 no coincide. Se ha borrado el archivo. Vuelve a descargarlo.");
    }
    Ok(())
}

pub async fn checked(
    http: &Client,
    url: &str,
    destination: &Path,
    cancel: &CancellationToken,
    on_progress: impl Fn(Progress) + Send + Sync,
    sha: Option<&str>,
) -> Result<()> {
    let url = validate_download_url(url)?;
    let paths = DownloadPaths::new(destination);
    let mut progress = ProgressReporter::new(on_progress);

    check_cancelled(cancel)?;

    match fs::metadata(destination).await {
        Ok(metadata) => {
            ensure!(
                metadata.is_file(),
                "La ruta de destino existe y no es un archivo"
            );

            if let Some(expected) = sha {
                verify(destination, expected, cancel).await?;
            }
            progress.finish(metadata.len(), Some(metadata.len()));
            return Ok(());
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).context("No se pudo consultar el archivo de destino");
        }
    }

    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .await
                .context("No se pudo crear la carpeta de descarga")?;
        }
    }

    let mut retries_without_progress = 0u32;
    let mut range_rejected = false;
    let mut high_water = 0u64;

    loop {
        check_cancelled(cancel)?;

        let resume = load_resume_state(&paths, sha.is_none()).await?;

        high_water = high_water.max(resume.received);

        let outcome = download_attempt(http, &url, &paths, &resume, cancel, &mut progress, sha.is_none()).await?;

        match outcome {
            AttemptOutcome::Complete { received, total } => {
                check_cancelled(cancel)?;

                let metadata = fs::metadata(&paths.part)
                    .await
                    .context("No se pudo comprobar el modelo descargado")?;

                ensure!(
                    metadata.len() == received,
                    "El tamaño del archivo descargado no coincide con los datos recibidos"
                );

                if let Some(total) = total {
                    ensure!(
                        received == total,
                        "El modelo descargado tiene un tamaño incorrecto"
                    );
                }

                if let Some(expected) = sha {
                    verify(&paths.part, expected, cancel).await?;
                } else if !has_gguf_header(&paths.part).await? {
                    paths.clear().await?;
                    bail!(INVALID_GGUF);
                }

                check_cancelled(cancel)?;

                fs::rename(&paths.part, destination)
                    .await
                    .context("No se pudo guardar el modelo descargado")?;

                // El modelo ya está guardado aunque falle la limpieza auxiliar.
                let _ = remove_if_exists(&paths.etag).await;

                progress.finish(received, total);

                return Ok(());
            }
            AttemptOutcome::RangeRejected => {
                ensure!(
                    !range_rejected,
                    "El servidor ha rechazado el intervalo de descarga dos veces"
                );

                range_rejected = true;

                paths.clear().await?;

                high_water = 0;
                retries_without_progress = 0;
            }
            AttemptOutcome::Retry { received, reason } => {
                check_cancelled(cancel)?;

                if received > high_water {
                    high_water = received;
                    retries_without_progress = 0;
                }

                if retries_without_progress >= MAX_RETRIES_WITHOUT_PROGRESS {
                    bail!("No se pudo completar la descarga tras varios reintentos: {reason}");
                }

                let delay = RETRY_BASE * (1u32 << retries_without_progress);

                retries_without_progress += 1;

                wait_or_cancel(delay, cancel).await?;
            }
        }
    }
}

async fn download_attempt<F>(
    http: &Client,
    url: &Url,
    paths: &DownloadPaths,
    resume: &ResumeState,
    cancel: &CancellationToken,
    progress: &mut ProgressReporter<F>,
    gguf: bool,
) -> Result<AttemptOutcome>
where
    F: Fn(Progress) + Send + Sync,
{
    let mut request = http
        .get(url.clone())
        .header(ACCEPT_ENCODING, "identity")
        .timeout(REQUEST_TIMEOUT);

    if resume.received > 0 {
        request = request.header(RANGE, format!("bytes={}-", resume.received));
        if let Some(etag) = resume.etag.as_ref() {
            request = request.header(IF_RANGE, etag.clone());
        }
    }

    let response = match cancellable(time::timeout(IDLE_TIMEOUT, request.send()), cancel).await? {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => {
            if error.is_builder() {
                bail!("No se pudo construir la petición de descarga");
            }

            return Ok(AttemptOutcome::Retry {
                received: resume.received,
                reason: format!("Error de conexión con el servidor: {}", error.without_url()),
            });
        }
        Err(_) => {
            return Ok(AttemptOutcome::Retry {
                received: resume.received,
                reason: "El servidor no respondió durante 60 segundos".to_owned(),
            });
        }
    };

    let status = response.status();

    match status {
        StatusCode::UNAUTHORIZED => {
            bail!("El servidor requiere autenticación para descargar el modelo (401).");
        }
        StatusCode::FORBIDDEN => {
            bail!("El servidor ha denegado el acceso al modelo (403).");
        }
        StatusCode::NOT_FOUND => {
            bail!("No se ha encontrado el modelo en el servidor (404).");
        }
        StatusCode::RANGE_NOT_SATISFIABLE => {
            return Ok(AttemptOutcome::RangeRejected);
        }
        StatusCode::TOO_MANY_REQUESTS => {
            return Ok(AttemptOutcome::Retry {
                received: resume.received,
                reason: "El servidor ha limitado las descargas (429)".to_owned(),
            });
        }
        status if status.is_server_error() => {
            return Ok(AttemptOutcome::Retry {
                received: resume.received,
                reason: format!("Error del servidor ({})", status.as_u16()),
            });
        }
        StatusCode::OK | StatusCode::PARTIAL_CONTENT => {}
        _ => {
            bail!(
                "El servidor devolvió una respuesta inesperada ({})",
                status.as_u16()
            );
        }
    }

    // El ETag pertenece a la respuesta final tras las redirecciones.
    let response_etag = strong_etag(response.headers());
    let content_length = parse_content_length(response.headers())?;

    let (start, total, expected_end, append, etag) = if status == StatusCode::PARTIAL_CONTENT {
        let range = parse_content_range(response.headers())?;

        ensure!(
                range.start == resume.received,
                "El servidor devolvió un intervalo incorrecto: se esperaba el byte {} y se recibió el {}",
                resume.received,
                range.start
            );

        let range_length = range.length()?;

        if let Some(length) = content_length {
            ensure!(
                length == range_length,
                "Content-Length no coincide con Content-Range"
            );
        }

        if resume.received > 0 {
            if let (Some(saved), Some(current)) = (resume.etag.as_ref(), response_etag.as_ref()) {
                if saved != current {
                    // No se mezclan fragmentos de versiones diferentes.
                    drop(response);
                    paths.clear().await?;

                    return Ok(AttemptOutcome::Retry {
                        received: 0,
                        reason: "El modelo ha cambiado durante la descarga".to_owned(),
                    });
                }
            }
        }

        let expected_end = range
            .end
            .checked_add(1)
            .context("El intervalo de descarga está fuera de rango")?;

        let etag = response_etag.or_else(|| resume.etag.clone());

        (
            range.start,
            range.total,
            Some(expected_end),
            range.start > 0,
            etag,
        )
    } else {
        // Un 200 tras If-Range sustituye por completo el parcial anterior.
        (0, content_length, content_length, false, response_etag)
    };

    check_cancelled(cancel)?;

    if !append {
        // Se elimina primero el validador para evitar asociarlo a datos nuevos.
        remove_if_exists(&paths.etag).await?;
    }

    let mut file = if append {
        let file = OpenOptions::new()
            .write(true)
            .append(true)
            .open(&paths.part)
            .await
            .context("No se pudo abrir el modelo parcial para reanudarlo")?;

        let actual_size = file
            .metadata()
            .await
            .context("No se pudo comprobar el tamaño del modelo parcial")?
            .len();

        ensure!(
            actual_size == start,
            "El modelo parcial ha cambiado durante la descarga"
        );

        file
    } else {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&paths.part)
            .await
            .context("No se pudo crear el archivo parcial del modelo")?
    };

    if let Some(etag) = etag.as_ref() {
        save_etag(&paths.etag, etag).await?;
    } else {
        remove_if_exists(&paths.etag).await?;
    }

    let mut received = start;
    let mut stream = response.bytes_stream();

    // Se conserva únicamente la cabecera necesaria para validar GGUF.
    let mut magic = [0u8; 4];
    let mut magic_len = 0usize;

    if gguf && start >= GGUF_MAGIC.len() as u64 {
        magic.copy_from_slice(GGUF_MAGIC);
        magic_len = GGUF_MAGIC.len();
    } else if gguf && start > 0 {
        let mut existing = File::open(&paths.part)
            .await
            .context("No se pudo leer la cabecera del modelo parcial")?;

        magic_len = start as usize;

        existing
            .read_exact(&mut magic[..magic_len])
            .await
            .context("No se pudo leer la cabecera del modelo parcial")?;
    }

    let mut last_data = Instant::now();

    loop {
        if cancel.is_cancelled() {
            flush_partial(&mut file).await?;
            bail!("Cancelado");
        }

        let deadline = last_data + IDLE_TIMEOUT;

        let next = match cancellable(time::timeout_at(deadline, stream.next()), cancel).await {
            Ok(next) => next,
            Err(error) => {
                flush_partial(&mut file).await?;
                return Err(error);
            }
        };

        let chunk = match next {
            Err(_) => {
                flush_partial(&mut file).await?;

                return Ok(AttemptOutcome::Retry {
                    received,
                    reason: "No se recibieron datos durante 60 segundos".to_owned(),
                });
            }
            Ok(Some(Err(error))) => {
                flush_partial(&mut file).await?;

                return Ok(AttemptOutcome::Retry {
                    received,
                    reason: format!("Se interrumpió la descarga: {}", error.without_url()),
                });
            }
            Ok(Some(Ok(chunk))) => chunk,
            Ok(None) => break,
        };

        if chunk.is_empty() {
            continue;
        }

        last_data = Instant::now();

        if gguf && magic_len < GGUF_MAGIC.len() {
            let count = (GGUF_MAGIC.len() - magic_len).min(chunk.len());

            magic[magic_len..magic_len + count].copy_from_slice(&chunk[..count]);

            magic_len += count;

            if magic[..magic_len] != GGUF_MAGIC[..magic_len] {
                drop(file);
                paths.clear().await?;
                bail!(INVALID_GGUF);
            }
        }

        let next_received = received
            .checked_add(chunk.len() as u64)
            .context("El tamaño del modelo está fuera de rango")?;

        if expected_end.is_some_and(|end| next_received > end)
            || total.is_some_and(|total| next_received > total)
        {
            drop(file);
            paths.clear().await?;

            bail!("El servidor envió más datos de los anunciados");
        }

        file.write_all(&chunk)
            .await
            .context("No se pudo escribir el modelo en disco")?;

        received = next_received;

        progress.report(received, total);
    }

    file.flush()
        .await
        .context("No se pudo vaciar el archivo parcial del modelo")?;

    check_cancelled(cancel)?;

    if expected_end.is_some_and(|end| received < end) || total.is_some_and(|total| received < total)
    {
        return Ok(AttemptOutcome::Retry {
            received,
            reason: "La conexión terminó antes de recibir el modelo completo".to_owned(),
        });
    }

    if gguf && (magic_len < GGUF_MAGIC.len() || &magic != GGUF_MAGIC) {
        drop(file);
        paths.clear().await?;

        bail!(INVALID_GGUF);
    }

    if let Some(total) = total {
        ensure!(
            received == total,
            "El tamaño recibido no coincide con el tamaño anunciado"
        );
    }

    let actual_size = file
        .metadata()
        .await
        .context("No se pudo comprobar el archivo parcial")?
        .len();

    ensure!(
        actual_size == received,
        "El tamaño escrito en disco no coincide con el tamaño recibido"
    );

    file.sync_all()
        .await
        .context("No se pudo sincronizar el modelo con el disco")?;

    drop(file);

    check_cancelled(cancel)?;

    Ok(AttemptOutcome::Complete { received, total })
}

async fn load_resume_state(paths: &DownloadPaths, gguf: bool) -> Result<ResumeState> {
    let metadata = match fs::symlink_metadata(&paths.part).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            remove_if_exists(&paths.etag).await?;

            return Ok(ResumeState {
                received: 0,
                etag: None,
            });
        }
        Err(error) => {
            return Err(error).context("No se pudo consultar el archivo parcial");
        }
    };

    ensure!(
        metadata.file_type().is_file(),
        "La ruta del modelo parcial no es un archivo normal"
    );

    let size = metadata.len();

    if size == 0 {
        remove_if_exists(&paths.etag).await?;

        return Ok(ResumeState {
            received: 0,
            etag: None,
        });
    }

    let etag = read_etag(&paths.etag).await?;

    if gguf && etag.is_none() {
        // Sin un validador fuerte no es seguro añadir datos al parcial.
        paths.clear().await?;

        return Ok(ResumeState {
            received: 0,
            etag: None,
        });
    }

    if gguf && !has_valid_magic_prefix(&paths.part, size).await? {
        paths.clear().await?;

        return Ok(ResumeState {
            received: 0,
            etag: None,
        });
    }

    Ok(ResumeState {
        received: size,
        etag,
    })
}

async fn has_valid_magic_prefix(path: &Path, size: u64) -> Result<bool> {
    let count = size.min(GGUF_MAGIC.len() as u64) as usize;

    if count == 0 {
        return Ok(false);
    }

    let mut file = File::open(path)
        .await
        .context("No se pudo abrir la cabecera del modelo")?;

    let mut header = [0u8; 4];

    file.read_exact(&mut header[..count])
        .await
        .context("No se pudo comprobar la cabecera del modelo")?;

    Ok(header[..count] == GGUF_MAGIC[..count])
}

async fn has_gguf_header(path: &Path) -> Result<bool> {
    let mut file = File::open(path)
        .await
        .context("No se pudo abrir el modelo descargado")?;

    let mut header = [0u8; 4];

    match file.read_exact(&mut header).await {
        Ok(_) => Ok(&header == GGUF_MAGIC),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error).context("No se pudo comprobar la cabecera del modelo descargado"),
    }
}

async fn flush_partial(file: &mut File) -> Result<()> {
    file.flush()
        .await
        .context("No se pudo guardar el progreso de la descarga")
}

fn strong_etag(headers: &HeaderMap) -> Option<HeaderValue> {
    let etag = headers.get(ETAG)?;

    if is_strong_etag(etag) {
        Some(etag.clone())
    } else {
        None
    }
}

fn is_strong_etag(value: &HeaderValue) -> bool {
    let bytes = value.as_bytes();

    if bytes.len() < 2
        || bytes.len() as u64 > MAX_ETAG_BYTES
        || bytes.first() != Some(&b'"')
        || bytes.last() != Some(&b'"')
    {
        return false;
    }

    bytes[1..bytes.len() - 1]
        .iter()
        .all(|&byte| byte == 0x21 || (0x23..=0x7e).contains(&byte) || byte >= 0x80)
}

async fn read_etag(path: &Path) -> Result<Option<HeaderValue>> {
    let metadata = match fs::symlink_metadata(path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => {
            return Err(error).context("No se pudo consultar el ETag del modelo");
        }
    };

    ensure!(
        metadata.file_type().is_file(),
        "La ruta del ETag no es un archivo normal"
    );

    if metadata.len() == 0 || metadata.len() > MAX_ETAG_BYTES {
        return Ok(None);
    }

    let mut bytes = fs::read(path)
        .await
        .context("No se pudo leer el ETag del modelo")?;

    while matches!(bytes.last(), Some(b'\r' | b'\n')) {
        bytes.pop();
    }

    let Ok(etag) = HeaderValue::from_bytes(&bytes) else {
        return Ok(None);
    };

    Ok(is_strong_etag(&etag).then_some(etag))
}

async fn save_etag(path: &Path, etag: &HeaderValue) -> Result<()> {
    ensure!(
        is_strong_etag(etag),
        "El servidor devolvió un ETag fuerte inválido"
    );

    // Se evita seguir enlaces simbólicos al crear el archivo auxiliar.
    remove_if_exists(path).await?;

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await
        .context("No se pudo crear el archivo ETag del modelo")?;

    file.write_all(etag.as_bytes())
        .await
        .context("No se pudo guardar el ETag del modelo")?;

    file.flush()
        .await
        .context("No se pudo vaciar el archivo ETag del modelo")?;

    Ok(())
}

fn parse_content_length(headers: &HeaderMap) -> Result<Option<u64>> {
    let Some(value) = headers.get(CONTENT_LENGTH) else {
        return Ok(None);
    };

    let value = value
        .to_str()
        .context("Content-Length contiene caracteres inválidos")?
        .trim();

    ensure!(
        !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()),
        "Content-Length no es válido"
    );

    let length = value
        .parse::<u64>()
        .context("Content-Length está fuera de rango")?;

    Ok(Some(length))
}

fn parse_content_range(headers: &HeaderMap) -> Result<ContentRange> {
    let raw = headers
        .get(CONTENT_RANGE)
        .context("El servidor devolvió un 206 sin Content-Range")?
        .to_str()
        .context("Content-Range contiene caracteres inválidos")?
        .trim();

    let (unit, range) = raw
        .split_once(' ')
        .context("Content-Range no tiene un formato válido")?;

    ensure!(
        unit.eq_ignore_ascii_case("bytes"),
        "Content-Range utiliza una unidad desconocida"
    );

    let (range, total) = range
        .trim()
        .split_once('/')
        .context("Falta el tamaño total en Content-Range")?;

    let (start, end) = range
        .split_once('-')
        .context("Falta el intervalo de bytes en Content-Range")?;

    let start = parse_range_number(start)?;
    let end = parse_range_number(end)?;

    ensure!(
        end >= start,
        "Content-Range contiene un intervalo invertido"
    );

    let total = if total == "*" {
        None
    } else {
        let total = parse_range_number(total)?;

        ensure!(
            end < total,
            "Content-Range supera el tamaño total del modelo"
        );

        Some(total)
    };

    Ok(ContentRange { start, end, total })
}

fn parse_range_number(value: &str) -> Result<u64> {
    ensure!(
        !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()),
        "Content-Range contiene un número inválido"
    );

    value
        .parse::<u64>()
        .context("Content-Range contiene un número fuera de rango")
}

fn validate_download_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("La URL de descarga no es válida")?;

    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "La URL de descarga no puede contener credenciales"
    );

    let host = url
        .host()
        .context("La URL de descarga no contiene un servidor")?;

    let loopback = match host {
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => {
            address.is_loopback()
                || address
                    .to_ipv4_mapped()
                    .is_some_and(|address| address.is_loopback())
        }
        Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
    };

    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && loopback),
        "La descarga requiere HTTPS, salvo en servidores locales"
    );

    Ok(url)
}

fn validate_file_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && name != "." && name != "..",
        "El nombre del modelo no es válido"
    );

    ensure!(
        !name
            .chars()
            .any(|ch| { matches!(ch, '/' | '\\' | ':') || ch.is_control() }),
        "El nombre del modelo contiene caracteres no permitidos"
    );

    ensure!(
        name.to_ascii_lowercase().ends_with(".gguf"),
        "El archivo debe tener la extensión .gguf"
    );

    Ok(())
}

fn percent_decode(segment: &str) -> Result<String> {
    let input = segment.as_bytes();
    let mut decoded = Vec::with_capacity(input.len());
    let mut index = 0usize;

    while index < input.len() {
        if input[index] == b'%' {
            ensure!(
                index + 2 < input.len(),
                "El nombre del modelo contiene una secuencia URL incompleta"
            );

            let high = hex_digit(input[index + 1])
                .context("El nombre del modelo contiene una secuencia URL inválida")?;

            let low = hex_digit(input[index + 2])
                .context("El nombre del modelo contiene una secuencia URL inválida")?;

            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(input[index]);
            index += 1;
        }
    }

    String::from_utf8(decoded).context("El nombre del modelo no contiene UTF-8 válido")
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Archivos que una descarga puede dejar: el definitivo y los de una a medias.
pub fn files_of(destination: &Path) -> [PathBuf; 3] {
    let DownloadPaths { part, etag } = DownloadPaths::new(destination);
    [destination.into(), part, etag]
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = OsString::from(path.as_os_str());
    value.push(suffix);
    PathBuf::from(value)
}

pub async fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("No se pudo eliminar {}", path.display())),
    }
}

fn check_cancelled(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        bail!("Cancelado");
    }

    Ok(())
}

async fn cancellable<F>(future: F, cancel: &CancellationToken) -> Result<F::Output>
where
    F: std::future::Future,
{
    check_cancelled(cancel)?;

    let cancelled = cancel.cancelled();

    pin_mut!(future);
    pin_mut!(cancelled);

    match select(cancelled, future).await {
        Either::Left(_) => Err(anyhow!("Cancelado")),
        Either::Right((value, _)) => Ok(value),
    }
}

async fn wait_or_cancel(duration: Duration, cancel: &CancellationToken) -> Result<()> {
    cancellable(time::sleep(duration), cancel).await
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::convert::Infallible;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::body::{Body, Bytes};
    use axum::extract::{Path as AxumPath, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;
    use axum::Router;
    use futures_util::stream;
    use sha2::{Digest, Sha256};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    const ETAG_V1: &str = "\"modelo-v1\"";
    const ETAG_V2: &str = "\"modelo-v2\"";

    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    type SharedState = Arc<Mutex<MockState>>;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Scenario {
        Complete,
        Resume,
        Interrupted,
        ChangedEtag,
        InvalidGguf,
        NotFound,
        Unauthorized,
        Forbidden,
        Cancellation,
        RangeRejected,
        RepeatedRangeRejected,
        InvalidRange,
        RetryServer,
        RetryExhausted,
        NoEtag,
        WeakEtag,
        SlowHeader,
        Redirect,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RequestInfo {
        range: Option<String>,
        if_range: Option<String>,
        encoding: Option<String>,
    }

    #[derive(Debug)]
    struct MockState {
        scenario: Scenario,
        model: Vec<u8>,
        requests: Vec<RequestInfo>,
        base: String,
        redirect_calls: usize,
    }

    struct MockServer {
        base: String,
        state: SharedState,
        task: JoinHandle<()>,
    }

    impl MockServer {
        async fn start(scenario: Scenario) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();

            let address = listener.local_addr().unwrap();
            let base = format!("http://{address}");

            let state = Arc::new(Mutex::new(MockState {
                scenario,
                model: test_model(),
                requests: Vec::new(),
                base: base.clone(),
                redirect_calls: 0,
            }));

            let app = Router::new()
                .route("/models/{name}", get(mock_download))
                .route("/cdn/{name}", get(mock_download))
                .route("/redirect/{name}", get(mock_redirect))
                .with_state(state.clone());

            let task = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });

            Self { base, state, task }
        }

        fn url(&self) -> String {
            format!("{}/models/modelo.gguf", self.base)
        }

        fn redirect_url(&self) -> String {
            format!("{}/redirect/modelo.gguf", self.base)
        }

        fn requests(&self) -> Vec<RequestInfo> {
            self.state.lock().unwrap().requests.clone()
        }

        fn model(&self) -> Vec<u8> {
            self.state.lock().unwrap().model.clone()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    struct TestDirectory {
        path: PathBuf,
    }

    impl TestDirectory {
        async fn new() -> Self {
            let sequence = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);

            let path = std::env::temp_dir().join(format!(
                "gguf-download-test-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                sequence
            ));

            fs::create_dir(&path).await.unwrap();

            Self { path }
        }

        fn destination(&self) -> PathBuf {
            self.path.join("modelo.gguf")
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn test_client() -> Client {
        Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap()
    }

    fn test_model() -> Vec<u8> {
        let mut data = Vec::with_capacity(65_536);

        data.extend_from_slice(GGUF_MAGIC);

        for index in 4..65_536usize {
            data.push((index % 251) as u8);
        }

        data
    }

    fn header_text(headers: &HeaderMap, name: &str) -> Option<String> {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    }

    fn request_start(range: Option<&str>) -> Option<usize> {
        range?
            .strip_prefix("bytes=")?
            .strip_suffix('-')?
            .parse::<usize>()
            .ok()
    }

    fn full_response(model: Vec<u8>, etag: Option<&str>) -> Response {
        let mut builder = Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", "application/octet-stream")
            .header("Content-Length", model.len().to_string());

        if let Some(etag) = etag {
            builder = builder.header("ETag", etag);
        }

        builder.body(Body::from(model)).unwrap()
    }

    fn partial_response(model: &[u8], start: usize, etag: &str) -> Response {
        if start >= model.len() {
            return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        }

        let end = model.len() - 1;
        let remaining = model[start..].to_vec();

        Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header("ETag", etag)
            .header("Content-Length", remaining.len().to_string())
            .header(
                "Content-Range",
                format!("bytes {start}-{end}/{}", model.len()),
            )
            .body(Body::from(remaining))
            .unwrap()
    }

    fn interrupted_response(model: Vec<u8>) -> Response {
        let total = model.len();
        let half = total / 2;

        let first = Bytes::copy_from_slice(&model[..half]);

        let chunks = stream::once(async move { Ok::<Bytes, std::io::Error>(first) }).chain(
            stream::once(async {
                // Se deja salir el primer fragmento antes de cortar la conexión.
                time::sleep(Duration::from_millis(10)).await;

                Err::<Bytes, std::io::Error>(std::io::Error::new(
                    ErrorKind::ConnectionReset,
                    "Interrupción simulada",
                ))
            }),
        );

        Response::builder()
            .status(StatusCode::OK)
            .header("ETag", ETAG_V1)
            .header("Content-Length", total.to_string())
            .body(Body::from_stream(chunks))
            .unwrap()
    }

    fn cancellation_response(model: Vec<u8>) -> Response {
        let total = model.len();
        let first = Bytes::copy_from_slice(&model[..4096]);

        let chunks = stream::once(async move { Ok::<Bytes, Infallible>(first) })
            .chain(stream::pending::<Result<Bytes, Infallible>>());

        Response::builder()
            .status(StatusCode::OK)
            .header("ETag", ETAG_V1)
            .header("Content-Length", total.to_string())
            .body(Body::from_stream(chunks))
            .unwrap()
    }

    async fn mock_redirect(
        State(state): State<SharedState>,
        AxumPath(name): AxumPath<String>,
    ) -> Response {
        let mut state = state.lock().unwrap();

        state.redirect_calls += 1;

        Response::builder()
            .status(StatusCode::TEMPORARY_REDIRECT)
            .header("Location", format!("{}/cdn/{name}", state.base))
            .header("ETag", "\"etag-redireccion\"")
            .body(Body::empty())
            .unwrap()
    }

    async fn mock_download(
        State(state): State<SharedState>,
        AxumPath(name): AxumPath<String>,
        headers: HeaderMap,
    ) -> Response {
        if name != "modelo.gguf" {
            return StatusCode::NOT_FOUND.into_response();
        }

        let request = RequestInfo {
            range: header_text(&headers, "range"),
            if_range: header_text(&headers, "if-range"),
            encoding: header_text(&headers, "accept-encoding"),
        };

        let (scenario, model, call) = {
            let mut state = state.lock().unwrap();

            state.requests.push(request.clone());

            (state.scenario, state.model.clone(), state.requests.len())
        };

        let start = request_start(request.range.as_deref());

        match scenario {
            Scenario::Complete => full_response(model, Some(ETAG_V1)),

            Scenario::Resume => match start {
                Some(start) if request.if_range.as_deref() == Some(ETAG_V1) => {
                    partial_response(&model, start, ETAG_V1)
                }
                _ => StatusCode::BAD_REQUEST.into_response(),
            },

            Scenario::Interrupted => {
                if call == 1 {
                    interrupted_response(model)
                } else {
                    match start {
                        Some(start) if request.if_range.as_deref() == Some(ETAG_V1) => {
                            partial_response(&model, start, ETAG_V1)
                        }
                        _ => StatusCode::BAD_REQUEST.into_response(),
                    }
                }
            }

            Scenario::ChangedEtag => {
                if request.if_range.as_deref() == Some(ETAG_V1) {
                    full_response(model, Some(ETAG_V2))
                } else {
                    StatusCode::BAD_REQUEST.into_response()
                }
            }

            Scenario::InvalidGguf => full_response(
                b"<html>Esto no es un modelo GGUF</html>".to_vec(),
                Some(ETAG_V1),
            ),

            Scenario::NotFound => StatusCode::NOT_FOUND.into_response(),

            Scenario::Unauthorized => StatusCode::UNAUTHORIZED.into_response(),

            Scenario::Forbidden => StatusCode::FORBIDDEN.into_response(),

            Scenario::Cancellation => {
                if let Some(start) = start {
                    partial_response(&model, start, ETAG_V1)
                } else {
                    cancellation_response(model)
                }
            }

            Scenario::RangeRejected => {
                if call == 1 {
                    StatusCode::RANGE_NOT_SATISFIABLE.into_response()
                } else if request.range.is_none() && request.if_range.is_none() {
                    full_response(model, Some(ETAG_V2))
                } else {
                    StatusCode::BAD_REQUEST.into_response()
                }
            }

            Scenario::RepeatedRangeRejected => StatusCode::RANGE_NOT_SATISFIABLE.into_response(),

            Scenario::InvalidRange => {
                let incorrect_start = start.unwrap_or(0) + 1;
                partial_response(&model, incorrect_start, ETAG_V1)
            }

            Scenario::RetryServer => match call {
                1 => StatusCode::TOO_MANY_REQUESTS.into_response(),
                2 => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                _ => full_response(model, Some(ETAG_V1)),
            },

            Scenario::RetryExhausted => StatusCode::SERVICE_UNAVAILABLE.into_response(),

            Scenario::NoEtag => full_response(model, None),

            Scenario::WeakEtag => full_response(model, Some("W/\"modelo-v1\"")),

            Scenario::SlowHeader => {
                time::sleep(Duration::from_millis(70)).await;
                full_response(model, Some(ETAG_V1))
            }

            Scenario::Redirect => {
                if let Some(start) = start {
                    partial_response(&model, start, ETAG_V1)
                } else {
                    interrupted_response(model)
                }
            }
        }
    }

    async fn write_partial(destination: &Path, data: &[u8], etag: Option<&str>) {
        let paths = DownloadPaths::new(destination);

        fs::write(&paths.part, data).await.unwrap();

        if let Some(etag) = etag {
            fs::write(&paths.etag, etag.as_bytes()).await.unwrap();
        }
    }

    async fn assert_downloaded(destination: &Path, expected: &[u8]) {
        let actual = fs::read(destination).await.unwrap();

        assert_eq!(actual.len(), expected.len());
        assert_eq!(Sha256::digest(&actual), Sha256::digest(expected));
        assert_eq!(actual.as_slice(), expected);

        let paths = DownloadPaths::new(destination);

        assert!(!paths.part.exists());
        assert!(!paths.etag.exists());
    }

    #[tokio::test]
    async fn complete_download_writes_model_and_reports_final_progress() {
        let server = MockServer::start(Scenario::Complete).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let reports = Arc::new(Mutex::new(Vec::<Progress>::new()));
        let captured = reports.clone();

        download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            move |progress| {
                captured.lock().unwrap().push(progress);
            },
        )
        .await
        .unwrap();

        let model = server.model();

        assert_downloaded(&destination, &model).await;

        let requests = server.requests();

        assert_eq!(requests.len(), 1);
        assert!(requests[0].range.is_none());
        assert!(requests[0].if_range.is_none());
        assert_eq!(requests[0].encoding.as_deref(), Some("identity"));

        let reports = reports.lock().unwrap();

        assert!(!reports.is_empty());

        assert_eq!(
            reports.last().copied(),
            Some(Progress {
                received: model.len() as u64,
                total: Some(model.len() as u64),
            })
        );
    }

    #[tokio::test]
    async fn sha_replaces_the_header_check_and_removes_bad_downloads() {
        let server = MockServer::start(Scenario::InvalidGguf).await;
        let directory = TestDirectory::new().await;
        let path = directory.destination();
        let http = test_client();
        let cancel = CancellationToken::new();
        let url = server.url();
        let result = checked(&http, &url, &path, &cancel, |_| {}, Some("incorrecto")).await;
        assert!(result.unwrap_err().to_string().contains("SHA-256"));
        assert!(!path.exists() && !DownloadPaths::new(&path).part.exists());
        let hash = "1d3f4cd5cbdf04c0f64accd358003e05031b6ade8b966f2af9d7cac5443f28d6";
        checked(&http, &url, &path, &cancel, |_| {}, Some(hash)).await.unwrap();
        assert!(path.exists());
    }

    #[tokio::test]
    async fn existing_destination_skips_network_access() {
        let server = MockServer::start(Scenario::NotFound).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let original = b"GGUFmodelo existente";

        fs::write(&destination, original).await.unwrap();

        let reports = Arc::new(Mutex::new(Vec::<Progress>::new()));
        let captured = reports.clone();

        download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            move |progress| captured.lock().unwrap().push(progress),
        )
        .await
        .unwrap();

        assert!(server.requests().is_empty());

        assert_eq!(fs::read(&destination).await.unwrap(), original.as_slice());

        assert_eq!(
            reports.lock().unwrap().as_slice(),
            [Progress {
                received: original.len() as u64,
                total: Some(original.len() as u64),
            }]
        );
    }

    #[tokio::test]
    async fn resumes_with_range_and_strong_if_range() {
        let server = MockServer::start(Scenario::Resume).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let model = server.model();
        let partial_size = 12_345usize;

        write_partial(&destination, &model[..partial_size], Some(ETAG_V1)).await;

        download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

        assert_downloaded(&destination, &model).await;

        let requests = server.requests();

        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].range.as_deref(), Some("bytes=12345-"));
        assert_eq!(requests[0].if_range.as_deref(), Some(ETAG_V1));
    }

    #[tokio::test]
    async fn interrupted_download_resumes_from_received_bytes() {
        let server = MockServer::start(Scenario::Interrupted).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let model = server.model();

        download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

        assert_downloaded(&destination, &model).await;

        let requests = server.requests();

        assert_eq!(requests.len(), 2);
        assert!(requests[0].range.is_none());
        assert!(requests[0].if_range.is_none());

        assert_eq!(
            requests[1].range,
            Some(format!("bytes={}-", model.len() / 2))
        );

        assert_eq!(requests[1].if_range.as_deref(), Some(ETAG_V1));
    }

    #[tokio::test]
    async fn changed_etag_restarts_and_truncates_old_partial() {
        let server = MockServer::start(Scenario::ChangedEtag).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let mut old_model = server.model();

        old_model[4..].fill(0xff);

        write_partial(&destination, &old_model[..20_000], Some(ETAG_V1)).await;

        download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

        assert_downloaded(&destination, &server.model()).await;

        let requests = server.requests();

        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].range.as_deref(), Some("bytes=20000-"));
        assert_eq!(requests[0].if_range.as_deref(), Some(ETAG_V1));
    }

    #[tokio::test]
    async fn partial_without_strong_etag_restarts_from_zero() {
        for etag in [
            None,
            Some("W/\"modelo-v1\""),
            Some("sin-comillas"),
            Some(""),
        ] {
            let server = MockServer::start(Scenario::Complete).await;
            let directory = TestDirectory::new().await;
            let destination = directory.destination();

            let model = server.model();

            write_partial(&destination, &model[..8192], etag).await;

            download(
                &test_client(),
                &server.url(),
                &destination,
                &CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap();

            assert_downloaded(&destination, &model).await;

            let requests = server.requests();

            assert_eq!(requests.len(), 1);
            assert!(requests[0].range.is_none());
            assert!(requests[0].if_range.is_none());
        }
    }

    #[tokio::test]
    async fn complete_download_accepts_missing_or_weak_etag() {
        for scenario in [Scenario::NoEtag, Scenario::WeakEtag] {
            let server = MockServer::start(scenario).await;
            let directory = TestDirectory::new().await;
            let destination = directory.destination();

            download(
                &test_client(),
                &server.url(),
                &destination,
                &CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap();

            assert_downloaded(&destination, &server.model()).await;
            assert_eq!(server.requests().len(), 1);
        }
    }

    #[tokio::test]
    async fn invalid_gguf_removes_partial_and_etag() {
        let server = MockServer::start(Scenario::InvalidGguf).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();
        let paths = DownloadPaths::new(&destination);

        let error = download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();

        assert_eq!(error.to_string(), INVALID_GGUF);
        assert!(!destination.exists());
        assert!(!paths.part.exists());
        assert!(!paths.etag.exists());
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn not_found_fails_immediately() {
        let server = MockServer::start(Scenario::NotFound).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let error = download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();

        assert!(error.to_string().contains("404"));
        assert!(error.to_string().contains("No se ha encontrado"));
        assert_eq!(server.requests().len(), 1);
        assert!(!destination.exists());
    }

    #[tokio::test]
    async fn unauthorized_and_forbidden_are_not_retried() {
        for (scenario, status) in [
            (Scenario::Unauthorized, "401"),
            (Scenario::Forbidden, "403"),
        ] {
            let server = MockServer::start(scenario).await;
            let directory = TestDirectory::new().await;
            let destination = directory.destination();

            let error = download(
                &test_client(),
                &server.url(),
                &destination,
                &CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap_err();

            assert!(error.to_string().contains(status));
            assert_eq!(server.requests().len(), 1);
            assert!(!destination.exists());
        }
    }

    #[tokio::test]
    async fn cancellation_preserves_partial_and_allows_resume() {
        let server = MockServer::start(Scenario::Cancellation).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();
        let paths = DownloadPaths::new(&destination);

        let cancel = CancellationToken::new();
        let trigger = cancel.clone();

        let error = download(
            &test_client(),
            &server.url(),
            &destination,
            &cancel,
            move |progress| {
                if progress.received >= 4096 {
                    trigger.cancel();
                }
            },
        )
        .await
        .unwrap_err();

        assert_eq!(error.to_string(), "Cancelado");
        assert!(!destination.exists());
        assert!(paths.part.exists());
        assert!(paths.etag.exists());

        let partial = fs::read(&paths.part).await.unwrap();

        assert_eq!(partial.len(), 4096);
        assert_eq!(partial.as_slice(), &server.model()[..4096]);

        assert_eq!(fs::read_to_string(&paths.etag).await.unwrap(), ETAG_V1);

        download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

        assert_downloaded(&destination, &server.model()).await;

        let requests = server.requests();

        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].range.as_deref(), Some("bytes=4096-"));
        assert_eq!(requests[1].if_range.as_deref(), Some(ETAG_V1));
    }

    #[tokio::test]
    async fn already_cancelled_download_makes_no_request() {
        let server = MockServer::start(Scenario::Complete).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let cancel = CancellationToken::new();
        cancel.cancel();

        let error = download(&test_client(), &server.url(), &destination, &cancel, |_| {})
            .await
            .unwrap_err();

        assert_eq!(error.to_string(), "Cancelado");
        assert!(server.requests().is_empty());
        assert!(!destination.exists());
    }

    #[tokio::test]
    async fn range_416_restarts_once_without_range() {
        let server = MockServer::start(Scenario::RangeRejected).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let model = server.model();

        write_partial(&destination, &model[..2048], Some(ETAG_V1)).await;

        download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

        assert_downloaded(&destination, &model).await;

        let requests = server.requests();

        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].range.as_deref(), Some("bytes=2048-"));
        assert_eq!(requests[0].if_range.as_deref(), Some(ETAG_V1));
        assert!(requests[1].range.is_none());
        assert!(requests[1].if_range.is_none());
    }

    #[tokio::test]
    async fn repeated_416_stops_after_one_restart() {
        let server = MockServer::start(Scenario::RepeatedRangeRejected).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let error = download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();

        assert!(error.to_string().contains("intervalo"));
        assert_eq!(server.requests().len(), 2);
        assert!(!destination.exists());
    }

    #[tokio::test]
    async fn incorrect_content_range_does_not_corrupt_partial() {
        let server = MockServer::start(Scenario::InvalidRange).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();
        let paths = DownloadPaths::new(&destination);

        let model = server.model();

        write_partial(&destination, &model[..4096], Some(ETAG_V1)).await;

        let error = download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();

        assert!(error.to_string().contains("intervalo incorrecto"));

        assert_eq!(fs::read(&paths.part).await.unwrap(), &model[..4096]);

        assert!(!destination.exists());
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn retries_rate_limits_and_server_errors() {
        let server = MockServer::start(Scenario::RetryServer).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

        assert_downloaded(&destination, &server.model()).await;
        assert_eq!(server.requests().len(), 3);
    }

    #[tokio::test]
    async fn stops_after_five_retries_without_progress() {
        let server = MockServer::start(Scenario::RetryExhausted).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let error = download(
            &test_client(),
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();

        assert!(error.to_string().contains("reintentos"));

        assert_eq!(
            server.requests().len(),
            MAX_RETRIES_WITHOUT_PROGRESS as usize + 1
        );

        assert!(!destination.exists());
    }

    #[tokio::test]
    async fn request_timeout_overrides_client_total_timeout() {
        let server = MockServer::start(Scenario::SlowHeader).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(10))
            .build()
            .unwrap();

        download(
            &client,
            &server.url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

        assert_downloaded(&destination, &server.model()).await;
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn redirect_uses_etag_from_final_response() {
        let server = MockServer::start(Scenario::Redirect).await;
        let directory = TestDirectory::new().await;
        let destination = directory.destination();

        download(
            &test_client(),
            &server.redirect_url(),
            &destination,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();

        assert_downloaded(&destination, &server.model()).await;

        let state = server.state.lock().unwrap();

        assert_eq!(state.redirect_calls, 2);
        assert_eq!(state.requests.len(), 2);

        assert_eq!(state.requests[1].if_range.as_deref(), Some(ETAG_V1));
    }

    #[test]
    fn file_name_decodes_utf8_and_ignores_url_parameters() {
        assert_eq!(
            file_name(
                "https://example.com/models/Mi%20modelo%20%F0%9F%A6%80.gguf?download=true#archivo"
            )
            .unwrap(),
            "Mi modelo 🦀.gguf"
        );

        assert_eq!(
            file_name("https://example.com/Modelo%2BQ4_K_M.gguf").unwrap(),
            "Modelo+Q4_K_M.gguf"
        );

        assert_eq!(
            file_name("https://example.com/Modelo+Q4.gguf").unwrap(),
            "Modelo+Q4.gguf"
        );

        assert_eq!(
            file_name("https://example.com/modelo%2Egguf").unwrap(),
            "modelo.gguf"
        );

        assert_eq!(
            file_name("https://example.com/modelo.GGUF").unwrap(),
            "modelo.GGUF"
        );
    }

    #[test]
    fn file_name_rejects_unsafe_and_invalid_segments() {
        for url in [
            "https://example.com",
            "https://example.com/",
            "https://example.com/models/",
            "https://example.com/.",
            "https://example.com/..",
            "https://example.com/%2E",
            "https://example.com/%2E%2E",
            "https://example.com/modelo.gguf/..",
            "https://example.com/%2Fmodelo.gguf",
            "https://example.com/modelo%2Fotro.gguf",
            "https://example.com/modelo%5Cotro.gguf",
            "https://example.com/modelo\\otro.gguf",
            "https://example.com/C%3Amodelo.gguf",
            "https://example.com/modelo:otro.gguf",
            "https://example.com/modelo%00.gguf",
            "https://example.com/modelo%0A.gguf",
            "https://example.com/modelo%0D.gguf",
            "https://example.com/modelo%7F.gguf",
            "https://example.com/modelo%C2%85.gguf",
            "https://example.com/modelo%FF.gguf",
            "https://example.com/modelo%ZZ.gguf",
            "https://example.com/modelo.bin",
            "https://example.com/modelo.gguf.exe",
            "https://example.com/modelo.txt?file=modelo.gguf",
            "file:///tmp/modelo.gguf",
            "no-es-una-url",
        ] {
            assert!(file_name(url).is_err(), "{url}");
        }
    }

    #[test]
    fn only_https_and_loopback_http_are_allowed() {
        for url in [
            "https://example.com/modelo.gguf",
            "https://huggingface.co/example/model.gguf",
            "http://127.0.0.1:8080/modelo.gguf",
            "http://127.0.0.2/modelo.gguf",
            "http://localhost:9000/modelo.gguf",
            "http://[::1]:8080/modelo.gguf",
        ] {
            assert!(validate_download_url(url).is_ok(), "{url}");
        }

        for url in [
            "http://example.com/modelo.gguf",
            "http://192.168.1.1/modelo.gguf",
            "http://10.0.0.1/modelo.gguf",
            "http://localhost.example.com/modelo.gguf",
            "http://[::2]/modelo.gguf",
            "ftp://example.com/modelo.gguf",
            "file:///tmp/modelo.gguf",
            "https://usuario:clave@example.com/modelo.gguf",
            "modelo.gguf",
        ] {
            assert!(validate_download_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn strong_etags_are_distinguished_from_weak_or_invalid_values() {
        for value in ["\"abc\"", "\"modelo-v1\"", "\"0123456789abcdef\"", "\"\""] {
            let header = HeaderValue::from_str(value).unwrap();

            assert!(is_strong_etag(&header), "{value}");
        }

        for value in [
            "W/\"abc\"",
            "w/\"abc\"",
            "abc",
            "\"sin-cierre",
            "sin-apertura\"",
            "\"a b\"",
            "\"a\"b\"",
            "",
        ] {
            let header = HeaderValue::from_str(value).unwrap();

            assert!(!is_strong_etag(&header), "{value}");
        }
    }

    #[test]
    fn content_range_is_parsed_and_validated() {
        let mut headers = HeaderMap::new();

        headers.insert(
            CONTENT_RANGE,
            HeaderValue::from_static("bytes 100-199/1000"),
        );

        let range = parse_content_range(&headers).unwrap();

        assert_eq!(
            range,
            ContentRange {
                start: 100,
                end: 199,
                total: Some(1000),
            }
        );

        assert_eq!(range.length().unwrap(), 100);

        headers.insert(CONTENT_RANGE, HeaderValue::from_static("bytes 100-199/*"));

        let range = parse_content_range(&headers).unwrap();

        assert_eq!(range.start, 100);
        assert_eq!(range.end, 199);
        assert_eq!(range.total, None);

        for value in [
            "bytes */1000",
            "bytes 200-100/1000",
            "bytes 0-1000/1000",
            "bytes 0-0/0",
            "bytes a-b/100",
            "bytes -1-10/100",
            "bytes 0-10",
            "items 0-10/100",
            "bytes 0-10/abc",
            "bytes 0-10/100/200",
        ] {
            headers.insert(CONTENT_RANGE, HeaderValue::from_str(value).unwrap());

            assert!(parse_content_range(&headers).is_err(), "{value}");
        }
    }

    #[test]
    fn progress_is_throttled_and_final_report_is_always_sent() {
        let reports = Arc::new(Mutex::new(Vec::<Progress>::new()));
        let captured = reports.clone();

        let mut reporter = ProgressReporter::new(move |progress| {
            captured.lock().unwrap().push(progress);
        });

        for received in 1..=100 {
            reporter.report(received, Some(100));
        }

        reporter.finish(100, Some(100));

        let reports = reports.lock().unwrap();

        assert_eq!(reports.len(), 2);

        assert_eq!(
            reports[0],
            Progress {
                received: 1,
                total: Some(100),
            }
        );

        assert_eq!(
            reports[1],
            Progress {
                received: 100,
                total: Some(100),
            }
        );
    }
}

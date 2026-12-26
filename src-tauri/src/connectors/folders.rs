//! Una carpeta de este equipo y su copia en un repositorio: qué ha cambiado y qué
//! no debe salir nunca.

use crate::tools::is_sensitive;
use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const MAX_FILES: usize = 3_000;
const MAX_FILE: u64 = 25_000_000;
const MAX_TOTAL: u64 = 60_000_000;
const MAX_UNPACKED: u64 = 500_000_000;
/// Lo que se vuelve a generar, o es de otro programa.
const SKIPPED: &[&str] = &[".git", ".nova", "node_modules", "target", "__pycache__", ".venv", "venv", ".DS_Store", "Thumbs.db"];

/// De dónde salió una carpeta y cómo estaba la última vez.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    pub repo: String,
    pub base: String,
    pub branch: Option<String>,
    pub pr: Option<u64>,
    /// Lo que había en la carpeta corresponde a este punto.
    pub commit: String,
    /// Está en el repositorio, pero nunca ha llegado a la carpeta: no se ha borrado aquí.
    pub absent: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub sha: String,
    pub mode: String,
}

pub type Remote = BTreeMap<String, Entry>;

#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    pub path: String,
    pub sha: String,
    pub mode: String,
    pub data: Vec<u8>,
}

pub struct Scan {
    root: PathBuf,
    pub files: Vec<Local>,
    /// Se quedan aquí porque pueden llevar claves.
    pub kept: Vec<String>,
}

pub struct Changes {
    pub files: Vec<Local>,
    pub deleted: Vec<String>,
}

/// El nombre que da Git a un contenido.
pub(super) fn blob_sha(data: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", data.len()));
    hash.update(data);
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(unix)]
fn mode(path: &Path) -> &'static str {
    use std::os::unix::fs::PermissionsExt;
    if path.metadata().is_ok_and(|data| data.permissions().mode() & 0o100 != 0) { "100755" } else { "100644" }
}

#[cfg(not(unix))]
fn mode(_: &Path) -> &'static str {
    "100644"
}

/// Una clave escrita dentro de un archivo.
fn has_secret(data: &[u8]) -> bool {
    static SECRET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\bgh[pousr]_[A-Za-z0-9]{36}|\bgithub_pat_[A-Za-z0-9_]{50}|\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{32}|\bAKIA[0-9A-Z]{16}\b|\bAIza[0-9A-Za-z_-]{35}|\bxox[abprs]-[A-Za-z0-9-]{20}|-----BEGIN (?:[A-Z]+ )?PRIVATE KEY-----",
        )
        .unwrap()
    });
    std::str::from_utf8(data).is_ok_and(|text| SECRET.is_match(text))
}

/// Lee lo que se puede subir. Respeta los `.gitignore` de la carpeta.
pub fn scan(root: &Path) -> Result<Scan> {
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .parents(false)
        .ignore(false)
        .git_global(false)
        .git_exclude(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|entry| !SKIPPED.contains(&entry.file_name().to_string_lossy().as_ref()))
        .build();
    let mut scan = Scan { root: root.into(), files: Vec::new(), kept: Vec::new() };
    let mut total = 0;
    for entry in walk {
        let entry = entry.context("no se pudo leer la carpeta")?;
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        let inside = path.strip_prefix(root)?;
        let name = inside.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        if is_sensitive(inside) && !name.ends_with(".example") {
            scan.kept.push(name);
            continue;
        }
        let size = entry.metadata()?.len();
        total += size;
        if size > MAX_FILE {
            bail!("«{name}» ocupa demasiado para subirlo. Añádelo a .gitignore o quítalo de la carpeta.");
        }
        if scan.files.len() >= MAX_FILES || total > MAX_TOTAL {
            bail!("La carpeta es demasiado grande para subirla entera. Añade a .gitignore lo que no haga falta.");
        }
        let data = std::fs::read(path).with_context(|| format!("no se pudo leer {name}"))?;
        if has_secret(&data) {
            bail!("«{name}» parece llevar dentro una clave o una contraseña. No se sube nada hasta que la quites de ahí.");
        }
        scan.files.push(Local { sha: blob_sha(&data), mode: mode(path).into(), path: name, data });
    }
    if scan.files.is_empty() {
        bail!("En esa carpeta no hay archivos que subir.");
    }
    scan.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(scan)
}

/// Lo que ha cambiado aquí desde `before`. Sin enlace, la carpeta no salió del
/// repositorio: se añade y se cambia, pero no se borra nada.
pub fn changes(local: Scan, before: &Remote, link: Option<&Link>) -> Result<Changes> {
    let Scan { root, files, .. } = local;
    let deleted = match link {
        Some(link) => before
            .iter()
            // Los enlaces simbólicos no se descargan ni se suben.
            .filter(|(path, entry)| entry.mode.starts_with("100") && !link.absent.contains(path) && root.join(path).symlink_metadata().is_err())
            .map(|(path, _)| path.clone())
            .collect(),
        None => Vec::new(),
    };
    let changed = |file: &mut Local| match before.get(&file.path) {
        Some(entry) => {
            // Windows no guarda si un archivo se puede ejecutar.
            if cfg!(windows) {
                file.mode.clone_from(&entry.mode);
            }
            entry.sha != file.sha || entry.mode != file.mode
        }
        None => true,
    };
    let files = files.into_iter().filter_map(|mut file| changed(&mut file).then_some(file)).collect();
    Ok(Changes { files, deleted })
}

/// Descomprime lo que da GitHub, que va todo dentro de una carpeta.
pub fn unpack(zip: &[u8], root: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip)).context("la descarga ha llegado dañada")?;
    let mut total = 0;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index)?;
        let Some(path) = file.enclosed_name() else { bail!("La descarga trae una ruta que se sale de la carpeta.") };
        let inside: PathBuf = path.components().skip(1).collect();
        // Un enlace podría llevar fuera a los archivos siguientes.
        if inside.as_os_str().is_empty() || file.is_symlink() {
            continue;
        }
        let target = root.join(&inside);
        if file.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut data = Vec::new();
        file.by_ref().take(MAX_UNPACKED - total + 1).read_to_end(&mut data)?;
        total += data.len() as u64;
        if total > MAX_UNPACKED {
            bail!("El repositorio ocupa demasiado para traerlo aquí.");
        }
        std::fs::write(&target, data)?;
        #[cfg(unix)]
        if file.unix_mode().is_some_and(|mode| mode & 0o100 != 0) {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

/// Lo del repositorio que no ha llegado a la carpeta.
pub fn absent(root: &Path, tree: &Remote) -> Vec<String> {
    tree.keys().filter(|path| root.join(path).symlink_metadata().is_err()).cloned().collect()
}

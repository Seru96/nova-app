//! Copias de cada paso de una app, para volver atrás. No necesitan Git, que en
//! muchos equipos no está instalado.

use super::app::STATE;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

/// La memoria no vuelve atrás: lo aprendido sigue valiendo.
pub const MEMORY: &str = "memoria";
/// Lo que se descarga o se genera, y lo que no es código.
pub const SKIPPED: &[&str] =
    &[".git", "node_modules", "target", ".venv", "venv", "__pycache__", ".pytest_cache", ".build", STATE, MEMORY];
const MAX_FILE: u64 = 5_000_000;
const MAX_FILES: usize = 5_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Version {
    pub number: u32,
    pub title: String,
    pub at: DateTime<Utc>,
    pub files: BTreeMap<String, String>,
}

/// Los archivos de la app, con rutas relativas con «/» y en orden.
pub fn files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // `file_type` no sigue enlaces: nunca se sale de la carpeta.
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() && !SKIPPED.contains(&name.as_str()) {
                pending.push(path);
            } else if kind.is_file() && name != ".DS_Store" && entry.metadata().is_ok_and(|data| data.len() <= MAX_FILE) {
                let inside = path.strip_prefix(root).unwrap_or(&path);
                let parts: Vec<_> = inside.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
                found.push((parts.join("/"), path));
            }
            if found.len() >= MAX_FILES {
                break;
            }
        }
    }
    found.sort();
    found
}

fn folder(root: &Path) -> PathBuf {
    root.join(STATE).join("versiones")
}

pub fn list(root: &Path) -> Vec<Version> {
    let mut found: Vec<Version> = std::fs::read_dir(folder(root))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|extension| extension == "json"))
        .filter_map(|entry| serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok())
        .collect();
    found.sort_by_key(|version| version.number);
    found
}

/// Guarda cómo está la app. Si no ha cambiado nada, devuelve la última copia.
pub fn save(root: &Path, title: &str) -> Result<u32> {
    let store = folder(root).join("contenido");
    std::fs::create_dir_all(&store)?;
    let mut kept = BTreeMap::new();
    for (name, path) in files(root) {
        let bytes = std::fs::read(&path).with_context(|| format!("no se pudo leer {}", path.display()))?;
        let id: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        let copy = store.join(&id);
        if !copy.exists() {
            let temporary = store.join(format!("{id}.tmp"));
            std::fs::write(&temporary, &bytes)?;
            std::fs::rename(&temporary, &copy)?;
        }
        kept.insert(name, id);
    }
    let last = list(root).pop();
    if let Some(last) = last.as_ref().filter(|last| last.files == kept) {
        return Ok(last.number);
    }
    let number = last.map_or(1, |last| last.number + 1);
    let version = Version { number, title: title.into(), at: Utc::now(), files: kept };
    std::fs::write(folder(root).join(format!("{number:05}.json")), serde_json::to_vec_pretty(&version)?)?;
    Ok(number)
}

/// Deja la app como en esa copia. Lo que había se guarda antes.
pub fn restore(root: &Path, number: u32, reason: &str) -> Result<Version> {
    let Some(version) = list(root).into_iter().find(|version| version.number == number) else {
        bail!("No existe la versión {number} de esta app.");
    };
    let store = folder(root).join("contenido");
    let mut contents = Vec::new();
    for (name, id) in &version.files {
        let inside = Path::new(name);
        if !inside.components().all(|part| matches!(part, Component::Normal(_))) || !id.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("La copia {number} está dañada.");
        }
        contents.push((root.join(inside), std::fs::read(store.join(id)).context("A esa copia le falta un archivo.")?));
    }
    save(root, reason)?;
    for (name, path) in files(root) {
        if !version.files.contains_key(&name) {
            std::fs::remove_file(&path).with_context(|| format!("no se pudo quitar {}", path.display()))?;
        }
    }
    for (path, bytes) in contents {
        if std::fs::read(&path).is_ok_and(|now| now == bytes) {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, bytes).with_context(|| format!("no se pudo escribir {}", path.display()))?;
    }
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn going_back_restores_everything_and_loses_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let write = |name: &str, text: &str| {
            std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            std::fs::write(root.join(name), text).unwrap();
        };
        let read = |name: &str| std::fs::read_to_string(root.join(name)).ok();
        write("index.html", "uno");
        write("js/app.js", "a");
        write("node_modules/x/x.js", "ajeno");
        write("memoria/errores.md", "nota");
        let first = save(root, "Primera").unwrap();
        assert_eq!(save(root, "Igual").unwrap(), first, "sin cambios no hay otra copia");
        write("index.html", "roto");
        write("nuevo.js", "b");
        write("memoria/errores.md", "nota nueva");
        std::fs::remove_file(root.join("js/app.js")).unwrap();
        restore(root, first, "Intento fallido").unwrap();
        assert_eq!((read("index.html").as_deref(), read("js/app.js").as_deref()), (Some("uno"), Some("a")));
        assert!(read("nuevo.js").is_none());
        assert_eq!(read("memoria/errores.md").as_deref(), Some("nota nueva"));
        assert!(read("node_modules/x/x.js").is_some());
        // Lo descartado también se puede recuperar.
        let failed = list(root).pop().unwrap();
        assert_eq!(failed.title, "Intento fallido");
        restore(root, failed.number, "Antes de volver").unwrap();
        assert_eq!(read("nuevo.js").as_deref(), Some("b"));
        assert!(restore(root, 99, "").is_err());
    }
}

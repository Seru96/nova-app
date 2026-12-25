//! Los modelos GGUF que hay en una carpeta. Solo lee: nunca copia, mueve ni borra.

use crate::gguf::{self, OwnHeader};
use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

const AWAY: &str = "Está en la nube, sin descargar en este equipo.";
const MAX_DEPTH: usize = 6;
/// Por encima no es una carpeta de modelos: se corta en vez de recorrer el disco.
const MAX_ENTRIES: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OwnModel {
    pub name: String,
    /// Lo que se carga: el archivo o su primera parte.
    pub path: String,
    /// Su archivo de visión, o vacío.
    pub mmproj: String,
    pub size_bytes: u64,
    /// Por qué no se puede usar.
    pub problem: Option<String>,
    /// Está en la nube del sistema y aún no se ha descargado a este equipo.
    pub away: bool,
    #[serde(skip)]
    pub header: Option<OwnHeader>,
}

#[derive(Debug, Serialize)]
pub struct Folder {
    pub path: String,
    pub models: Vec<OwnModel>,
    /// La carpeta no se ha podido leer entera.
    pub problem: Option<String>,
}

struct Read {
    size: u64,
    changed: Option<SystemTime>,
    header: Result<OwnHeader, String>,
}

/// Cabeceras ya leídas. Se vuelven a leer si cambia el archivo.
#[derive(Default)]
pub struct Headers(Mutex<HashMap<PathBuf, Read>>);

impl Headers {
    pub(crate) fn read(&self, file: &File) -> Result<OwnHeader, String> {
        if file.away {
            return Err(AWAY.into());
        }
        if let Some(known) = self.0.lock().unwrap().get(&file.path) {
            if (known.size, known.changed) == (file.size, file.changed) {
                return known.header.clone();
            }
        }
        let header = gguf::read_own_header(&file.path).map_err(|error| format!("{error:#}"));
        self.0
            .lock()
            .unwrap()
            .insert(file.path.clone(), Read { size: file.size, changed: file.changed, header: header.clone() });
        header
    }
}

pub(crate) struct File {
    path: PathBuf,
    size: u64,
    changed: Option<SystemTime>,
    away: bool,
}

/// Lo que iCloud y otros guardan fuera ocupa cero aquí, y leerlo lo descarga.
fn is_away(data: &std::fs::Metadata) -> bool {
    #[cfg(target_os = "ios")]
    use std::os::ios::fs::MetadataExt;
    #[cfg(target_os = "macos")]
    use std::os::macos::fs::MetadataExt;
    /// `SF_DATALESS`, de `sys/stat.h`.
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    const DATALESS: u32 = 0x4000_0000;
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    return data.st_flags() & DATALESS != 0;
    #[cfg(not(any(target_os = "ios", target_os = "macos")))]
    {
        let _ = data;
        false
    }
}

impl File {
    pub fn open(path: PathBuf) -> Option<Self> {
        // Sigue los enlaces: así guarda los archivos la caché de Hugging Face.
        let data = std::fs::metadata(&path).ok().filter(|data| data.is_file())?;
        Some(Self { path, size: data.len(), changed: data.modified().ok(), away: is_away(&data) })
    }

    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
    }
}

pub(crate) struct Contents {
    pub files: Vec<File>,
    folders: Vec<PathBuf>,
}

pub(crate) fn read_folder(folder: &Path) -> std::io::Result<Contents> {
    let mut found = Contents { files: Vec::new(), folders: Vec::new() };
    for entry in std::fs::read_dir(folder)?.flatten() {
        // Ocultos, y los «._modelo.gguf» que deja macOS en otros discos.
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        // Los enlaces a carpetas no se siguen: podrían dar vueltas.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            found.folders.push(entry.path());
        } else if let Some(file) = File::open(entry.path()) {
            found.files.push(file);
        }
    }
    found.files.sort_by(|a, b| a.path.cmp(&b.path));
    found.folders.sort();
    Ok(found)
}

/// Letras y números en minúscula, para comparar nombres escritos de varias formas.
fn plain(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// De qué modelo dice ser un proyector: «mmproj-Chico-4B-F16.gguf» es de «chico4b».
/// Vacío si el nombre no lo dice.
fn projector_owner(file: &File) -> String {
    let name = file.name();
    let words = name.trim_end_matches(".gguf").split(['-', '_', '.']);
    let kept = words.filter(|word| !matches!(*word, "mmproj" | "model" | "f16" | "f32" | "bf16" | "q8" | "0" | "fp16"));
    plain(&kept.collect::<String>())
}

/// F16 funciona en todas las gráficas; BF16 no.
fn projector_rank(file: &File) -> (bool, bool, String) {
    let name = file.name();
    (!(name.contains("f16") && !name.contains("bf16")), name.contains("f32"), name)
}

struct Group {
    first: PathBuf,
    size: u64,
    expected: usize,
    found: usize,
    away: bool,
    header: Result<OwnHeader, String>,
}

impl Group {
    fn problem(&self) -> Option<String> {
        if self.found < self.expected {
            return Some(format!(
                "Está dividido en {} archivos y aquí hay {}. Ponlos todos en la misma carpeta.",
                self.expected, self.found
            ));
        }
        if self.away {
            return Some(AWAY.into());
        }
        match &self.header {
            Ok(header) => header.problem.clone(),
            Err(error) => Some(error.clone()),
        }
    }
}

/// Los modelos que hay directamente en una carpeta.
pub(crate) fn models_in(files: &[File], headers: &Headers) -> Vec<OwnModel> {
    let mut projectors = Vec::new();
    let mut groups: BTreeMap<(String, usize), Group> = BTreeMap::new();
    for file in files.iter().filter(|file| file.name().ends_with(".gguf")) {
        let stem = file.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let (name, parts) = split_part(&stem);
        if let Some(group) = groups.get_mut(&(name.to_string(), parts)).filter(|_| parts > 1) {
            group.found += 1;
            group.size += file.size;
            group.away |= file.away;
            continue;
        }
        let header = headers.read(file);
        if file.name().contains("mmproj") || header.as_ref().is_ok_and(|header| header.projector) {
            projectors.push(file);
            continue;
        }
        let group =
            Group { first: file.path.clone(), size: file.size, expected: parts, found: 1, away: file.away, header };
        groups.insert((name.to_string(), parts), group);
    }
    projectors.sort_by_key(|file| projector_rank(file));

    let shape = |group: &Group| group.header.as_ref().ok().map(|header| (header.architecture.clone(), header.width));
    let mut shapes: Vec<_> = groups.values().map(shape).collect();
    shapes.dedup();
    let alone = groups.len() == 1;
    // Un proyector sin nombre vale para varios solo si son versiones de lo mismo.
    let alike = shapes.len() == 1;
    let mut models: Vec<OwnModel> = groups
        .into_iter()
        .map(|((name, _), group)| {
            let name = plain(&name);
            let named = projectors.iter().find(|file| {
                let owner = projector_owner(file);
                !owner.is_empty() && name.contains(&owner)
            });
            let nameless = || projectors.iter().find(|file| projector_owner(file).is_empty()).filter(|_| alike);
            let any = || projectors.first().filter(|_| alone);
            let mmproj = named.or_else(nameless).or_else(any);
            OwnModel {
                name: file_label(&group.first),
                path: group.first.display().to_string(),
                mmproj: mmproj.map(|file| file.path.display().to_string()).unwrap_or_default(),
                size_bytes: group.size,
                problem: group.problem(),
                away: group.away,
                header: group.header.ok(),
            }
        })
        .collect();

    // El formato de MLX y de Hugging Face: sin decir nada parecería que Nova no lo ve.
    let weights: Vec<&File> = files.iter().filter(|file| file.name().ends_with(".safetensors")).collect();
    if let Some(first) = weights.first() {
        let folder = first.path.parent().unwrap_or(&first.path);
        models.push(OwnModel {
            name: folder.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            path: folder.display().to_string(),
            mmproj: String::new(),
            size_bytes: weights.iter().map(|file| file.size).sum(),
            problem: Some(
                "Está en formato safetensors (el de MLX). Nova usa GGUF: consigue o exporta su versión GGUF.".into(),
            ),
            away: false,
            header: None,
        });
    }
    models
}

pub(crate) fn scan(root: &Path, ours: &Path, headers: &Headers) -> Folder {
    let mut models = Vec::new();
    let mut problem = None;
    let mut entries = 0;
    let mut pending = vec![(root.to_path_buf(), 0)];
    while let Some((folder, depth)) = pending.pop() {
        // Los que descarga Nova ya salen por su cuenta.
        if folder == ours {
            continue;
        }
        let contents = match read_folder(&folder) {
            Ok(contents) => contents,
            Err(error) if depth == 0 => {
                tracing::warn!(%error, carpeta = %folder.display(), "carpeta de modelos ilegible");
                problem = Some("Nova no puede leer esta carpeta. Comprueba que existe, que su disco está conectado y que Nova tiene permiso.".into());
                break;
            }
            Err(_) => continue,
        };
        entries += contents.files.len() + contents.folders.len();
        models.extend(models_in(&contents.files, headers));
        if entries > MAX_ENTRIES {
            problem = Some(
                "Hay demasiados archivos y Nova no los ha mirado todos. Elige una carpeta solo de modelos.".into(),
            );
            break;
        }
        if depth < MAX_DEPTH {
            pending.extend(contents.folders.into_iter().map(|folder| (folder, depth + 1)));
        }
    }
    // Dos archivos iguales en carpetas distintas se distinguen por la carpeta.
    let names: Vec<String> = models.iter().map(|model| model.name.clone()).collect();
    for model in &mut models {
        if names.iter().filter(|name| **name == model.name).count() > 1 {
            if let Some(parent) = Path::new(&model.path).parent().and_then(Path::file_name) {
                model.name = format!("{} · {}", model.name, parent.to_string_lossy());
            }
        }
    }
    models.sort_by_cached_key(|model| (model.problem.is_some(), model.name.to_lowercase()));
    Folder { path: root.display().to_string(), models, problem }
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

/// Nombre legible de un archivo GGUF, sin el número de parte.
pub(crate) fn file_label(path: &Path) -> String {
    let stem = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    match stem.rsplit_once("-of-") {
        Some((start, total)) if total.bytes().all(|b| b.is_ascii_digit()) => {
            start.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('-').to_string()
        }
        _ => stem,
    }
}

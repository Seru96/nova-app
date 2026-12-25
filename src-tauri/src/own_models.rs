//! Modelos del usuario: los GGUF de las carpetas que elige y los que añade
//! sueltos. Nova solo los lee; nunca los copia, los mueve ni los borra.

use crate::brain::Brain;
use crate::model_choice::{self, file_label};
use crate::model_search::{self, OwnHeader};
use crate::models::Models;
use crate::settings::{CustomModel, SharedFolder};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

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
    fn read(&self, file: &File) -> Result<OwnHeader, String> {
        if let Some(known) = self.0.lock().unwrap().get(&file.path) {
            if (known.size, known.changed) == (file.size, file.changed) {
                return known.header.clone();
            }
        }
        let header = model_search::read_own_header(&file.path).map_err(|error| format!("{error:#}"));
        self.0.lock().unwrap().insert(
            file.path.clone(),
            Read { size: file.size, changed: file.changed, header: header.clone() },
        );
        header
    }
}

struct File {
    path: PathBuf,
    size: u64,
    changed: Option<SystemTime>,
}

impl File {
    fn open(path: PathBuf) -> Option<Self> {
        // Sigue los enlaces: así guarda los archivos la caché de Hugging Face.
        let data = std::fs::metadata(&path).ok().filter(|data| data.is_file())?;
        Some(Self { path, size: data.len(), changed: data.modified().ok() })
    }

    fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
    }
}

struct Contents {
    files: Vec<File>,
    folders: Vec<PathBuf>,
}

fn read_folder(folder: &Path) -> std::io::Result<Contents> {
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
        match &self.header {
            Ok(header) => header.problem.clone(),
            Err(error) => Some(error.clone()),
        }
    }
}

/// Los modelos que hay directamente en una carpeta.
fn models_in(files: &[File], headers: &Headers) -> Vec<OwnModel> {
    let mut projectors = Vec::new();
    let mut groups: BTreeMap<(String, usize), Group> = BTreeMap::new();
    for file in files.iter().filter(|file| file.name().ends_with(".gguf")) {
        let stem = file.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let (name, parts) = model_search::split_part(&stem);
        if let Some(group) = groups.get_mut(&(name.to_string(), parts)).filter(|_| parts > 1) {
            group.found += 1;
            group.size += file.size;
            continue;
        }
        let header = headers.read(file);
        if file.name().contains("mmproj") || header.as_ref().is_ok_and(|header| header.projector) {
            projectors.push(file);
            continue;
        }
        let group = Group { first: file.path.clone(), size: file.size, expected: parts, found: 1, header };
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
            problem: Some("Está en formato safetensors (el de MLX). Nova usa GGUF: consigue o exporta su versión GGUF.".into()),
        });
    }
    models
}

fn scan(root: &Path, ours: &Path, headers: &Headers) -> Folder {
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
            problem = Some("Hay demasiados archivos y Nova no los ha mirado todos. Elige una carpeta solo de modelos.".into());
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

/// Lo que hay ahora en las carpetas elegidas.
pub fn folders(models: &Models) -> Vec<Folder> {
    let ours = models.brain.data_dir.join("models");
    let chosen = models.brain.settings().engine.model_folders;
    chosen.iter().map(|folder| scan(Path::new(folder), &ours, &models.headers)).collect()
}

pub fn add_folder(brain: &Brain, path: &str) -> Result<()> {
    let folder = SharedFolder { path: path.into(), write: false }.location()?;
    if !folder.is_dir() {
        bail!("No encuentro la carpeta «{}».", path.trim());
    }
    if SharedFolder::too_wide(&folder) {
        bail!("Esa carpeta abarca demasiado. Elige la carpeta donde guardas los modelos.");
    }
    let mut settings = brain.settings();
    let known = &mut settings.engine.model_folders;
    if known.iter().any(|other| folder.starts_with(other)) {
        bail!("Nova ya busca modelos en esa carpeta.");
    }
    // Si contiene a otra ya elegida, la sustituye: los modelos saldrían dos veces.
    known.retain(|other| !Path::new(other).starts_with(&folder));
    known.push(folder.display().to_string());
    brain.save_settings(settings)
}

/// Deja de buscar en una carpeta. No toca nada de lo que tiene.
pub fn remove_folder(brain: &Brain, path: &str) -> Result<()> {
    let mut settings = brain.settings();
    settings.engine.model_folders.retain(|other| other != path);
    brain.save_settings(settings)
}

/// Añade un GGUF suelto y empieza a usarlo.
pub fn add_file(models: &Models, path: &str) -> Result<()> {
    let brain = &models.brain;
    let path = Path::new(path.trim());
    let file = File::open(path.to_path_buf()).filter(|_| path.is_absolute()).context("No encuentro ese archivo.")?;
    if !file.name().ends_with(".gguf") {
        bail!("Nova usa modelos en formato GGUF: el archivo tiene que acabar en «.gguf».");
    }
    let header = models.headers.read(&file);
    if header.is_ok_and(|header| header.projector) {
        bail!("Ese archivo solo es la visión de un modelo. Elige el archivo del modelo y Nova usará este si están juntos.");
    }
    let folder = path.parent().context("No encuentro la carpeta de ese archivo.")?;
    let contents = read_folder(folder).context("Nova no puede leer la carpeta de ese archivo")?;
    // Se puede haber elegido cualquiera de sus partes.
    let label = file_label(path);
    let found = models_in(&contents.files, &models.headers)
        .into_iter()
        .find(|model| Path::new(&model.path) == path || (model.name == label && model.path.ends_with(".gguf")))
        .context("Nova no reconoce ese archivo como un modelo.")?;
    if let Some(problem) = found.problem {
        bail!("{problem}");
    }
    if brain.busy() {
        bail!("Nova está trabajando. Espera a que termine, o párala, para cambiar de modelo.");
    }
    let mut settings = brain.settings();
    let engine = &mut settings.engine;
    let inside = engine.model_folders.iter().any(|folder| Path::new(&found.path).starts_with(folder));
    if !inside && !engine.custom_models.iter().any(|model| model.path == found.path) {
        engine.custom_models.push(CustomModel { path: found.path.clone(), mmproj: found.mmproj });
        brain.save_settings(settings)?;
    }
    model_choice::choose(models, &format!("local:{}", found.path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::TestBrain;
    use crate::model_search::testing::{gguf, mmproj};
    use std::sync::Arc;

    struct Shelf {
        test: TestBrain,
        models: Arc<Models>,
        root: tempfile::TempDir,
    }

    impl Shelf {
        fn new() -> Self {
            let test = TestBrain::new(&[]);
            let models = Models::new(Arc::clone(&test.brain));
            Self { test, models, root: tempfile::tempdir().unwrap() }
        }

        fn put(&self, name: &str, bytes: &[u8]) -> String {
            let path = self.root.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path.display().to_string()
        }

        fn watch(&self) {
            add_folder(&self.test.brain, &self.root.path().display().to_string()).unwrap();
        }

        fn found(&self) -> Vec<OwnModel> {
            folders(&self.models).remove(0).models
        }

        fn problem(&self, name: &str) -> String {
            self.found().into_iter().find(|model| model.name == name).unwrap().problem.unwrap()
        }
    }

    fn chat() -> Vec<u8> {
        gguf("qwen35", "qwen2", None, None)
    }

    #[tokio::test]
    async fn new_models_show_up_with_their_parts_and_vision() {
        let shelf = Shelf::new();
        shelf.watch();
        assert!(shelf.found().is_empty());

        let small = shelf.put("Nova Chico-Q4_K_M.gguf", &chat());
        let first = shelf.put("grande/Nova-Grande-Q4-00001-of-00002.gguf", &chat());
        shelf.put("grande/Nova-Grande-Q4-00002-of-00002.gguf", b"GGUF resto");
        let eyes = shelf.put("grande/mmproj-F16.gguf", &mmproj("qwen3vl_merger"));
        shelf.put("grande/mmproj-BF16.gguf", &mmproj("qwen3vl_merger"));
        shelf.put(".cache/oculto.gguf", &chat());
        shelf.put("._Nova Chico-Q4_K_M.gguf", b"nada");

        let found = shelf.found();
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|model| model.problem.is_none()), "{found:?}");
        assert_eq!((found[0].path.as_str(), found[0].mmproj.as_str()), (small.as_str(), ""));
        assert_eq!((found[1].path.as_str(), found[1].mmproj.as_str()), (first.as_str(), eyes.as_str()));
        assert_eq!(found[1].name, "Nova-Grande-Q4");
        assert_eq!(found[1].size_bytes, chat().len() as u64 + 10);
    }

    #[tokio::test]
    async fn each_model_gets_its_own_vision() {
        let shelf = Shelf::new();
        shelf.put("Uno-4B-Q4_K_M.gguf", &chat());
        shelf.put("Dos-8B-Q4_K_M.gguf", &gguf("gemma4", "gemma4", None, None));
        let eyes = shelf.put("mmproj-Uno-4B-f16.gguf", &mmproj("qwen3vl_merger"));
        shelf.put("mmproj-F32.gguf", &mmproj("qwen3vl_merger"));
        shelf.watch();
        let found = shelf.found();
        assert_eq!(found[0].name, "Dos-8B-Q4_K_M");
        assert_eq!(found[0].mmproj, "", "un proyector sin nombre no se reparte entre modelos distintos");
        assert_eq!(found[1].mmproj, eyes);
    }

    #[tokio::test]
    async fn what_cannot_be_used_is_explained() {
        let shelf = Shelf::new();
        shelf.put("Raro.gguf", &gguf("inventada", "qwen2", None, None));
        shelf.put("Vectores.gguf", &gguf("nomic-bert", "qwen2", None, None));
        shelf.put("Falta-00001-of-00003.gguf", &chat());
        shelf.put("Falta-00003-of-00003.gguf", b"GGUF");
        shelf.put("Roto.gguf", b"<html>");
        shelf.put("Vacio.gguf", b"");
        shelf.put("Mi MLX/model.safetensors", b"pesos");
        shelf.watch();
        assert!(shelf.problem("Raro").contains("inventada"));
        assert!(shelf.problem("Vectores").contains("no sirve para conversar"));
        assert!(shelf.problem("Falta").contains("3 archivos y aquí hay 2"));
        assert!(shelf.problem("Roto").contains("GGUF"));
        assert!(shelf.problem("Vacio").contains("GGUF"));
        assert!(shelf.problem("Mi MLX").contains("safetensors"));
        // Al sustituirlo por uno bueno se vuelve a leer.
        shelf.put("Roto.gguf", &chat());
        assert!(shelf.found().iter().any(|model| model.name == "Roto" && model.problem.is_none()));
    }

    #[tokio::test]
    async fn folders_are_checked_and_removing_one_keeps_its_files() {
        let shelf = Shelf::new();
        let brain = &shelf.test.brain;
        let model = shelf.put("dentro/Uno.gguf", &chat());
        let root = shelf.root.path().display().to_string();
        let inner = shelf.root.path().join("dentro").display().to_string();
        assert!(add_folder(brain, "/no/existe").is_err());
        assert!(add_folder(brain, "relativa").is_err());
        assert!(add_folder(brain, "/").is_err());
        add_folder(brain, &inner).unwrap();
        add_folder(brain, &root).unwrap();
        assert_eq!(brain.settings().engine.model_folders, std::slice::from_ref(&root), "la de fuera sustituye a la de dentro");
        assert!(add_folder(brain, &inner).is_err());
        remove_folder(brain, &root).unwrap();
        assert!(folders(&shelf.models).is_empty());
        assert!(Path::new(&model).is_file());

        add_folder(brain, &inner).unwrap();
        std::fs::remove_dir_all(&inner).unwrap();
        assert!(folders(&shelf.models)[0].problem.is_some());
    }

    #[cfg(feature = "local-llm")]
    #[tokio::test]
    async fn folder_models_are_chosen_from_the_chat() {
        let shelf = Shelf::new();
        let brain = &shelf.test.brain;
        let model = shelf.put("Uno.gguf", &chat());
        let eyes = shelf.put("mmproj-Uno-f16.gguf", &mmproj("qwen3vl_merger"));
        let broken = shelf.put("Raro.gguf", &gguf("inventada", "qwen2", None, None));
        shelf.watch();
        let names = |models: &Models| {
            model_choice::list(models).unwrap().into_iter().map(|choice| choice.name).collect::<Vec<_>>()
        };
        assert_eq!(names(&shelf.models), ["Uno"]);
        assert!(model_choice::choose(&shelf.models, &format!("local:{broken}")).is_err());
        model_choice::choose(&shelf.models, &format!("local:{model}")).unwrap();
        let engine = brain.settings().engine;
        assert_eq!((engine.model_path.as_str(), engine.mmproj_path.as_str()), (model.as_str(), eyes.as_str()));
        assert!(engine.custom_models.is_empty(), "ya sale por su carpeta");
        // Sin la carpeta, el que se está usando sigue a mano.
        remove_folder(brain, &engine.model_folders[0]).unwrap();
        assert_eq!(brain.settings().engine.custom_models[0].path, model);
        assert_eq!(names(&shelf.models), ["Uno"]);
    }

    #[cfg(feature = "local-llm")]
    #[tokio::test]
    async fn a_single_file_is_added_and_used() {
        let shelf = Shelf::new();
        let brain = &shelf.test.brain;
        let first = shelf.put("Grande-00001-of-00002.gguf", &chat());
        let second = shelf.put("Grande-00002-of-00002.gguf", b"GGUF resto");
        let eyes = shelf.put("mmproj-f16.gguf", &mmproj("qwen3vl_merger"));
        assert!(add_file(&shelf.models, &eyes).unwrap_err().to_string().contains("visión"));
        assert!(add_file(&shelf.models, &shelf.put("notas.txt", b"hola")).is_err());
        assert!(add_file(&shelf.models, "/no/existe.gguf").is_err());
        assert!(add_file(&shelf.models, &shelf.put("otra/Raro.gguf", &gguf("inventada", "", None, None))).is_err());
        add_file(&shelf.models, &second).unwrap();
        let engine = brain.settings().engine;
        assert_eq!((engine.model_path, engine.mmproj_path), (first, eyes));
        assert_eq!(engine.custom_models.len(), 1);
    }
}

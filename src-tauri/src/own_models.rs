//! Modelos del usuario: los GGUF de las carpetas que elige y los que añade
//! sueltos. Nova solo los lee; nunca los copia, los mueve ni los borra.

use crate::brain::Brain;
use crate::model_choice;
use crate::model_files::{file_label, models_in, read_folder, scan, File, Folder};
use crate::models::Models;
use crate::settings::{CustomModel, SharedFolder};
use anyhow::{bail, Context, Result};
use std::path::Path;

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
    use crate::gguf::testing::{gguf, mmproj};
    use crate::model_files::OwnModel;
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
            path.components().collect::<std::path::PathBuf>().display().to_string()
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

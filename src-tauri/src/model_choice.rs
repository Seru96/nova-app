//! El selector de modelos del chat: qué se puede elegir y cómo se cambia.

use crate::model_files::file_label;
use crate::models::Models;
use crate::protocol::ProjectModel;
use crate::settings::{CloudProvider, CustomModel, EnginePolicy, EngineSettings};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// En la memoria de este equipo.
    Local,
    /// En los servidores de un proveedor, con la clave del usuario.
    Cloud,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelChoice {
    pub id: String,
    pub name: String,
    pub place: Place,
    /// Proveedor, si es de la nube.
    pub provider: Option<&'static str>,
    /// Es el que contesta ahora.
    pub active: bool,
}

/// Adónde lleva cada opción.
enum Target {
    Local(CustomModel),
    Cloud(CloudProvider),
}

pub const PROVIDERS: [(CloudProvider, &str, &str); 3] = [
    (CloudProvider::Claude, "cloud:claude", "Claude"),
    (CloudProvider::Openai, "cloud:openai", "OpenAI"),
    (CloudProvider::Gemini, "cloud:gemini", "Gemini"),
];

fn cloud_model(settings: &EngineSettings, provider: CloudProvider) -> &str {
    match provider {
        CloudProvider::Claude => &settings.claude_model,
        CloudProvider::Openai => &settings.openai_model,
        CloudProvider::Gemini => &settings.gemini_model,
    }
}

fn options(models: &Models) -> Result<Vec<(ModelChoice, Target)>> {
    let brain = &models.brain;
    let settings = brain.settings().engine;
    // Sin motor no contesta nadie, pero se puede elegir igualmente.
    let on_cloud = brain.engines.interactive().is_ok_and(|engine| !engine.is_local());
    let current = settings.model_path.trim();
    let mut found: Vec<(ModelChoice, Target)> = Vec::new();

    if cfg!(feature = "local-llm") {
        let installed = models.installed()?.into_iter().map(|model| {
            let show = |path: &Path| path.display().to_string();
            let mmproj = model.mmproj.as_deref().map(show).unwrap_or_default();
            (model.name, CustomModel { path: show(&model.model), mmproj })
        });
        // El que está en uso puede ser anterior a que Nova recordara los demás.
        let in_use = CustomModel { path: current.into(), mmproj: settings.mmproj_path.trim().into() };
        let custom = settings.custom_models.iter().cloned().chain([in_use]);
        let in_folders: Vec<(String, CustomModel)> = crate::own_models::folders(models)
            .into_iter()
            .flat_map(|folder| folder.models)
            .filter(|model| model.problem.is_none())
            .map(|model| (model.name, CustomModel { path: model.path, mmproj: model.mmproj }))
            .collect();
        let custom = custom.map(|model| {
            let known = in_folders.iter().find(|(_, other)| other.path == model.path);
            match known {
                // El proyector que haya puesto el usuario gana al que está al lado.
                Some((name, other)) if model.mmproj.is_empty() => (name.clone(), other.clone()),
                Some((name, _)) => (name.clone(), model),
                None => (file_label(Path::new(&model.path)), model),
            }
        });
        for (name, model) in installed.chain(custom).chain(in_folders.iter().cloned()) {
            let id = format!("local:{}", model.path);
            if model.path.is_empty() || !Path::new(&model.path).is_file() || found.iter().any(|(known, _)| known.id == id) {
                continue;
            }
            let active = !on_cloud && Path::new(current) == Path::new(&model.path);
            found.push((ModelChoice { id, name, place: Place::Local, provider: None, active }, Target::Local(model)));
        }
    }
    for (provider, id, label) in PROVIDERS {
        let name = cloud_model(&settings, provider).trim();
        if name.is_empty() || !brain.engines.cloud_ready(provider)? {
            continue;
        }
        let choice = ModelChoice {
            id: id.into(),
            name: name.into(),
            place: Place::Cloud,
            provider: Some(label),
            active: on_cloud && settings.cloud_provider == provider,
        };
        found.push((choice, Target::Cloud(provider)));
    }
    Ok(found)
}

pub fn list(models: &Models) -> Result<Vec<ModelChoice>> {
    Ok(options(models)?.into_iter().map(|(choice, _)| choice).collect())
}

/// Cambia el modelo que contesta en el chat y los agentes. El correo sigue en
/// local, como siempre.
pub fn choose(models: &Models, id: &str) -> Result<()> {
    let brain = &models.brain;
    let (choice, target) = options(models)?
        .into_iter()
        .find(|(choice, _)| choice.id == id)
        .context("Ese modelo ya no está disponible.")?;
    let local = matches!(target, Target::Local(_));
    if !choice.active {
        // A mitad de un objetivo, los pasos siguientes irían a otro modelo.
        if brain.busy() {
            bail!("Nova está trabajando. Espera a que termine, o párala, para cambiar de modelo.");
        }
        let mut settings = brain.settings();
        let engine = &mut settings.engine;
        match target {
            Target::Local(model) => {
                engine.model_path = model.path;
                engine.mmproj_path = model.mmproj;
                if engine.policy == EnginePolicy::Cloud {
                    engine.policy = engine.local_policy;
                }
            }
            Target::Cloud(provider) => {
                engine.cloud_provider = provider;
                engine.policy = EnginePolicy::Cloud;
            }
        }
        brain.save_settings(settings)?;
    }
    if local {
        brain.engines.preload_local();
    }
    Ok(())
}

/// Lo que hay que guardar para usar ese modelo solo en un proyecto.
pub fn for_project(models: &Models, id: &str) -> Result<ProjectModel> {
    let (choice, target) =
        options(models)?.into_iter().find(|(choice, _)| choice.id == id).context("Ese modelo ya no está disponible.")?;
    let mmproj = match target {
        Target::Local(model) => model.mmproj,
        Target::Cloud(_) => String::new(),
    };
    Ok(ProjectModel { id: choice.id, name: choice.name, mmproj })
}

/// Quita de la lista un modelo que Nova no descargó. Su archivo no se toca.
pub async fn forget(models: &Models, path: &str) -> Result<()> {
    let brain = &models.brain;
    let mut settings = brain.settings();
    let in_use = settings.engine.model_path.trim() == path;
    if !settings.engine.custom_models.iter().any(|model| model.path == path) {
        bail!("Ese modelo ya no está en la lista.");
    }
    if in_use {
        if brain.busy() {
            bail!("Nova está trabajando con ese modelo. Espera a que termine, o párala, para quitarlo.");
        }
        settings.engine.model_path.clear();
        settings.engine.mmproj_path.clear();
        // Al guardar se vuelve a apuntar el que se deja de usar: se quita después.
        brain.save_settings(settings)?;
        settings = brain.settings();
    }
    settings.engine.custom_models.retain(|model| model.path != path);
    brain.save_settings(settings)?;
    if in_use {
        brain.engines.unload_local().await;
    }
    Ok(())
}

/// Al guardar ajustes: anota la política a la que volver desde la nube y los
/// modelos propios, para poder elegirlos otra vez.
pub fn remember(old: &EngineSettings, new: &mut EngineSettings, data_dir: &Path) {
    if new.policy != EnginePolicy::Cloud {
        new.local_policy = new.policy;
    } else if old.policy != EnginePolicy::Cloud {
        new.local_policy = old.policy;
    }
    let ours = data_dir.join("models");
    // Los de las carpetas elegidas ya salen solos.
    let folders = new.model_folders.clone();
    let own = |path: &str| {
        let path = Path::new(path.trim());
        !path.as_os_str().is_empty() && !path.starts_with(&ours) && !folders.iter().any(|folder| path.starts_with(folder))
    };
    if own(&old.model_path) && old.model_path != new.model_path {
        let known = new.custom_models.iter().any(|model| model.path == old.model_path.trim());
        if !known {
            let model = CustomModel { path: old.model_path.trim().into(), mmproj: old.mmproj_path.trim().into() };
            new.custom_models.push(model);
        }
    }
    if own(&new.model_path) {
        let model = CustomModel { path: new.model_path.trim().into(), mmproj: new.mmproj_path.trim().into() };
        match new.custom_models.iter_mut().find(|known| known.path == model.path) {
            Some(known) => *known = model,
            None => new.custom_models.push(model),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::TestBrain;
    use crate::protocol::ChatMode;
    use std::sync::Arc;

    fn active(models: &Models) -> Vec<String> {
        list(models).unwrap().into_iter().filter(|choice| choice.active).map(|choice| choice.name).collect()
    }

    #[cfg(feature = "local-llm")]
    #[tokio::test]
    async fn models_are_switched_with_their_own_vision_and_policy() {
        let test = TestBrain::new(&[]);
        let models = Models::new(Arc::clone(&test.brain));
        let file = |name: &str| {
            let path = test.folder.path().join(name);
            std::fs::write(&path, "GGUF").unwrap();
            path.display().to_string()
        };
        let (big, eyes, small) = (file("Qwen4-00001-of-00002.gguf"), file("mmproj.gguf"), file("Chico.gguf"));
        assert!(list(&models).unwrap().is_empty());

        // Primero uno y luego otro, escritos en Ajustes.
        let mut settings = test.brain.settings();
        settings.engine.policy = EnginePolicy::Local;
        (settings.engine.model_path, settings.engine.mmproj_path) = (big.clone(), eyes.clone());
        test.brain.save_settings(settings.clone()).unwrap();
        settings = test.brain.settings();
        (settings.engine.model_path, settings.engine.mmproj_path) = (small.clone(), String::new());
        test.brain.save_settings(settings).unwrap();
        assert_eq!(active(&models), ["Chico"]);

        // La nube solo aparece con su clave.
        assert!(choose(&models, "cloud:claude").is_err());
        test.brain.secrets.set("claude_api_key", "clave").unwrap();
        choose(&models, "cloud:claude").unwrap();
        assert_eq!(active(&models), ["claude-opus-5-6"]);
        assert_eq!(list(&models).unwrap().len(), 3);

        choose(&models, &format!("local:{big}")).unwrap();
        let engine = test.brain.settings().engine;
        assert_eq!((engine.model_path, engine.mmproj_path), (big, eyes));
        assert_eq!(engine.policy, EnginePolicy::Local, "«Solo local» no se pierde al pasar por la nube");
        assert_eq!(active(&models), ["Qwen4"]);

        std::fs::remove_file(&small).unwrap();
        assert!(choose(&models, &format!("local:{small}")).is_err());
        assert!(choose(&models, "local:/etc/passwd").is_err());
    }

    #[tokio::test]
    async fn forgetting_a_model_keeps_its_file() {
        let test = TestBrain::new(&[]);
        let models = Models::new(Arc::clone(&test.brain));
        let paths = ["Uno.gguf", "Dos.gguf"].map(|name| {
            let path = test.folder.path().join(name);
            std::fs::write(&path, "GGUF").unwrap();
            path.display().to_string()
        });
        for path in &paths {
            let mut settings = test.brain.settings();
            settings.engine.model_path = path.clone();
            test.brain.save_settings(settings).unwrap();
        }
        let known = || test.brain.settings().engine.custom_models.into_iter().map(|model| model.path).collect::<Vec<_>>();
        assert_eq!(known(), paths);

        // El que no se usa, sin tocar el que sí.
        forget(&models, &paths[0]).await.unwrap();
        assert_eq!(known(), [paths[1].clone()]);
        assert_eq!(test.brain.settings().engine.model_path, paths[1]);
        assert!(forget(&models, &paths[0]).await.is_err());

        // El que está en uso.
        forget(&models, &paths[1]).await.unwrap();
        assert!(known().is_empty() && test.brain.settings().engine.model_path.is_empty());
        assert!(paths.iter().all(|path| Path::new(path).is_file()));
    }

    #[tokio::test]
    async fn the_model_does_not_change_in_the_middle_of_a_goal() {
        let test = TestBrain::new(&["Hola"]);
        let models = Models::new(Arc::clone(&test.brain));
        test.brain.secrets.set("gemini_api_key", "clave").unwrap();
        test.brain.send_chat(None, "Hola", ChatMode::Chat, Default::default()).unwrap();
        assert!(choose(&models, "cloud:gemini").unwrap_err().to_string().contains("trabajando"));
    }

    #[test]
    fn labels_drop_the_part_number() {
        assert_eq!(file_label(Path::new("/m/Qwen4-35B-UD-IQ4_XS-00001-of-00003.gguf")), "Qwen4-35B-UD-IQ4_XS");
        assert_eq!(file_label(Path::new("/m/best-of-all.gguf")), "best-of-all");
    }
}

//! Lo que el usuario cambia a mano en un texto, un programa o una página, y
//! las versiones anteriores, también de los Word.

use super::{Api, ApiError, App, Server, SAVING};
use crate::documents::replace_file;
use crate::office::{word, Format};
use crate::previews::{self, MAX_TEXT_BYTES};
use crate::protocol::{Artifact, ArtifactKind, ArtifactVersion, ServerEvent};
use anyhow::Context;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;

/// En JSON, un carácter puede ocupar varias veces lo que ocupa en el archivo.
const TEXT_BODY: usize = MAX_TEXT_BYTES * 6 + 1024;

pub(super) fn routes() -> Router<Arc<Server>> {
    Router::new()
        .route("/artifacts/{id}/text", put(update).layer(DefaultBodyLimit::max(TEXT_BODY)))
        .route("/artifacts/{id}/versions", get(versions))
        .route("/artifacts/{id}/versions/{version}", post(restore))
}

#[derive(Deserialize)]
struct TextUpdate {
    content: String,
    /// `updated_at` de lo que se abrió para editar.
    base: DateTime<Utc>,
    /// Guardar aunque haya cambiado: lo que hubiera queda como versión anterior.
    #[serde(default)]
    replace: bool,
}

fn gone() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "Ese documento ya no existe.".into())
}

async fn update(State(server): App, Path(id): Path<String>, Json(edit): Json<TextUpdate>) -> Api<Json<Artifact>> {
    let changed =
        || ApiError(StatusCode::CONFLICT, "El documento ha cambiado en el ordenador desde que lo abriste.".into());
    let _guard = SAVING.lock().await;
    let brain = &server.brain;
    let store = &brain.store;
    let mut artifact = store.artifact(&id)?.ok_or_else(gone)?;
    if artifact.kind.is_file() || artifact.kind == ArtifactKind::Image {
        return Err(ApiError(StatusCode::BAD_REQUEST, "Este archivo no se puede editar como texto.".into()));
    }
    if artifact.updated_at != edit.base && !edit.replace {
        return Err(changed());
    }
    let path = artifact.path.as_ref().map(PathBuf::from);
    if let Some(path) = &path {
        match tokio::fs::read(path).await {
            Ok(bytes) => {
                let current = String::from_utf8(bytes)
                    .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "El archivo ya no es de texto.".into()))?;
                if current != artifact.content {
                    if !edit.replace {
                        return Err(changed());
                    }
                    store.keep_version(&artifact)?;
                    artifact.content = current;
                }
            }
            // Lo han borrado: guardar lo vuelve a crear.
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(anyhow::Error::from(error).into()),
        }
    }
    // El editor solo conoce «\n»: el archivo conserva sus saltos de línea de Windows.
    let content = if artifact.content.contains("\r\n") {
        edit.content.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        edit.content
    };
    if content.len() > MAX_TEXT_BYTES {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, "El texto es demasiado largo.".into()));
    }
    store.keep_version(&artifact)?;
    if let Some(path) = &path {
        replace_file(path, content.as_bytes()).await?;
        // Desde ahora es del usuario: el agente pregunta antes de cambiarlo.
        artifact.external = true;
        store.forget_file(&id)?;
    }
    artifact.content = content;
    artifact.updated_at = Utc::now();
    let workspace = brain.settings().workspace(&brain.data_dir);
    let preview = |page: &Artifact| {
        let path = page.path.as_ref().filter(|_| page.kind == ArtifactKind::Html)?;
        previews::own_bundle(std::path::Path::new(path), &page.content, &workspace, &brain.data_dir)
    };
    artifact.preview = preview(&artifact);
    store.save_artifact(&artifact)?;
    brain.emit(ServerEvent::ArtifactCompleted { artifact: artifact.clone() });

    // Las páginas que usan este archivo cambian con él.
    if path.is_some_and(|path| previews::is_page_part(&path)) {
        for mut page in store.artifacts(&artifact.conversation_id)? {
            if page.kind != ArtifactKind::Html || page.path.is_none() {
                continue;
            }
            let renewed = preview(&page);
            if renewed != page.preview {
                page.preview = renewed;
                page.updated_at = Utc::now();
                store.save_artifact(&page)?;
                brain.emit(ServerEvent::ArtifactCompleted { artifact: page });
            }
        }
    }
    Ok(Json(artifact))
}

/// Cómo estaba antes, de lo más reciente a lo más antiguo.
async fn versions(State(server): App, Path(id): Path<String>) -> Api<Json<Vec<ArtifactVersion>>> {
    let store = &server.brain.store;
    let current = store.artifact(&id)?.ok_or_else(gone)?;
    let mut versions = store.versions(&id).context("No se han podido leer las versiones anteriores.")?;
    versions.retain(|version| current.kind.is_file() || version.content != current.content);
    Ok(Json(versions))
}

/// Vuelve a una versión anterior de un documento. La de ahora queda guardada.
async fn restore(State(server): App, Path((id, version)): Path<(String, i64)>) -> Api<Json<Artifact>> {
    let _guard = SAVING.lock().await;
    let brain = &server.brain;
    let store = &brain.store;
    let mut artifact = store.artifact(&id)?.ok_or_else(gone)?;
    let (text, file) = store.version(&id, version)?.ok_or_else(gone)?;
    match (artifact.kind, file) {
        (ArtifactKind::Word, file) => {
            let bytes = match file {
                Some(bytes) => bytes,
                // De antes de tener archivo solo está su texto.
                None => {
                    let title = artifact.title.trim_end_matches(".docx").to_string();
                    let made = tokio::task::spawn_blocking(move || Format::Word.render(&text, &title, false)).await;
                    made.map_err(|_| anyhow::anyhow!("No se ha podido convertir el documento."))??.bytes
                }
            };
            let path = PathBuf::from(store.file_path(&id)?.or(artifact.path.take()).ok_or_else(gone)?);
            match tokio::fs::read(&path).await {
                Ok(current) => store.keep_file(&id, artifact.updated_at, &current)?,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    if let Some((_, saved)) = store.file(&id)? {
                        store.keep_file(&id, artifact.updated_at, &saved)?;
                    }
                }
                Err(error) => return Err(anyhow::Error::from(error).into()),
            }
            artifact.content = word::read(&bytes)?;
            replace_file(&path, &bytes).await?;
            artifact.path = Some(path.to_string_lossy().into_owned());
            artifact.external = true;
            store.forget_file(&id)?;
        }
        // Todavía es solo texto.
        (ArtifactKind::Document, None) if artifact.path.is_none() => {
            store.keep_version(&artifact)?;
            artifact.content = text;
        }
        _ => return Err(ApiError(StatusCode::BAD_REQUEST, "Esa versión se recupera desde el editor.".into())),
    }
    artifact.updated_at = Utc::now();
    store.save_artifact(&artifact)?;
    brain.emit(ServerEvent::ArtifactCompleted { artifact: artifact.clone() });
    Ok(Json(artifact))
}

#[cfg(test)]
mod tests {
    use super::super::tests::start;
    use super::*;
    use crate::protocol::Conversation;
    use crate::brain::testing::TestBrain;
    use serde_json::json;

    #[tokio::test]
    async fn edits_keep_the_previous_version() {
        let test = TestBrain::new(&[]);
        let (server, url) = start(&test).await;
        let store = &test.brain.store;
        let now = Utc::now();
        let conversation =
            Conversation { project_id: None, task: None, main: false, id: "c".into(), title: "t".into(), updated_at: now };
        store.save_conversation(&conversation).unwrap();
        let code = Artifact {
            id: "a".into(),
            conversation_id: "c".into(),
            title: "Suma".into(),
            kind: ArtifactKind::Code,
            language: None,
            preview: None,
            path: None,
            external: false,
            created_in: None,
            from_photo: false,
            image_sources: Vec::new(),
            content: "uno".into(),
            updated_at: now,
        };
        store.save_artifact(&code).unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let put = |id: &str, base: DateTime<Utc>, content: &str, replace: bool| {
            http.put(format!("{url}/api/v1/artifacts/{id}/text"))
                .json(&json!({ "base": base, "content": content, "replace": replace }))
        };
        let save = |id: &str, base: DateTime<Utc>, content: &str, replace: bool| {
            put(id, base, content, replace).bearer_auth(server.token()).send()
        };
        let texts = |id: &str| store.versions(id).unwrap().into_iter().map(|v| v.content).collect::<Vec<_>>();

        assert_eq!(put("a", now, "dos", false).send().await.unwrap().status(), 401);
        let saved = save("a", now, "dos", false).await.unwrap().json::<Artifact>().await.unwrap();
        assert!(saved.content == "dos" && saved.path.is_none() && !saved.external);
        assert_eq!(texts("a"), ["uno"]);
        // Otro dispositivo partía de la versión anterior.
        assert_eq!(save("a", now, "tres", false).await.unwrap().status(), 409);
        assert_eq!(save("a", now, "tres", true).await.unwrap().status(), 200);
        assert_eq!(texts("a"), ["dos", "uno"]);

        // Un archivo del disco, con saltos de línea de Windows.
        let path = test.folder.path().join("notas.txt");
        std::fs::write(&path, "a\r\nb").unwrap();
        let file = Artifact {
            id: "b".into(),
            content: "a\r\nb".into(),
            path: Some(path.to_string_lossy().into_owned()),
            ..code.clone()
        };
        store.save_artifact(&file).unwrap();
        let saved = save("b", now, "a\nc", false).await.unwrap().json::<Artifact>().await.unwrap();
        assert!(saved.external);
        assert_eq!(std::fs::read(&path).unwrap(), b"a\r\nc");
        std::fs::write(&path, "externo").unwrap();
        assert_eq!(save("b", saved.updated_at, "d", false).await.unwrap().status(), 409);
        assert_eq!(std::fs::read(&path).unwrap(), b"externo");
        assert_eq!(save("b", saved.updated_at, "d", true).await.unwrap().status(), 200);
        assert_eq!(std::fs::read(&path).unwrap(), b"d");
        assert_eq!(texts("b"), ["externo", "a\r\nc", "a\r\nb"]);

        // La página enseña el estilo que se acaba de cambiar.
        let web = tempfile::tempdir().unwrap();
        let (style, page) = (web.path().join("estilo.css"), web.path().join("index.html"));
        std::fs::write(&style, "p{color:red}").unwrap();
        let html = "<link rel=\"stylesheet\" href=\"estilo.css\"><p>Hola</p>";
        std::fs::write(&page, html).unwrap();
        let at = |id: &str, path: &std::path::Path, kind, content: &str| Artifact {
            id: id.into(),
            kind,
            content: content.into(),
            path: Some(path.to_string_lossy().into_owned()),
            ..code.clone()
        };
        store.save_artifact(&at("p", &page, ArtifactKind::Html, html)).unwrap();
        store.save_artifact(&at("s", &style, ArtifactKind::Code, "p{color:red}")).unwrap();
        assert_eq!(save("s", now, "p{color:blue}", false).await.unwrap().status(), 200);
        assert!(store.artifact("p").unwrap().unwrap().preview.unwrap().contains("color:blue"));

        store.save_artifact(&Artifact { id: "w".into(), kind: ArtifactKind::Word, ..code }).unwrap();
        assert_eq!(save("w", now, "x", false).await.unwrap().status(), 400);
        let list = http.get(format!("{url}/api/v1/artifacts/a/versions")).bearer_auth(server.token()).send();
        assert_eq!(list.await.unwrap().json::<Vec<ArtifactVersion>>().await.unwrap().len(), 2);
    }
}

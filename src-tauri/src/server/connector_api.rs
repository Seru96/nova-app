//! Conectores: la lista, su inicio de sesión, sus permisos y dónde están apagados.

use super::*;
use crate::connectors::{Credentials, Permission, Shown};

pub(super) fn routes() -> Router<Arc<Server>> {
    Router::new()
        .route("/connectors", get(list).post(add))
        .route("/connectors/{id}", delete(remove))
        .route("/connectors/{id}/connect", post(connect).delete(cancel))
        .route("/connectors/{id}/permissions", put(allow))
        .route("/connectors/off/{project}", get(off).put(set_off))
}

async fn list(State(server): App) -> Json<Vec<Shown>> {
    server.brain.connectors.refresh_old();
    Json(server.brain.connectors.list())
}

#[derive(Deserialize)]
struct Added {
    name: String,
    url: String,
}

async fn add(State(server): App, Json(added): Json<Added>) -> Api<Json<Value>> {
    let id = server.brain.connectors.add(&added.name, &added.url)?;
    Ok(Json(json!({ "id": id })))
}

async fn connect(State(server): App, Path(id): Path<String>, Json(given): Json<Credentials>) -> Api<Json<Vec<Shown>>> {
    let connectors = &server.brain.connectors;
    if let Some(url) = connectors.connect(&id, given).await? {
        // La vuelta del inicio de sesión llega a este equipo, así que se abre aquí
        // aunque lo pida el móvil.
        if let Err(error) = tauri_plugin_opener::open_url(url.as_str(), None::<&str>) {
            connectors.stop_waiting(&id);
            return Err(anyhow::anyhow!("no se pudo abrir el navegador: {error}").into());
        }
    }
    Ok(Json(connectors.list()))
}

async fn cancel(State(server): App, Path(id): Path<String>) -> Json<Value> {
    server.brain.connectors.stop_waiting(&id);
    Json(json!({}))
}

async fn remove(State(server): App, Path(id): Path<String>) -> Api<Json<Value>> {
    server.brain.connectors.remove(&id)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Allowed {
    tools: Vec<String>,
    permission: Permission,
}

async fn allow(State(server): App, Path(id): Path<String>, Json(allowed): Json<Allowed>) -> Api<Json<Value>> {
    server.brain.connectors.allow(&id, &allowed.tools, allowed.permission)?;
    Ok(Json(json!({})))
}

async fn off(State(server): App, Path(project): Path<String>) -> Api<Json<Vec<String>>> {
    Ok(Json(server.brain.store.connectors_off_in(&project)?))
}

async fn set_off(State(server): App, Path(project): Path<String>, Json(off): Json<Vec<String>>) -> Api<Json<Value>> {
    server.brain.store.set_connectors_off(&project, &off)?;
    Ok(Json(json!({})))
}

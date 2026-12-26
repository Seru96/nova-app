use super::*;

pub(super) fn routes() -> Router<Arc<Server>> {
    Router::new()
        .route("/projects", get(list).post(create))
        .route("/projects/{id}", get(detail).put(update).delete(remove))
        .route("/projects/{id}/notes", post(note))
        .route("/projects/{id}/notes/{item}", delete(remove_note))
        .route("/projects/{id}/files", post(upload).layer(DefaultBodyLimit::max(MAX_MESSAGE_BYTES)))
        .route("/projects/{id}/files/{item}", delete(remove_file))
        .route("/projects/{id}/resume", post(resume))
        .route("/projects/{id}/stop", post(stop))
        .route("/conversations/{id}/project", put(move_chat))
}

#[derive(Deserialize)]
struct Changes {
    name: Option<String>,
    goal: Option<String>,
    instructions: Option<String>,
    /// El id del modelo, o vacío para usar el de Nova.
    coordinator: Option<String>,
    agents: Option<String>,
}

fn save(server: &Server, mut p: Project, changes: Changes, new: bool) -> Result<Json<Project>> {
    if let Some(name) = changes.name {
        p.name = name;
    }
    if let Some(goal) = changes.goal {
        p.goal = goal;
    }
    if let Some(instructions) = changes.instructions {
        p.instructions = instructions;
    }
    let brain = &server.brain;
    for (chosen, model) in [(changes.coordinator, &mut p.coordinator), (changes.agents, &mut p.agents)] {
        if let Some(id) = chosen {
            *model = if id.is_empty() { None } else { Some(crate::model_choice::for_project(&server.models, &id)?) };
        }
    }
    let project = brain.store.save_project(&p, new)?;
    if new {
        brain.emit(ServerEvent::ConversationUpserted { conversation: brain.store.main_chat(&project.id)? });
    }
    Ok(changed(brain, project))
}

fn changed(brain: &Brain, project: Project) -> Json<Project> {
    brain.emit(ServerEvent::ProjectUpserted { project: project.clone() });
    Json(project)
}

async fn list(State(s): App) -> Api<Json<Vec<Project>>> {
    Ok(Json(s.brain.store.projects()?))
}

async fn create(State(s): App, Json(body): Json<Changes>) -> Api<Json<Project>> {
    let now = chrono::Utc::now();
    Ok(save(
        &s,
        Project { id: new_id(), created_at: now, updated_at: now, ..Default::default() },
        body,
        true,
    )?)
}

async fn update(State(s): App, Path(id): Path<String>, Json(body): Json<Changes>) -> Api<Json<Project>> {
    Ok(s.brain.with_members(|| save(&s, s.brain.store.project(&id)?, body, false))?)
}

async fn detail(State(s): App, Path(id): Path<String>) -> Api<Json<Value>> {
    let db = &s.brain.store;
    Ok(Json(json!({"project":db.project(&id)?,"main":db.main_chat(&id)?,"notes":db.notes(&id)?,"files":db.project_files(&id)?,
        "apps":crate::builder::summaries(&s.brain, &id)})))
}

#[derive(Deserialize)]
struct DeleteOptions {
    #[serde(default)]
    conversations: bool,
}

async fn remove(State(s): App, Path(id): Path<String>, Query(opts): Query<DeleteOptions>) -> Api<Json<Value>> {
    s.brain.delete_project(&id, opts.conversations)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct Note {
    text: String,
}

async fn note(State(s): App, Path(id): Path<String>, Json(body): Json<Note>) -> Api<Json<Project>> {
    Ok(s.brain.with_members(|| Ok(changed(&s.brain, s.brain.store.add_note(&id, &body.text, None)?)))?)
}

async fn upload(State(s): App, Path(id): Path<String>, Json(body): Json<FileUpload>) -> Api<Json<Project>> {
    let attachments = Attachments::read(vec![], vec![body]).await?;
    let file = attachments.files.first().context("Elige un archivo.")?;
    Ok(s.brain.with_members(|| Ok(changed(&s.brain, s.brain.store.add_project_file(&id, file)?)))?)
}

async fn remove_note(State(s): App, Path((id, item)): Path<(String, String)>) -> Api<Json<Project>> {
    Ok(s.brain.with_members(|| Ok(changed(&s.brain, s.brain.store.remove_item(&id, &item, false)?)))?)
}

async fn remove_file(State(s): App, Path((id, item)): Path<(String, String)>) -> Api<Json<Project>> {
    Ok(s.brain.with_members(|| Ok(changed(&s.brain, s.brain.store.remove_item(&id, &item, true)?)))?)
}

async fn move_chat(State(s): App, Path(id): Path<String>, Json(body): Json<Value>) -> Api<Json<Conversation>> {
    let project = if body.is_null() {
        None
    } else {
        match body.get("project_id") {
            Some(Value::Null) => None,
            value => Some(value.and_then(Value::as_str).context("Indica el proyecto.")?),
        }
    };
    Ok(Json(s.brain.move_chat(&id, project)?))
}

async fn resume(State(s): App, Path(id): Path<String>) -> Api<Json<Value>> {
    s.brain.resume_project(&id)?;
    Ok(Json(json!({})))
}

async fn stop(State(s): App, Path(id): Path<String>) -> Api<Json<Value>> {
    s.brain.stop_project(&id)?;
    Ok(Json(json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::TestBrain;
    use crate::server::tests::start;
    #[tokio::test]
    async fn project_events_require_explicit_opt_in_on_both_transports() {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let test = TestBrain::new(&[]);
        let (server, url) = start(&test).await;
        for suffix in ["", "?protocol=5", "?protocol=6"] {
            let wants_projects = suffix == "?protocol=6";
            let ws = format!("{}/api/v1/ws{suffix}", url.replacen("http", "ws", 1));
            let mut request = ws.as_str().into_client_request().unwrap();
            request.headers_mut().insert("Authorization", format!("Bearer {}", server.token()).parse().unwrap());
            let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
            let mut response = test
                .brain
                .http
                .get(format!("{url}/api/v1/events{suffix}"))
                .bearer_auth(server.token())
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                assert!(socket.next().await.unwrap().unwrap().into_text().unwrap().contains("snapshot"));
                let mut stream = String::new();
                while !stream.contains("snapshot") {
                    stream.push_str(&String::from_utf8_lossy(&response.chunk().await.unwrap().unwrap()));
                }
                test.brain.emit(ServerEvent::ProjectDeleted { project_id: new_id() });
                test.brain.emit(ServerEvent::Pong);
                let first = socket.next().await.unwrap().unwrap().into_text().unwrap();
                assert!(first.contains(if wants_projects { "project_deleted" } else { "pong" }));
                while !stream.contains("\"pong\"") {
                    stream.push_str(&String::from_utf8_lossy(&response.chunk().await.unwrap().unwrap()));
                }
                assert_eq!(stream.contains("project_deleted"), wants_projects);
            })
            .await
            .unwrap();
        }
    }

    #[test]
    fn only_protocol_six_or_later_receives_project_events() {
        let now = chrono::Utc::now();
        let project = Project {
            id: new_id(),
            name: "Viaje".into(),
            goal: String::new(),
            instructions: String::new(),
            created_at: now,
            updated_at: now,
            ..Default::default()
        };
        let deleted = ServerEvent::ProjectDeleted { project_id: project.id.clone() };
        let saved = ServerEvent::ProjectUpserted { project };
        for version in [None, Some(5), Some(6), Some(7)] {
            let sub = Subscription { protocol: version };
            assert_eq!(sub.accepts(&deleted), version >= Some(6));
            assert_eq!(sub.accepts(&saved), version >= Some(6));
            assert!(sub.accepts(&ServerEvent::Pong));
        }
    }
}

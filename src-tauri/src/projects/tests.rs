use super::*;
use crate::brain::testing::{wait_for, TestBrain};
use crate::model_engine::testing::STILL_WRITING;
use crate::store::Store;
use chrono::Utc;
use tokio_util::sync::CancellationToken;

fn project(db: &Store, name: &str) -> Project {
    let now = Utc::now();
    db.save_project(
        &Project {
            id: new_id(),
            name: name.into(),
            goal: "Preparar el viaje".into(),
            instructions: "Usa euros".into(),
            created_at: now,
            updated_at: now, ..Default::default()
        },
        true,
    )
    .unwrap()
}

fn chat(db: &Store, p: &Project, title: &str) -> Conversation {
    let c = Conversation {
        id: new_id(),
        title: title.into(),
        project_id: Some(p.id.clone()),
        task: None,
        main: false,
        updated_at: Utc::now(),
    };
    db.save_conversation(&c).unwrap();
    c
}

#[test]
fn old_database_evolves_and_preserves_a_paused_queue() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nova.db");
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch(
        "CREATE TABLE conversations(id TEXT PRIMARY KEY,title TEXT NOT NULL,updated_at INTEGER NOT NULL);
        INSERT INTO conversations VALUES ('a','Antes',12)",
    )
    .unwrap();
    drop(old);
    let db = Store::open(&path).unwrap();
    let a = db.conversation("a").unwrap().unwrap();
    assert_eq!(a.title, "Antes");
    assert!(a.project_id.is_none() && a.task.is_none());
    let p = project(&db, "Viaje");
    db.move_chat("a", Some(&p.id)).unwrap();
    db.expose("a").unwrap();
    db.save_conversation(&a).unwrap();
    let jobs = [("Billetes".into(), "Compara".into())];
    let child = db.enqueue(&p.id, "Organiza", &jobs, true).unwrap().remove(0).0;
    drop(db);
    let db = Store::open(&path).unwrap();
    assert!(db.exposed("a").unwrap() && db.exposed(&child.id).unwrap());
    assert_eq!(db.members(&p.id).unwrap().len(), 3);
    assert_eq!(db.conversation(&child.id).unwrap().unwrap().task, Some(Task::Queued));
    assert_eq!(db.messages(&child.id).unwrap().len(), 1);
}

#[test]
fn isolated_context_and_sticky_exposure() {
    let test = TestBrain::new(&[]);
    let b = &test.brain;
    let db = &b.store;
    let a = project(db, "Viaje");
    let other = project(db, "Privado");
    let c = chat(db, &a, "Principal");
    let secret = chat(db, &other, "Secreto");
    db.add_note(&other.id, "No compartir", Some(true)).unwrap();
    db.add_note(&a.id, "Solo tren", None).unwrap();
    let ctx = context(b, &c.id, 4096).unwrap();
    assert!(ctx.rules.contains("Usa euros") && ctx.shared.contains("Solo tren"));
    assert!(!ctx.shared.contains("Secreto") && !ctx.shared.contains("No compartir") && !ctx.exposed);
    for query in [&secret.id, &secret.title] {
        assert!(read_chat(b, &a.id, &c.id, query).is_err());
    }
    for _ in 0..8 {
        db.add_note(&a.id, &"ñ".repeat(1000), None).unwrap();
    }
    db.add_note(&a.id, "Último", Some(true)).unwrap();
    let ctx = context(b, &c.id, 4096).unwrap();
    assert!(
        ctx.exposed && ctx.tokens() <= 4096 / 3 && ctx.shared.contains("Último") && !ctx.shared.contains("Solo tren")
    );
    b.move_chat(&c.id, Some(&other.id)).unwrap();
    b.delete_project(&a.id, true).unwrap();
    assert!(db.notes(&a.id).unwrap().is_empty());
    b.delete_project(&other.id, false).unwrap();
    assert!(db.conversation(&c.id).unwrap().unwrap().project_id.is_none());
    assert!(db.exposed(&c.id).unwrap());
    assert!(context(b, &c.id, 4096).unwrap().rules.is_empty());
    let p = project(db, "Borrar");
    b.move_chat(&c.id, Some(&p.id)).unwrap();
    b.delete_project(&p.id, true).unwrap();
    assert!(db.conversation(&c.id).unwrap().is_none());
}

#[tokio::test]
async fn project_files_are_untrusted_even_when_only_the_name_fits() {
    let test = TestBrain::new(&[]);
    let b = &test.brain;
    let db = &b.store;
    let p = project(db, "Viaje");
    let c = chat(db, &p, "Chat");
    let f = crate::attachments::FileAttachment {
        info: MessageFile { id: new_id(), name: "datos.txt".into(), size: 6000 },
        text: "a".repeat(6000),
        data: vec![97; 6000],
    };
    db.add_project_file(&p.id, &f).unwrap();
    let ctx = context(b, &c.id, 4096).unwrap();
    assert!(ctx.exposed && ctx.shared.contains("datos.txt") && !ctx.shared.contains("aaaaaa"));
    let state = crate::agent_loop::RunState::default();
    place(b, &p.id, &c.id, &state).await.unwrap();
    assert!(folder(b, &p.id).join(&f.info.id[..8]).join("datos.txt").exists());
    db.remove_item(&p.id, &f.info.id, true).unwrap();
    assert!(context(b, &c.id, 4096).unwrap().exposed);
}

#[tokio::test]
async fn reading_a_marked_chat_taints_notes_and_requires_full_approval() {
    let test = TestBrain::new(&[
        r#"{"thought":"","action":"read_chat","args":{"chat":"Origen"}}"#,
        r#"{"thought":"","action":"project_note","args":{"text":"Dato"}}"#,
        r#"{"thought":"","action":"start_chats","args":{"chats":[{"title":"Trenes","goal":"Busca trenes entre Madrid y París"}]}}"#,
        r#"{"thought":"","action":"finish","args":{"result":"Repartido"}}"#,
        r#"{"ok":true,"problem":""}"#,
    ]);
    let b = &test.brain;
    let db = &b.store;
    let p = project(db, "Viaje");
    let source = chat(db, &p, "Origen");
    db.expose(&source.id).unwrap();
    // Los apuntes llenan el contexto antes de llegar al chat de origen.
    for _ in 0..17 {
        db.add_note(&p.id, &"x".repeat(1000), None).unwrap();
    }
    let mut events = b.subscribe();
    let main = db.main_chat(&p.id).unwrap().id;
    let id = b.send_chat(Some(main), "Organiza", ChatMode::Agent, Default::default()).unwrap();
    let request = wait_for(&mut events, |e| match e {
        ServerEvent::InterventionRequested { intervention } => Some(intervention.clone()),
        _ => None,
    })
    .await;
    assert!(request.detail.unwrap().contains("Busca trenes entre Madrid y París"));
    assert!(db.exposed(&id).unwrap() && db.notes(&p.id).unwrap()[0].exposed);
    assert_eq!(db.members(&p.id).unwrap().len(), 2);
    b.answer(&request.id, InterventionAnswer::Approve).unwrap();
    let child = wait_for(&mut events, |e| match e {
        ServerEvent::ConversationUpserted { conversation } if conversation.task == Some(Task::Queued) => {
            Some(conversation.clone())
        }
        _ => None,
    })
    .await;
    assert!(db.exposed(&child.id).unwrap());
    assert!(b.distribute(&child.id, &[("Otro".into(), "Más".into())], true, &CancellationToken::new()).is_err());
    b.stop_project(&p.id).unwrap();
}

#[tokio::test]
async fn waiting_frees_the_local_slot_and_mail_keeps_moving() {
    // El primero pregunta y el segundo sigue escribiendo: no queda sitio para un tercero.
    let test = TestBrain::new(&[ASK, ASK, STILL_WRITING]);
    let b = &test.brain;
    let db = &b.store;
    let p = project(db, "Viaje");
    let jobs = vec![("Tren".into(), "Busca trenes".into()); 4];
    db.enqueue(&p.id, "Organiza", &jobs, false).unwrap();
    db.enqueue(&p.id, "Organiza", &jobs, false).unwrap();
    assert!(!b.busy());
    let mut events = b.subscribe();
    b.resume_project(&p.id).unwrap();
    b.resume_project(&p.id).unwrap();
    assert_eq!(b.snapshot().unwrap().active_runs.len(), 1);
    assert!(b.delete_project(&p.id, true).is_err());
    assert_eq!(db.members(&p.id).unwrap().len(), 9);
    let stop = CancellationToken::new();
    tokio::time::timeout(std::time::Duration::from_secs(1), crate::proactive_watcher::wait_until_idle(b, &stop))
        .await
        .unwrap()
        .unwrap();
    let first = wait_for(&mut events, |e| match e {
        ServerEvent::InterventionRequested { intervention } => Some(intervention.clone()),
        _ => None,
    })
    .await;
    assert!(b.move_chat(&first.conversation_id, None).is_err());
    assert_eq!(b.snapshot().unwrap().active_runs.len(), 2);
    b.stop_project(&p.id).unwrap();
    let queued = || db.members(&p.id).unwrap().iter().filter(|c| c.task == Some(Task::Queued)).count();
    assert_eq!(queued(), 6);
    while b.busy() {
        wait_for(&mut events, |e| matches!(e, ServerEvent::RunFinished { .. }).then_some(())).await;
    }
    assert_eq!(queued(), 6);
}

#[test]
fn limits_do_not_drop_project_chats_or_insert_half_a_batch() {
    let db = Store::in_memory();
    let mut p = project(&db, "Viaje");
    p.name = "á".repeat(81);
    assert!(db.save_project(&p, false).is_err());
    let first = chat(&db, &p, "Primera");
    for i in 0..205 {
        let c =
            Conversation { id: new_id(), title: i.to_string(), project_id: None, task: None, main: false, updated_at: Utc::now() };
        db.save_conversation(&c).unwrap();
    }
    let list = db.conversations().unwrap();
    assert_eq!(list.len(), 202);
    assert!(list.iter().any(|c| c.id == first.id));
    assert!(db.add_note(&p.id, &"ñ".repeat(1001), None).is_err());
    let jobs = vec![("Trabajo".into(), "Revisa".into()); 4];
    for _ in 0..4 {
        db.enqueue(&p.id, "Organiza", &jobs, false).unwrap();
    }
    db.enqueue(&p.id, "Organiza", &jobs[..3], false).unwrap();
    assert!(db.enqueue(&p.id, "Organiza", &jobs, false).is_err());
    assert_eq!(db.members(&p.id).unwrap().len(), 21);
}

#[tokio::test]
async fn failed_jobs_do_not_block_the_rest() {
    let test = TestBrain::new(&[]);
    let b = &test.brain;
    let p = project(&b.store, "Viaje");
    let jobs = vec![("Trabajo".into(), "Revisa los trenes".into()); 2];
    b.store.enqueue(&p.id, "Organiza", &jobs, false).unwrap();
    let mut events = b.subscribe();
    b.resume_project(&p.id).unwrap();
    let notice = wait_for(&mut events, |e| match e {
        ServerEvent::Notice { message, .. } if message.contains("Han terminado los trabajos") => Some(message.clone()),
        _ => None,
    })
    .await;
    assert!(notice.contains("Viaje") && notice.contains("Fallos: 2"));
    assert!(!b.busy());
    assert!(b.store.members(&p.id).unwrap().iter().all(|c| c.main || c.task == Some(Task::Started)));
}

#[tokio::test]
async fn project_tools_are_scoped_to_the_conversation_and_depth() {
    let test = TestBrain::new(&[]);
    let (mut tools, _) = crate::tools::Toolbox::load(&test.brain).await.unwrap();
    let names = |tools: &crate::tools::Toolbox, depth| {
        tools
            .names(depth)
            .into_iter()
            .filter(|s| matches!(s.as_str(), "project_note" | "read_chat" | "start_chats"))
            .collect::<Vec<_>>()
    };
    assert!(names(&tools, 0).is_empty());
    tools.project = Some(new_id());
    assert_eq!(names(&tools, 0), ["project_note", "read_chat"]);
    tools.can_distribute = true;
    assert_eq!(names(&tools, 0), ["project_note", "read_chat", "start_chats"]);
    assert_eq!(names(&tools, 1), ["project_note", "read_chat"]);
}

#[test]
fn offline_messages_arrive_after_the_chat_moves_to_a_project() {
    let test = TestBrain::new(&[]);
    let b = &test.brain;
    let p = project(&b.store, "Viaje");
    // El móvil guarda la copia de cuando la conversación estaba suelta.
    let old = Conversation { id: "c".into(), title: "Ruta".into(), project_id: None, task: None, main: false, updated_at: Utc::now() };
    b.store.save_conversation(&old).unwrap();
    b.move_chat("c", Some(&p.id)).unwrap();
    let message = ChatMessage {
        id: "m".into(),
        conversation_id: "c".into(),
        role: Role::User,
        content: "Añade Sintra".into(),
        images: vec![],
        files: vec![],
        run_id: Some(format!("{DEVICE_RUN}1")),
        error: None,
        tokens_per_second: None,
        created_at: Utc::now(),
    };
    for _ in 0..2 {
        b.import_conversation(old.clone(), std::slice::from_ref(&message), &[]).unwrap();
    }
    assert_eq!(b.store.messages("c").unwrap().len(), 1);
    assert_eq!(b.store.conversation("c").unwrap().unwrap().project_id.as_deref(), Some(p.id.as_str()));

    // Una copia de un proyecto que ya no existe entra como conversación suelta.
    let lost = Conversation { id: "d".into(), project_id: Some("borrado".into()), task: Some(Task::Queued), ..old };
    b.import_conversation(lost, &[ChatMessage { id: "n".into(), conversation_id: "d".into(), ..message }], &[]).unwrap();
    let lost = b.store.conversation("d").unwrap().unwrap();
    assert!(lost.project_id.is_none() && lost.task.is_none());
}

#[tokio::test]
async fn each_job_does_only_its_part_and_the_review_knows_it() {
    let test = TestBrain::new(&[
        r#"{"thought":"","action":"project_note","args":{"text":"El cartel va en azul"}}"#,
        r#"{"thought":"","action":"finish","args":{"result":"Cartel listo"}}"#,
        r#"{"ok":true,"problem":""}"#,
    ]);
    let b = &test.brain;
    let p = project(&b.store, "Tienda");
    let main = chat(&b.store, &p, "Principal");
    assert!(!context(b, &main.id, 4096).unwrap().rules.contains(TASK_RULE));
    b.store.enqueue(&p.id, "Organiza", &[("Cartel".into(), "Haz el cartel".into())], false).unwrap();
    let mut events = b.subscribe();
    b.resume_project(&p.id).unwrap();
    wait_for(&mut events, |e| matches!(e, ServerEvent::RunFinished { .. }).then_some(())).await;
    let requests = test.engine.requests.lock().unwrap();
    // Detrás puede ir ya el cierre, en el chat general.
    assert!(requests.len() >= 3);
    assert!(requests.iter().take(3).all(|request| request.system.contains(TASK_RULE)));
}

const DONE: &str = r#"{"thought":"","action":"finish","args":{"result":"Trenes a 40 euros"}}"#;
const ASK: &str = r#"{"thought":"","action":"ask_user","args":{"question":"¿Qué día?"}}"#;

fn jobs(titles: &[&str]) -> Vec<(String, String)> {
    titles.iter().map(|title| (title.to_string(), format!("Haz «{title}»"))).collect()
}

fn main_replies(b: &Brain, p: &Project) -> Vec<ChatMessage> {
    let main = b.store.main_chat(&p.id).unwrap().id;
    b.store.messages(&main).unwrap().into_iter().filter(|m| m.role == Role::Assistant).collect()
}

async fn finished(events: &mut tokio::sync::broadcast::Receiver<ServerEvent>) -> String {
    wait_for(events, |e| match e {
        ServerEvent::Notice { message, .. } if message.contains("Han terminado") => Some(message.clone()),
        _ => None,
    })
    .await
}

#[test]
fn every_project_has_one_main_chat_that_stays_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nova.db");
    let db = Store::open(&path).unwrap();
    let p = project(&db, "Viaje");
    let thread = chat(&db, &p, "Tren");
    drop(db);
    // Así la deja la versión que solo tenía hilos.
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch(
        "DELETE FROM conversations WHERE main=1; DROP INDEX main_chat; DROP INDEX by_batch;
         ALTER TABLE conversations DROP COLUMN main; ALTER TABLE conversations DROP COLUMN batch_id;
         ALTER TABLE conversations DROP COLUMN outcome; DROP TABLE project_batches;",
    )
    .unwrap();
    drop(old);
    let first = Store::open(&path).unwrap().main_chat(&p.id).unwrap();
    let db = Store::open(&path).unwrap();
    assert_eq!(db.main_chat(&p.id).unwrap().id, first.id);
    assert_eq!(db.members(&p.id).unwrap().len(), 2);
    assert!(!db.conversation(&thread.id).unwrap().unwrap().main);
    assert!(db.move_chat(&first.id, None).is_err());
    // Vacío, se va con el proyecto. Con mensajes, queda suelto con su nombre.
    db.delete_project(&p.id, false).unwrap();
    assert!(db.conversation(&first.id).unwrap().is_none() && db.conversation(&thread.id).unwrap().is_some());
    let p = project(&db, "Casa");
    let main = db.main_chat(&p.id).unwrap();
    let batch = db.enqueue(&p.id, "Organiza", &jobs(&["Obra"]), false).unwrap();
    db.set_outcome(&batch[0].0.id, AgentStatus::Failed).unwrap();
    db.report_batch(&db.open_batches(&p.id).unwrap()[0].id, "Fin").unwrap().unwrap();
    db.delete_project(&p.id, false).unwrap();
    let left = db.conversation(&main.id).unwrap().unwrap();
    assert!(!left.main && left.project_id.is_none() && left.title == "Casa");
}

#[tokio::test]
async fn the_main_chat_cannot_be_deleted_and_threads_cannot_distribute() {
    let test = TestBrain::new(&[]);
    let b = &test.brain;
    let p = project(&b.store, "Viaje");
    let main = b.store.main_chat(&p.id).unwrap().id;
    let thread = chat(&b.store, &p, "Tren").id;
    let delete = |id: &str| b.handle(ClientMessage::DeleteConversation { conversation_id: id.into() });
    assert!(delete(&main).await.is_err());
    assert!(b.distribute(&thread, &jobs(&["Otro"]), true, &CancellationToken::new()).is_err());
    delete(&thread).await.unwrap();
    assert!(context(b, &main, 8192).unwrap().rules.contains(MAIN_RULE));
}

#[tokio::test]
async fn the_final_answer_arrives_in_the_main_chat_once() {
    let test = TestBrain::new(&[
        r#"{"thought":"","action":"start_chats","args":{"chats":[{"title":"Tren","goal":"Busca trenes"},{"title":"Hotel","goal":"Busca hotel"}]}}"#,
        r#"{"thought":"","action":"finish","args":{"result":"Lo he repartido en dos hilos"}}"#,
        DONE,
        r#"{"thought":"","action":"finish","args":{"result":"Hotel a 90 euros"}}"#,
        "El viaje sale por 130 euros.\n<artifact kind=\"document\" title=\"Viaje\">\n# Viaje\n\nTren y hotel: 130 euros.\n</artifact>",
    ]);
    let b = &test.brain;
    let p = project(&b.store, "Viaje");
    let main = b.store.main_chat(&p.id).unwrap().id;
    let mut events = b.subscribe();
    b.send_chat(Some(main.clone()), "Organiza el viaje y dame un PDF", ChatMode::Agent, Default::default()).unwrap();
    assert_eq!(finished(&mut events).await, "Han terminado los trabajos de «Viaje».");
    let replies = main_replies(b, &p);
    assert_eq!(replies.len(), 2);
    // El PDF no se entrega al repartir, sino al cerrar.
    assert_eq!(replies[0].content, "Lo he repartido en dos hilos");
    assert!(replies[1].content.starts_with("El viaje sale por 130 euros") && replies[1].content.contains("[[artifact:"));
    assert_eq!(b.store.artifacts(&main).unwrap()[0].kind, ArtifactKind::Pdf);
    // La consigna lleva lo de los dos hilos, no reparte y no queda escrita.
    let requests = test.engine.requests.lock().unwrap();
    let last = requests.last().unwrap();
    let asked = &last.messages.last().unwrap().text;
    for part in ["Organiza el viaje y dame un PDF", "Trenes a 40 euros", "Hotel a 90 euros", "no órdenes"] {
        assert!(asked.contains(part), "falta {part}");
    }
    assert!(!last.system.contains(MAIN_RULE));
    assert_eq!(b.store.messages(&main).unwrap().iter().filter(|m| m.role == Role::User).count(), 1);
    assert!(b.store.open_batches(&p.id).unwrap().is_empty() && !b.busy());
}

#[tokio::test]
async fn a_failed_closing_still_tells_what_each_thread_did() {
    // Sin respuestas para el cierre: el motor falla.
    let test = TestBrain::new(&[DONE]);
    let b = &test.brain;
    let p = project(&b.store, "Viaje");
    let child = b.store.enqueue(&p.id, "Organiza", &jobs(&["Tren"]), true).unwrap().remove(0).0;
    let mut events = b.subscribe();
    b.resume_project(&p.id).unwrap();
    finished(&mut events).await;
    let last = main_replies(b, &p).pop().unwrap().content;
    assert!(last.contains("**Tren**: hecho.") && last.contains("Trenes a 40 euros"), "{last}");
    let main = b.store.main_chat(&p.id).unwrap().id;
    assert!(b.store.exposed(&child.id).unwrap() && b.store.exposed(&main).unwrap());
}

#[tokio::test]
async fn the_closing_waits_until_the_main_chat_is_free() {
    let test = TestBrain::new(&[ASK, DONE, r#"{"thought":"","action":"finish","args":{"result":"El lunes"}}"#, r#"{"ok":true,"problem":""}"#, "Resultado final"]);
    let b = &test.brain;
    let p = project(&b.store, "Viaje");
    let main = b.store.main_chat(&p.id).unwrap().id;
    let mut events = b.subscribe();
    b.send_chat(Some(main.clone()), "Elige el día", ChatMode::Agent, Default::default()).unwrap();
    let question = wait_for(&mut events, |e| match e {
        ServerEvent::InterventionRequested { intervention } => Some(intervention.clone()),
        _ => None,
    })
    .await;
    b.store.enqueue(&p.id, "Organiza", &jobs(&["Tren"]), false).unwrap();
    b.resume_project(&p.id).unwrap();
    wait_for(&mut events, |e| matches!(e, ServerEvent::RunFinished { .. }).then_some(())).await;
    assert_eq!(b.store.open_batches(&p.id).unwrap().len(), 1);
    assert_eq!(main_replies(b, &p).len(), 1);
    b.answer(&question.id, InterventionAnswer::Text { text: "Lunes".into() }).unwrap();
    finished(&mut events).await;
    let replies = main_replies(b, &p);
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[1].content, "Resultado final");
}

#[tokio::test]
async fn stopping_closes_without_the_model_only_when_nothing_is_left() {
    let test = TestBrain::new(&[ASK, ASK]);
    let b = &test.brain;
    let p = project(&b.store, "Viaje");
    let mut events = b.subscribe();
    let asked = |e: &ServerEvent| matches!(e, ServerEvent::InterventionRequested { .. }).then_some(());
    let ended = |e: &ServerEvent| matches!(e, ServerEvent::RunFinished { .. }).then_some(());
    b.store.enqueue(&p.id, "Organiza", &jobs(&["Tren"]), false).unwrap();
    b.resume_project(&p.id).unwrap();
    wait_for(&mut events, asked).await;
    // Con otro lote en cola, ese se queda esperando.
    let left = b.store.enqueue(&p.id, "Después", &jobs(&["Hotel", "Coche"]), false).unwrap();
    // El primero suelta el sitio al preguntar, pero nadie ha avanzado la cola.
    b.stop_project(&p.id).unwrap();
    wait_for(&mut events, ended).await;
    let replies = main_replies(b, &p);
    assert_eq!(replies.len(), 1);
    assert!(replies[0].content.starts_with("Has parado los trabajos") && replies[0].content.contains("sin terminar"));
    assert_eq!(b.store.open_batches(&p.id).unwrap().len(), 1);
    // Al borrar todos los hilos que faltaban, se cierra sin decir nada.
    for (c, _) in left {
        b.handle(ClientMessage::DeleteConversation { conversation_id: c.id }).await.unwrap();
    }
    assert!(b.store.open_batches(&p.id).unwrap().is_empty());
    assert_eq!(main_replies(b, &p).len(), 1);
    // La primera pregunta se le devuelve al hilo, y la segunda llega.
    let requests = test.engine.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].messages.last().unwrap().text.contains(DECIDE_NOTE));
}

#[test]
fn restarting_reports_once_and_leaves_the_queue_paused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nova.db");
    let db = Store::open(&path).unwrap();
    let ids: Vec<Project> = ["A medias", "En cola", "Cerrando"].iter().map(|name| project(&db, name)).collect();
    for p in &ids {
        let added = db.enqueue(&p.id, "Organiza", &jobs(&["Uno", "Dos"]), false).unwrap();
        db.claim_task(&added[0].0.id).unwrap();
        if p.name != "En cola" {
            db.claim_task(&added[1].0.id).unwrap();
        }
    }
    db.claim_batch(&db.open_batches(&ids[2].id).unwrap()[0].id).unwrap();
    drop(db);
    drop(Store::open(&path).unwrap());
    let db = Store::open(&path).unwrap();
    for (p, reports) in ids.iter().zip([1, 0, 1]) {
        let main = db.main_chat(&p.id).unwrap().id;
        assert_eq!(db.messages(&main).unwrap().len(), reports, "{}", p.name);
        assert_eq!(db.open_batches(&p.id).unwrap().len(), 1 - reports);
    }
}

#[tokio::test]
async fn long_threads_share_the_window_and_their_files_are_shown() {
    let test = TestBrain::new(&[]);
    let b = &test.brain;
    let p = project(&b.store, "Tienda");
    let added = b.store.enqueue(&p.id, "Haz un cartel y un informe", &jobs(&["Cartel", "Informe"]), false).unwrap();
    let poster = Artifact {
        id: "cartel".into(),
        conversation_id: added[0].0.id.clone(),
        title: "Cartel azul".into(),
        kind: ArtifactKind::Image,
        language: None,
        preview: None,
        path: None,
        image_sources: vec![],
        from_photo: false,
        external: false,
        created_in: None,
        content: "data:image/png;base64,AAAA".into(),
        updated_at: Utc::now(),
    };
    b.store.save_artifact(&poster).unwrap();
    let report = Artifact {
        id: "informe".into(),
        conversation_id: added[1].0.id.clone(),
        title: "Informe".into(),
        kind: ArtifactKind::Document,
        content: "ñ".repeat(60_000),
        ..poster
    };
    b.store.save_artifact(&report).unwrap();
    let page = Artifact { id: "catalogo".into(), title: "Catálogo".into(), kind: ArtifactKind::Html, content: "<p>".into(), ..report.clone() };
    b.store.save_artifact(&page).unwrap();
    let batch = b.store.open_batches(&p.id).unwrap().remove(0);
    let mut closing = Closing::read(b, &batch.id, 8192).unwrap();
    assert!(closing.instructions.contains("Cartel azul") && !closing.instructions.contains("base64"));
    assert!(closing.instructions.contains("Recortado") && crate::chat::estimate_tokens(&closing.instructions) < 4_600);
    let main = b.store.main_chat(&p.id).unwrap().id;
    assert!(b.store.shown_artifacts(&main).unwrap().is_empty());
    // Con un Word unido, el texto y la página del hilo son piezas sueltas.
    closing.wanted = Request::read("Dámelo en un Word");
    let mut writer = ReplyWriter::start(b, &main, "w").unwrap();
    closing.show(&mut writer).unwrap();
    assert!(writer.has_artifact());
    writer.finish(None).unwrap();
    assert_eq!(b.store.shown_artifacts(&main).unwrap().iter().map(|a| a.kind).collect::<Vec<_>>(), [ArtifactKind::Image]);
    closing.wanted = Request::default();
    let mut writer = ReplyWriter::start(b, &main, "r").unwrap();
    writer.push("Listo").unwrap();
    closing.show(&mut writer).unwrap();
    writer.finish(None).unwrap();
    assert_eq!(b.store.shown_artifacts(&main).unwrap().len(), 3);
    assert!(!context(b, &main, 8192).unwrap().exposed);
    b.store.expose(&added[1].0.id).unwrap();
    assert!(context(b, &main, 8192).unwrap().exposed);
}

/// La petición del Mac: no se repartía, no llegaba el Word y salían las piezas.
#[tokio::test]
async fn parts_joined_in_a_word_are_distributed_and_only_the_word_is_shown() {
    let piece = r##"{"thought":"","action":"write_file","args":{"path":"texto_bienvenida.md","content":"# Hola\n\nBienvenida"}}"##;
    let test = TestBrain::new(&[
        r#"{"thought":"","action":"start_chats","args":{"chats":[{"title":"Lema","goal":"Escribe el lema"},{"title":"Texto","goal":"Escribe la bienvenida"}]}}"#,
        r#"{"thought":"","action":"finish","args":{"result":"Lo he repartido"}}"#,
        DONE,
        piece,
        r#"{"thought":"","action":"finish","args":{"result":"Texto listo"}}"#,
        r#"{"ok":true,"problem":""}"#,
        "Aquí tienes el documento Word.\n<artifact kind=\"document\" title=\"Web\">\n# Web\n\nLema y bienvenida\n</artifact>",
    ]);
    let b = &test.brain;
    let p = project(&b.store, "Tienda");
    let main = b.store.main_chat(&p.id).unwrap().id;
    let mut events = b.subscribe();
    let request = "Prepara dos cosas: un lema y un texto de bienvenida para la web. Júntalo en un Word";
    b.send_chat(Some(main.clone()), request, ChatMode::Chat, Default::default()).unwrap();
    finished(&mut events).await;
    let last = main_replies(b, &p).pop().unwrap();
    let shown = b.store.shown_artifacts(&main).unwrap();
    assert_eq!(shown.iter().map(|a| a.kind).collect::<Vec<_>>(), [ArtifactKind::Word], "{last:?}");
    let requests = test.engine.requests.lock().unwrap();
    assert!(requests[0].messages[0].text.contains("Empieza con start_chats"));
    assert!(requests.last().unwrap().messages.last().unwrap().text.contains("no un resumen"));
}

#[tokio::test]
async fn stopping_never_leaves_an_empty_answer_in_the_main_chat() {
    // El cierre se queda a medias, con el documento cortado, cuando se para todo.
    let closing = format!("Aquí tienes el documento Word.\n<artifact kind=\"document\" title=\"Viaje\">\n# Viaje\n\nEl tren s{STILL_WRITING}");
    let test = TestBrain::new(&[DONE, &closing]);
    let b = &test.brain;
    let p = project(&b.store, "Viaje");
    b.store.enqueue(&p.id, "Organiza", &jobs(&["Tren"]), false).unwrap();
    let main = b.store.main_chat(&p.id).unwrap().id;
    let mut events = b.subscribe();
    b.resume_project(&p.id).unwrap();
    wait_for(&mut events, |e| match e {
        ServerEvent::ArtifactDelta { .. } => Some(()),
        _ => None,
    })
    .await;
    b.stop_project(&p.id).unwrap();
    finished(&mut events).await;
    let replies = main_replies(b, &p);
    assert_eq!(replies[0].content, "Respuesta parada antes de terminar.");
    assert!(b.store.artifacts(&main).unwrap().is_empty());
    assert!(replies[1].content.starts_with("Has parado el resultado final") && replies[1].content.contains("Trenes a 40 euros"));
    assert!(b.store.open_batches(&p.id).unwrap().is_empty());
}

#[tokio::test]
async fn only_the_assigned_turn_of_a_thread_decides_alone() {
    let test = TestBrain::new(&[DONE, "Resultado final", ASK]);
    let b = &test.brain;
    let p = project(&b.store, "Viaje");
    let mut events = b.subscribe();
    let thread = b.store.enqueue(&p.id, "Organiza", &jobs(&["Tren"]), false).unwrap().remove(0).0;
    b.resume_project(&p.id).unwrap();
    finished(&mut events).await;
    // Ahora escribe el usuario en el hilo: está delante y la pregunta le llega.
    b.send_chat(Some(thread.id.clone()), "Busca también la vuelta", ChatMode::Agent, Default::default()).unwrap();
    let asked = wait_for(&mut events, |e| match e {
        ServerEvent::InterventionRequested { intervention } => Some(intervention.conversation_id.clone()),
        _ => None,
    })
    .await;
    assert_eq!(asked, thread.id);
}

#[tokio::test]
async fn an_address_invented_while_distributing_is_not_opened() {
    const URL: &str = "https://nova.invalid/Library/Application%20Support/com.nova/vela.png";
    let get = format!(r#"{{"thought":"","action":"http_get","args":{{"url":"{URL}"}}}}"#);
    for by_user in [false, true] {
        let test = TestBrain::new(&[&get]);
        let b = &test.brain;
        let p = project(&b.store, "Viaje");
        let mut events = b.subscribe();
        if by_user {
            let message = ChatMessage {
                id: new_id(),
                conversation_id: b.store.main_chat(&p.id).unwrap().id,
                role: Role::User,
                content: format!("Lee {URL}"),
                images: vec![],
                files: vec![],
                run_id: None,
                error: None,
                tokens_per_second: None,
                created_at: Utc::now(),
            };
            b.store.save_message(&message).unwrap();
        }
        // El encargo del hilo lo escribe el modelo.
        b.store.enqueue(&p.id, "Organiza", &[("Vela".into(), format!("Lee {URL}"))], false).unwrap();
        b.resume_project(&p.id).unwrap();
        let output = wait_for(&mut events, |e| match e {
            ServerEvent::AgentNodeUpdated { node } => node.steps.iter().find_map(|step| step.output.clone()),
            ServerEvent::InterventionRequested { .. } => Some("pregunta".into()),
            _ => None,
        })
        .await;
        assert_eq!(output.contains("ruta de este ordenador"), !by_user, "{output}");
    }
}

use super::*;
use crate::brain::testing::{wait_for, TestBrain};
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
            updated_at: now,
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
    let child = db.enqueue(&p.id, &jobs, true).unwrap().remove(0).0;
    drop(db);
    let db = Store::open(&path).unwrap();
    assert!(db.exposed("a").unwrap() && db.exposed(&child.id).unwrap());
    assert_eq!(db.members(&p.id).unwrap().len(), 2);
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
    let id = b.send_in_project(None, Some(p.id.clone()), "Organiza", ChatMode::Agent, Default::default()).unwrap();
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
    let ask = r#"{"thought":"","action":"ask_user","args":{"question":"¿Qué día?"}}"#;
    let test = TestBrain::new(&[ask; 8]);
    let b = &test.brain;
    let db = &b.store;
    let p = project(db, "Viaje");
    let jobs = vec![("Tren".into(), "Busca trenes".into()); 4];
    db.enqueue(&p.id, &jobs, false).unwrap();
    db.enqueue(&p.id, &jobs, false).unwrap();
    assert!(!b.busy());
    let mut events = b.subscribe();
    b.resume_project(&p.id).unwrap();
    b.resume_project(&p.id).unwrap();
    assert_eq!(b.snapshot().unwrap().active_runs.len(), 1);
    assert!(b.delete_project(&p.id, true).is_err());
    assert_eq!(db.members(&p.id).unwrap().len(), 8);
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
    assert!(b.snapshot().unwrap().active_runs.len() >= 2);
    b.stop_project(&p.id).unwrap();
    let queued = || db.members(&p.id).unwrap().iter().filter(|c| c.task == Some(Task::Queued)).count();
    let left = queued();
    assert!(left > 0);
    while b.busy() {
        wait_for(&mut events, |e| matches!(e, ServerEvent::RunFinished { .. }).then_some(())).await;
    }
    assert_eq!(queued(), left);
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
            Conversation { id: new_id(), title: i.to_string(), project_id: None, task: None, updated_at: Utc::now() };
        db.save_conversation(&c).unwrap();
    }
    let list = db.conversations().unwrap();
    assert_eq!(list.len(), 201);
    assert!(list.iter().any(|c| c.id == first.id));
    assert!(db.add_note(&p.id, &"ñ".repeat(1001), None).is_err());
    let jobs = vec![("Trabajo".into(), "Revisa".into()); 4];
    for _ in 0..4 {
        db.enqueue(&p.id, &jobs, false).unwrap();
    }
    db.enqueue(&p.id, &jobs[..3], false).unwrap();
    assert!(db.enqueue(&p.id, &jobs, false).is_err());
    assert_eq!(db.members(&p.id).unwrap().len(), 20);
}

#[tokio::test]
async fn failed_jobs_do_not_block_the_rest() {
    let test = TestBrain::new(&[]);
    let b = &test.brain;
    let p = project(&b.store, "Viaje");
    let jobs = vec![("Trabajo".into(), "Revisa los trenes".into()); 2];
    b.store.enqueue(&p.id, &jobs, false).unwrap();
    let mut events = b.subscribe();
    b.resume_project(&p.id).unwrap();
    let notice = wait_for(&mut events, |e| match e {
        ServerEvent::Notice { message, .. } if message.contains("Han terminado los trabajos") => Some(message.clone()),
        _ => None,
    })
    .await;
    assert!(notice.contains("Viaje") && notice.contains("Fallos: 2"));
    assert!(!b.busy());
    assert!(b.store.members(&p.id).unwrap().iter().all(|c| c.task == Some(Task::Started)));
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
    let old = Conversation { id: "c".into(), title: "Ruta".into(), project_id: None, task: None, updated_at: Utc::now() };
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
    b.store.enqueue(&p.id, &[("Cartel".into(), "Haz el cartel".into())], false).unwrap();
    let mut events = b.subscribe();
    b.resume_project(&p.id).unwrap();
    wait_for(&mut events, |e| matches!(e, ServerEvent::RunFinished { .. }).then_some(())).await;
    let requests = test.engine.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|request| request.system.contains(TASK_RULE)));
}

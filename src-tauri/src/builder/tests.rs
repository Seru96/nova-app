use super::*;
use crate::brain::testing::{wait_for, TestBrain};
use crate::protocol::{AgentStatus, ChatMessage, ChatMode, InterventionAnswer};
use serde_json::json;

const PLAN: &str = r#"{"name":"Mis tareas","summary":"Una lista de tareas.","skills":["app-web"],"features":["Añadir tareas"],"decisions":["Las tareas se guardan en localStorage con la clave tareas"],"tasks":[{"title":"Lista","detail":"Añadir y ver tareas","files":["index.html","app.js","pruebas.js"]}]}"#;
const PAGE: &str = r#"<!doctype html><html lang="es"><head><link rel="stylesheet" href="base.css"></head><body><ul id="lista"></ul><script src="app.js"></script></body></html>"#;
const NOTHING_MISSING: &str = r#"{"tasks":[]}"#;

fn step(action: &str, args: Value) -> String {
    json!({ "thought": "sigo", "action": action, "args": args }).to_string()
}

fn write(path: &str, content: &str) -> String {
    step("write_file", json!({ "path": path, "content": content }))
}

fn finish() -> String {
    step("finish", json!({ "result": "La lista funciona" }))
}

/// Un intento que escribe la app entera y la da por hecha.
fn whole(code: &str) -> Vec<String> {
    vec![write("index.html", PAGE), write("app.js", code), write("pruebas.js", "test(\"añade\", () => {});"), finish()]
}

fn brain(replies: &[Vec<String>]) -> TestBrain {
    let replies: Vec<String> = replies.concat();
    TestBrain::new(&replies.iter().map(String::as_str).collect::<Vec<_>>())
}

fn one(reply: &str) -> Vec<String> {
    vec![reply.to_string()]
}

async fn say(test: &TestBrain, conversation: Option<&str>, text: &str) -> (String, AgentStatus, ChatMessage) {
    let mut events = test.brain.subscribe();
    let project = conversation.is_none().then(|| test.project());
    let id = test.brain.send_in_project(conversation.map(String::from), project, text, ChatMode::Agent, Default::default()).unwrap();
    let status = wait_for(&mut events, |event| match event {
        ServerEvent::RunFinished { status, .. } => Some(*status),
        _ => None,
    })
    .await;
    let reply = test.brain.store.messages(&id).unwrap().pop().unwrap();
    (id, status, reply)
}

fn only_app(test: &TestBrain) -> App {
    let mut apps = App::all(&place(&test.brain, Some(&test.project())));
    assert_eq!(apps.len(), 1);
    apps.remove(0)
}

fn sent(test: &TestBrain) -> Vec<String> {
    let requests = test.engine.requests.lock().unwrap();
    requests.iter().map(|request| request.messages.iter().map(|message| message.text.as_str()).collect::<Vec<_>>().join("\n")).collect()
}

#[tokio::test]
async fn a_failure_is_seen_fixed_and_remembered() {
    let fixed = vec![write("app.js", "const tareas = [];"), finish()];
    let test = brain(&[one(PLAN), whole("ROTO"), fixed, one(NOTHING_MISSING)]);
    let (_, status, reply) = say(&test, None, "Hazme una app de tareas").await;
    assert_eq!(status, AgentStatus::Succeeded, "{}", reply.content);
    assert!(reply.content.contains("**Mis tareas** está hecha. Ha pasado su prueba."), "{}", reply.content);
    assert!(test.engine.replies.lock().unwrap().is_empty());

    let app = only_app(&test);
    assert_eq!(app.root.file_name().unwrap(), "mis-tareas");
    assert_eq!((app.count(TaskState::Done), app.tests.as_slice()), (1, ["añade".to_string()].as_slice()));
    let memory = |name: &str| std::fs::read_to_string(app.root.join("memoria").join(name)).unwrap();
    assert!(memory("errores.md").contains("ReferenceError: ROTO"));
    assert!(memory("decisiones.md").contains("localStorage"));
    assert!(sent(&test).iter().any(|text| text.contains("ReferenceError: ROTO") && text.contains("estado=\"error\"")));
}

#[tokio::test]
async fn what_never_works_is_undone_split_and_told() {
    // Cuatro veces el mismo fallo acaban un intento. La primera la prueba Nova sola.
    let mut stuck = whole("ROTO");
    stuck.extend([finish(), finish()]);
    let split = r#"{"tasks":[{"title":"Página","detail":"Solo la página","files":[]},{"title":"Guardar","detail":"Guardar","files":[]}]}"#;
    let test = brain(&[
        one(PLAN),
        stuck.clone(), stuck.clone(), stuck.clone(),
        one(split),
        whole("const a = 1;"),
        vec![write("app.js", "ROTO"), finish(), finish(), finish(), finish()],
        vec![write("app.js", "ROTO"), finish(), finish(), finish(), finish()],
        vec![write("app.js", "ROTO"), finish(), finish(), finish(), finish()],
    ]);
    let (id, status, reply) = say(&test, None, "Crea una app de tareas").await;
    assert_eq!(status, AgentStatus::Succeeded, "{}", reply.content);
    assert!(reply.content.contains("no me ha salido todo") && reply.content.contains("- Guardar"), "{}", reply.content);
    let app = only_app(&test);
    assert_eq!((app.count(TaskState::Done), app.count(TaskState::Blocked)), (1, 1));
    // Queda lo último que funcionaba.
    assert_eq!(std::fs::read_to_string(app.root.join("app.js")).unwrap().trim(), "const a = 1;");
    assert!(sent(&test).iter().any(|text| text.contains("YA SE HA INTENTADO") && text.contains("ROTO")));
    assert!(sent(&test).iter().any(|text| text.contains("Nova ha probado la app")));

    assert!(app.root.join("base.css").exists());

    // «Sigue» retoma lo pendiente sin planificar otra vez.
    let more = [write("app.js", "const a = 2;"), finish(), NOTHING_MISSING.to_string()];
    test.engine.replies.lock().unwrap().extend(more);
    let (_, _, reply) = say(&test, Some(&id), "sigue").await;
    assert!(reply.content.contains("está hecha"), "{}", reply.content);
    assert_eq!(only_app(&test).count(TaskState::Done), 2);
}

#[tokio::test]
async fn a_change_keeps_the_tests_that_passed() {
    let test = brain(&[one(PLAN), whole("const a = 1;"), one(NOTHING_MISSING)]);
    let (id, ..) = say(&test, None, "Hazme una app de tareas").await;
    let plan = r#"{"name":"","summary":"","skills":["app-web"],"features":["Borrar"],"decisions":[],"tasks":[{"title":"Borrar","detail":"Un botón","files":["app.js"]}]}"#;
    let lost = [
        write("pruebas.js", "test(\"borra\", () => {});"),
        finish(),
        write("pruebas.js", "test(\"añade\", () => {});\ntest(\"borra\", () => {});"),
        finish(),
    ];
    test.engine.replies.lock().unwrap().extend(one(plan).into_iter().chain(lost).chain(one(NOTHING_MISSING)));
    let (_, status, reply) = say(&test, Some(&id), "Añade un botón para borrar").await;
    assert_eq!(status, AgentStatus::Succeeded);
    assert!(reply.content.contains("Han pasado sus 2 pruebas"), "{}", reply.content);
    let app = only_app(&test);
    assert_eq!((app.name.as_str(), app.jobs.len(), app.requests.len()), ("Mis tareas", 2, 2));
    assert!(sent(&test).iter().any(|text| text.contains("Ya no están estas pruebas") && text.contains("«añade»")));
    assert!(versions::list(&app.root).len() >= 3);
}

#[tokio::test]
async fn stopping_leaves_the_last_good_version() {
    let test = brain(&[one(PLAN), vec![write("index.html", PAGE), crate::model_engine::testing::STILL_WRITING.into()]]);
    let mut events = test.brain.subscribe();
    test.brain.send_in_project(None, Some(test.project()), "Hazme una app de tareas", ChatMode::Agent, Default::default()).unwrap();
    while test.engine.requests.lock().unwrap().len() < 3 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    test.brain.cancel_all();
    wait_for(&mut events, |event| matches!(event, ServerEvent::RunFinished { status: AgentStatus::Cancelled, .. }).then_some(())).await;
    let app = only_app(&test);
    assert!(!app.root.join("index.html").exists());
    assert_eq!(app.count(TaskState::Pending), 1);
}

#[tokio::test]
async fn old_versions_come_back() {
    let test = brain(&[one(PLAN), whole("const a = 1;"), one(NOTHING_MISSING)]);
    let (id, ..) = say(&test, None, "Hazme una app de tareas").await;
    let app = only_app(&test);
    let good = versions::list(&app.root).last().unwrap().number;
    std::fs::write(app.root.join("app.js"), "otra cosa").unwrap();
    let back = [
        step("restore_app", json!({ "app": "Mis tareas" })),
        step("restore_app", json!({ "app": "Mis tareas", "version": good })),
        finish(),
        r#"{"ok":true,"missing":""}"#.to_string(),
    ];
    test.engine.replies.lock().unwrap().extend(back);
    say(&test, Some(&id), "Vuelve a la versión anterior de la app").await;
    assert_eq!(std::fs::read_to_string(app.root.join("app.js")).unwrap(), "const a = 1;");
    assert!(sent(&test).iter().any(|text| text.contains("Versiones de «Mis tareas»")));
}

/// Un proyecto con sus modelos, y otro que ya no está.
#[tokio::test]
async fn a_project_uses_the_models_it_chose() {
    use crate::protocol::{Project, ProjectModel};
    let test = brain(&[]);
    let now = chrono::Utc::now();
    let gone = ProjectModel { id: "/no/existe.gguf".into(), name: "Perdido".into(), mmproj: String::new() };
    let project = Project {
        id: crate::protocol::new_id(),
        name: "App".into(),
        agents: Some(gone),
        created_at: now,
        updated_at: now,
        ..Default::default()
    };
    let project = test.brain.store.save_project(&project, true).unwrap();
    assert_eq!(test.brain.store.project(&project.id).unwrap().agents.unwrap().name, "Perdido");
    assert!(test.brain.engines.chosen(project.agents.as_ref()).is_err());
    assert!(test.brain.engines.chosen(None).is_ok());
}

#[tokio::test]
async fn running_code_after_reading_strangers_is_asked_once() {
    if checks::python_program().is_none() {
        return;
    }
    let test = brain(&[]);
    let root = place(&test.brain, None).join("suma");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("suma.py"), "def suma(a, b):\n    return a + b\n").unwrap();
    std::fs::write(
        root.join("test_suma.py"),
        "import unittest\nfrom suma import suma\n\nclass Caso(unittest.TestCase):\n    def test_suma(self):\n        self.assertEqual(suma(1, 2), 3)\n",
    )
    .unwrap();
    let state = RunState::default();
    state.inherit_exposure();
    let node = NodeHandle::start(&test.brain, "r", "c", None, "Prueba");
    let toolbox = Toolbox::for_app(&test.brain, &root).unwrap();
    let cancel = CancellationToken::new();
    let context = ToolContext { brain: &test.brain, run_id: "r", conversation_id: "c", cancel: &cancel, state: &state, node: &node, toolbox: &toolbox, task: "Suma" };
    let mut events = test.brain.subscribe();
    let answer = async {
        let id = wait_for(&mut events, |event| match event {
            ServerEvent::InterventionRequested { intervention } => Some(intervention.id.clone()),
            _ => None,
        })
        .await;
        test.brain.answer(&id, InterventionAnswer::Approve).unwrap();
    };
    let (checked, ()) = tokio::join!(checks::run(&root, &context), answer);
    let checked = checked.unwrap();
    assert!(checked.ok() && checked.passed.contains("test_suma"), "{}", checked.text());
    // La segunda vez ya no pregunta: si lo hiciera, esto no acabaría.
    let again = tokio::time::timeout(std::time::Duration::from_secs(30), checks::run(&root, &context)).await.unwrap().unwrap();
    assert!(again.ok());
}

#[tokio::test]
async fn a_file_cut_in_half_is_kept_and_continued() {
    use crate::model_engine::testing::TOO_LONG;
    let lines: String = (0..20).map(|n| format!("const a{n} = {n};\n")).collect();
    let long = write("app.js", &format!("{lines}const b = \"esto no llega"));
    let cut = format!("{TOO_LONG}{}", long.split(" no llega").next().unwrap());
    let rest = step("append_file", json!({ "path": "app.js", "content": "const b = 1;" }));
    let steps = vec![write("index.html", PAGE), write("base.css", "p {}"), cut, rest, write("pruebas.js", "test(\"añade\", () => {});"), finish()];
    let test = brain(&[one(PLAN), steps, one(NOTHING_MISSING)]);
    let (_, status, reply) = say(&test, None, "Hazme una app de tareas").await;
    assert_eq!(status, AgentStatus::Succeeded, "{}", reply.content);
    // El estilo de partida no se pisa.
    assert!(std::fs::read_to_string(only_app(&test).root.join("base.css")).unwrap().contains("--acento"));
    let code = std::fs::read_to_string(only_app(&test).root.join("app.js")).unwrap();
    assert_eq!(code, format!("{lines}const b = 1;"));
    assert!(sent(&test).iter().any(|text| text.contains("a medias") && text.contains("const a19 = 19;\nSigue con append_file")));
}

#[tokio::test]
async fn a_change_that_breaks_the_file_is_undone() {
    let edit = |new: &str| step("edit_file", json!({ "path": "app.js", "old": "ROTO", "new": new }));
    let mut steps = whole("ROTO");
    steps.pop();
    // El segundo cambio solo encuentra «ROTO» si el primero se ha deshecho.
    steps.extend([edit("ILEGIBLE"), edit("const a = 1;"), finish()]);
    let test = brain(&[one(PLAN), steps, one(NOTHING_MISSING)]);
    let (_, status, reply) = say(&test, None, "Hazme una app de tareas").await;
    assert_eq!(status, AgentStatus::Succeeded, "{}", reply.content);
    assert_eq!(std::fs::read_to_string(only_app(&test).root.join("app.js")).unwrap(), "const a = 1;");
    assert!(sent(&test).iter().any(|text| text.contains("se ha deshecho") && text.contains("sigue igual:\nPágina: ReferenceError")));
}

#[tokio::test]
async fn the_last_copy_that_opens_is_delivered() {
    // Ninguna prueba sale, pero la página se abre.
    let mut stuck = whole("const a = 1; // MAL");
    stuck.extend([finish(), finish()]);
    let split = r#"{"tasks":[{"title":"Página","detail":"Solo la página","files":[]},{"title":"Guardar","detail":"Guardar","files":[]}]}"#;
    let mut replies = vec![one(PLAN), stuck.clone(), stuck.clone(), stuck.clone(), one(split)];
    replies.extend(std::iter::repeat_n(stuck, 6));
    let test = brain(&replies);
    let (_, status, reply) = say(&test, None, "Crea una app de tareas").await;
    assert_eq!(status, AgentStatus::Succeeded, "{}", reply.content);
    assert!(reply.content.contains("está a medias") && reply.content.contains("- Guardar"), "{}", reply.content);
    assert!(only_app(&test).root.join("index.html").exists());
}

#[tokio::test]
async fn outside_projects_nothing_changes() {
    let test = brain(&[one(&step("finish", json!({ "result": "Aquí la tienes" })))]);
    let mut events = test.brain.subscribe();
    let id = test.brain.send_chat(None, "Hazme una app de tareas", ChatMode::Agent, Default::default()).unwrap();
    wait_for(&mut events, |event| matches!(event, ServerEvent::RunFinished { .. }).then_some(())).await;
    let reply = test.brain.store.messages(&id).unwrap().pop().unwrap();
    assert!(reply.content.starts_with("Aquí la tienes") && reply.content.contains("dentro de un proyecto"), "{}", reply.content);
    assert!(App::all(&place(&test.brain, None)).is_empty());
}

#[tokio::test]
async fn an_app_asked_for_github_is_uploaded_after_it_is_made() {
    let goal = "Hazme una app de tareas y súbela a GitHub";
    let test = brain(&[one(PLAN), whole("const a = 1;"), one(NOTHING_MISSING)]);
    let (_, _, reply) = say(&test, None, goal).await;
    assert!(reply.content.contains("conéctalo en Ajustes"), "{}", reply.content);

    let test = brain(&[one(PLAN), whole("const a = 1;"), one(NOTHING_MISSING)]);
    let (test, _github) = crate::connectors::tests::connect_github(test).await;
    test.brain.connectors.allow("github", &["github_publish".into()], crate::connectors::Permission::Allow).unwrap();
    let folder = crate::projects::folder(&test.brain, &test.project()).join("mis-tareas");
    let publish = step("github_publish", json!({ "path": folder }));
    test.engine.replies.lock().unwrap().extend([publish, finish(), r#"{"ok":true,"problem":""}"#.to_string()]);
    let (_, status, reply) = say(&test, None, goal).await;
    assert_eq!(status, AgentStatus::Succeeded, "{}", reply.content);
    assert!(reply.content.contains("está hecha"), "{}", reply.content);
    assert!(test.brain.connectors.link(&crate::tools::clean_path(&folder.canonicalize().unwrap())).is_some_and(|link| link.repo == "sergio/mis-tareas"));
    assert!(sent(&test).iter().any(|text| text.contains("ya está hecha y probada en")));
}

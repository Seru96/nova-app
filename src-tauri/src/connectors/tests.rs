use super::testing::{serve, FakeGitHub, TOKEN};
use super::*;
use crate::brain::testing::{wait_for, TestBrain};
use crate::protocol::{AgentStep, ChatMode, InterventionAnswer, InterventionKind, ServerEvent};
use axum::body::Bytes;
use axum::extract::State as Shared;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::Json;
use serde_json::json;
use sha2::Digest;

const END: &str = r#"{"thought":"","action":"finish","args":{"result":"fin"}}"#;
const OK: &str = r#"{"ok":true,"problem":""}"#;

fn call(action: &str, args: Value) -> String {
    json!({ "thought": "", "action": action, "args": args }).to_string()
}

async fn until(connectors: &Connectors, id: &str, ready: impl Fn(&Shown) -> bool) -> Shown {
    for _ in 0..500 {
        let shown = connectors.list().into_iter().find(|shown| shown.id == id).unwrap();
        if ready(&shown) {
            return shown;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no ha llegado: {:?}", connectors.list().into_iter().find(|shown| shown.id == id));
}

/// Un cerebro con GitHub conectado y las respuestas del modelo.
async fn with_github(replies: &[&str]) -> (TestBrain, Arc<FakeGitHub>) {
    connect_github(TestBrain::new(replies)).await
}

pub async fn connect_github(mut test: TestBrain) -> (TestBrain, Arc<FakeGitHub>) {
    let (fake, places) = FakeGitHub::start().await;
    let connectors = Arc::new(Connectors::with(test.folder.path(), Arc::clone(&test.brain.secrets), places).unwrap());
    connectors.connect(GITHUB, Credentials { key: TOKEN.into(), ..Default::default() }).await.unwrap();
    Arc::get_mut(&mut test.brain).unwrap().connectors = connectors;
    (test, fake)
}

/// Hace un encargo y contesta a lo que pregunte. Devuelve los pasos y las preguntas.
async fn run(test: &TestBrain, project: Option<String>, goal: &str, answers: &[&str]) -> (Vec<AgentStep>, Vec<(InterventionKind, String)>) {
    let mut events = test.brain.subscribe();
    let conversation = project.map(|id| test.brain.store.main_chat(&id).unwrap().id);
    let id = test.brain.send_chat(conversation, goal, ChatMode::Agent, Default::default()).unwrap();
    let mut answers = answers.iter();
    let mut asked = Vec::new();
    while let Some(item) = wait_for(&mut events, |event| match event {
        ServerEvent::InterventionRequested { intervention } => Some(Some(intervention.clone())),
        ServerEvent::RunFinished { .. } => Some(None),
        _ => None,
    })
    .await
    {
        asked.push((item.kind, format!("{}\n{}", item.question, item.detail.unwrap_or_default())));
        let answer = match *answers.next().expect("no se esperaba esta pregunta") {
            "sí" => InterventionAnswer::Approve,
            "no" => InterventionAnswer::Reject { reason: None },
            text => InterventionAnswer::Text { text: text.into() },
        };
        test.brain.answer(&item.id, answer).unwrap();
    }
    assert!(answers.next().is_none(), "faltan preguntas: {asked:?}");
    let steps = test.brain.store.nodes_of_conversation(&id).unwrap().into_iter().flat_map(|node| node.steps).collect();
    (steps, asked)
}

fn output(step: &AgentStep) -> &str {
    step.output.as_deref().unwrap_or_default()
}

fn app(test: &TestBrain) -> PathBuf {
    let root = test.brain.settings().workspace(&test.brain.data_dir).join("tareas");
    std::fs::create_dir_all(root.join("node_modules/x")).unwrap();
    std::fs::create_dir_all(root.join(".nova")).unwrap();
    for (name, text) in [
        ("index.html", "<h1>Tareas</h1>"),
        ("viejo.js", "// fuera"),
        (".gitignore", "*.log\n"),
        ("fallos.log", "ruido"),
        (".env", "CLAVE=1"),
        ("node_modules/x/a.js", "x"),
        (".nova/app.json", "{}"),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    std::fs::write(root.join("logo.png"), [0x89, b'P', 0xff, 0]).unwrap();
    root
}

#[tokio::test]
async fn github_connects_with_a_code_and_the_key_stays_in_the_keychain() {
    let (fake, places) = FakeGitHub::start().await;
    *fake.pending.lock().unwrap() = 2;
    let folder = tempfile::tempdir().unwrap();
    let secrets = Arc::new(Secrets::in_memory());
    let connectors = Arc::new(Connectors::with(folder.path(), Arc::clone(&secrets), places.clone()).unwrap());
    assert!(connectors.tools(&[]).is_empty() && !connectors.is_order("Sube esto a GitHub"));
    assert_eq!(connectors.connect(GITHUB, Credentials::default()).await.unwrap(), None);
    let shown = until(&connectors, GITHUB, |shown| shown.waiting.is_some()).await;
    assert_eq!(shown.waiting.unwrap().code.as_deref(), Some("ABCD-1234"));
    let shown = until(&connectors, GITHUB, |shown| shown.connected && shown.waiting.is_none()).await;
    assert!(shown.ready);
    assert_eq!((shown.account.as_str(), shown.tools.len()), ("sergio", github::tools().len()));
    assert!(!std::fs::read_to_string(folder.path().join("connectors.json")).unwrap().contains(TOKEN));

    // Al volver a abrir Nova sigue conectado.
    let again = Connectors::with(folder.path(), secrets, places).unwrap();
    assert!(again.github().await.unwrap().login().await.is_ok() && again.is_order("Sube esto a GitHub"));
    assert!(!again.is_order("¿Cómo se crea un repositorio en GitHub?"));
    again.remove(GITHUB).unwrap();
    assert!(again.github().await.is_err() && again.tools(&[]).is_empty());
}

#[tokio::test]
async fn a_github_permission_that_expires_is_renewed_without_a_secret() {
    let (fake, places) = FakeGitHub::start().await;
    // Caduca antes de lo que puede durar una acción: se renueva al usarlo.
    *fake.expires.lock().unwrap() = Some(60);
    let folder = tempfile::tempdir().unwrap();
    let connectors = Arc::new(Connectors::with(folder.path(), Arc::new(Secrets::in_memory()), places).unwrap());
    connectors.connect(GITHUB, Credentials::default()).await.unwrap();
    until(&connectors, GITHUB, |shown| shown.connected && shown.waiting.is_none()).await;
    *fake.expires.lock().unwrap() = Some(28_800);
    assert_eq!(connectors.github().await.unwrap().login().await.unwrap(), "sergio");
    assert_eq!(connectors.keys(GITHUB).unwrap().unwrap().refresh.as_deref(), Some("r2"));
    connectors.github().await.unwrap();
    assert_eq!(*fake.renewed.lock().unwrap(), 1, "con ocho horas por delante no se renueva otra vez");

    // Si ya no se puede renovar, se pide conectar de nuevo.
    let mut keys = connectors.keys(GITHUB).unwrap().unwrap();
    (keys.expires, keys.refresh) = (Some(0), Some("retirado".into()));
    connectors.secrets.set(&secret_name(GITHUB), &serde_json::to_string(&keys).unwrap()).unwrap();
    let error = connectors.github().await.err().unwrap().to_string();
    assert!(error.contains("volver a conectarlo"), "{error}");
    assert!(until(&connectors, GITHUB, |_| true).await.problem.contains("caducado"));
}

#[tokio::test]
async fn a_bad_key_is_not_saved() {
    let (_fake, places) = FakeGitHub::start().await;
    let folder = tempfile::tempdir().unwrap();
    let connectors = Arc::new(Connectors::with(folder.path(), Arc::new(Secrets::in_memory()), places).unwrap());
    assert!(connectors.connect(GITHUB, Credentials { key: "otra".into(), ..Default::default() }).await.is_err());
    assert!(connectors.github().await.is_err() && connectors.tools(&[]).is_empty());
}

#[tokio::test]
async fn an_app_is_uploaded_and_its_changes_go_in_one_pull_request() {
    let publish = call("github_publish", json!({ "path": "tareas", "title": "Mejora la lista" }));
    let (test, fake) =
        with_github(&[&publish, END, OK, &publish, END, OK, &publish, END, OK, &publish, END, OK, &publish, END, OK]).await;
    let root = app(&test);

    let (steps, asked) = run(&test, None, "Sube tareas a GitHub", &["Permitir"]).await;
    assert_eq!(steps[0].ok, Some(true), "{steps:?}");
    assert!(output(&steps[0]).contains(".env"), "dice lo que no sube");
    assert!(asked[0].1.contains("sergio/tareas") && asked[0].1.contains("privado") && asked[0].1.contains("+ index.html"), "{asked:?}");
    {
        let repos = fake.repos.lock().unwrap();
        let repo = &repos["sergio/tareas"];
        assert!(repo.private);
        assert_eq!(repo.files("main").into_keys().collect::<Vec<_>>(), [".gitignore", "index.html", "logo.png", "viejo.js"]);
    }

    // Un cambio y un borrado van en una PR. La rama principal no se toca.
    std::fs::write(root.join("index.html"), "<h1>Mis tareas</h1>").unwrap();
    std::fs::remove_file(root.join("viejo.js")).unwrap();
    let (steps, asked) = run(&test, None, "Sube los cambios", &["Permitir siempre"]).await;
    assert!(output(&steps[0]).contains("/pull/1"), "{steps:?}");
    assert!(asked[0].1.contains("− viejo.js") && !asked[0].1.contains("logo.png"), "{asked:?}");
    {
        let repos = fake.repos.lock().unwrap();
        let repo = &repos["sergio/tareas"];
        assert_eq!(repo.pulls, [("Mejora la lista".to_string(), "nova/mejora-la-lista".to_string(), true)]);
        assert_eq!(repo.files("main")["index.html"], "<h1>Tareas</h1>");
        assert_eq!(repo.files("nova/mejora-la-lista").into_keys().collect::<Vec<_>>(), [".gitignore", "index.html", "logo.png"]);
    }

    // Ya no pregunta, y sigue en la misma PR.
    std::fs::write(root.join("nuevo.js"), "1").unwrap();
    let (steps, _) = run(&test, None, "Sube los cambios", &[]).await;
    assert!(output(&steps[0]).contains("actualizada") && fake.repos.lock().unwrap()["sergio/tareas"].pulls.len() == 1, "{steps:?}");

    // Lo que otro ha cambiado no se pisa.
    fake.repos.lock().unwrap().get_mut("sergio/tareas").unwrap().edit("nova/mejora-la-lista", "nuevo.js", "de otro");
    std::fs::write(root.join("nuevo.js"), "2").unwrap();
    let (steps, _) = run(&test, None, "Sube los cambios", &[]).await;
    assert!(steps[0].ok == Some(false) && output(&steps[0]).contains("nuevo.js"), "{steps:?}");
    assert_eq!(fake.repos.lock().unwrap()["sergio/tareas"].files("nova/mejora-la-lista")["nuevo.js"], "de otro");

    // Unida la PR, lo siguiente abre otra.
    {
        let mut repos = fake.repos.lock().unwrap();
        let repo = repos.get_mut("sergio/tareas").unwrap();
        repo.pulls[0].2 = false;
        let head = repo.refs["nova/mejora-la-lista"].clone();
        repo.refs.insert("main".into(), head);
    }
    std::fs::write(root.join("nuevo.js"), "de otro").unwrap();
    std::fs::write(root.join("mas.js"), "3").unwrap();
    let (steps, _) = run(&test, None, "Sube los cambios", &[]).await;
    assert!(output(&steps[0]).contains("/pull/2"), "{steps:?}");
    assert_eq!(fake.repos.lock().unwrap()["sergio/tareas"].pulls[1].1, "nova/mejora-la-lista-2");
}

#[tokio::test]
async fn keys_never_leave_and_public_always_asks() {
    let public = call("github_publish", json!({ "path": "tareas", "private": false }));
    let whole = call("github_publish", json!({ "path": "." }));
    let (test, fake) = with_github(&[&public, &whole, END, OK, &public, END, OK]).await;
    let root = app(&test);
    test.brain.connectors.allow(GITHUB, &["github_publish".into()], Permission::Allow).unwrap();
    std::fs::write(root.join("config.js"), format!("const t = 'ghp_{}'", "a".repeat(36))).unwrap();
    let (steps, _) = run(&test, None, "Súbelo a GitHub", &[]).await;
    assert!(steps[0].ok == Some(false) && output(&steps[0]).contains("config.js"), "{steps:?}");
    assert!(steps[1].ok == Some(false) && output(&steps[1]).contains("una sola app"), "{steps:?}");

    std::fs::remove_file(root.join("config.js")).unwrap();
    let (steps, asked) = run(&test, None, "Súbelo a GitHub, público", &["no"]).await;
    assert!(steps[0].ok == Some(false) && asked[0].0 == InterventionKind::Approval && asked[0].1.contains("PÚBLICO"), "{asked:?}");
    assert!(fake.repos.lock().unwrap().is_empty());
}

#[tokio::test]
async fn writing_in_a_public_repository_always_asks() {
    let comment = |repo: &str| call("github_comment", json!({ "repo": repo, "number": 1, "body": "hola" }));
    let (own, open) = (comment("sergio/privado"), comment("otro/abierto"));
    let (test, fake) = with_github(&[&own, END, OK, &own, &open, &open, END, OK]).await;
    for (name, private) in [("sergio/privado", true), ("otro/abierto", false)] {
        fake.repos.lock().unwrap().entry(name.to_string()).or_default().private = private;
    }
    run(&test, None, "Comenta en GitHub", &["Permitir siempre"]).await;

    // Lo permitido siempre vale para los privados. En uno público lo ve antes el usuario.
    let (steps, asked) = run(&test, None, "Comenta en GitHub", &["no", "sí"]).await;
    assert_eq!(steps.iter().take(3).map(|step| step.ok).collect::<Vec<_>>(), [Some(true), Some(false), Some(true)], "{steps:?}");
    assert!(asked.iter().all(|(_, text)| text.contains("otro/abierto") && text.contains("público")), "{asked:?}");
    let sent = fake.calls.lock().unwrap().iter().filter(|call| call.ends_with("/issues/1/comments")).count();
    assert_eq!(sent, 3);
}

#[tokio::test]
async fn a_repository_comes_down_and_its_links_are_not_followed_nor_deleted() {
    let download = call("github_download", json!({ "repo": "web" }));
    let publish = call("github_publish", json!({ "path": "web" }));
    let (test, fake) = with_github(&[&download, &publish, END, OK, &publish, END, OK]).await;
    fake.repos.lock().unwrap().insert("sergio/web".into(), Default::default());
    {
        let mut repos = fake.repos.lock().unwrap();
        let repo = repos.get_mut("sergio/web").unwrap();
        repo.private = true;
        repo.edit("main", "src/a.txt", "hola");
        repo.edit("main", ".env", "PUERTO=1");
    }
    fake.link("sergio/web", "atajo");
    let (steps, _) = run(&test, None, "Descarga web de GitHub", &[]).await;
    assert_eq!(steps[0].ok, Some(true), "{steps:?}");
    let root = test.brain.settings().workspace(&test.brain.data_dir).join("web");
    assert_eq!(std::fs::read_to_string(root.join("src/a.txt")).unwrap(), "hola");
    assert!(root.join("atajo").symlink_metadata().is_err());
    assert!(output(&steps[1]).contains("No hay cambios"), "{steps:?}");

    std::fs::write(root.join("src/a.txt"), "adiós").unwrap();
    run(&test, None, "Sube los cambios", &["Permitir"]).await;
    let repos = fake.repos.lock().unwrap();
    let files = repos["sergio/web"].files("nova/cambios-hechos-con-nova");
    assert_eq!(files.into_iter().collect::<Vec<_>>(), [
        (".env".to_string(), "PUERTO=1".to_string()),
        ("atajo".into(), "/etc/passwd".into()),
        ("src/a.txt".into(), "adiós".into()),
    ]);
}

#[tokio::test]
async fn failing_checks_bring_their_log_and_merging_always_asks() {
    let checks = call("github_checks", json!({ "repo": "web", "pr": 1 }));
    let merge = call("github_merge", json!({ "repo": "sergio/web", "pr": "1" }));
    let (test, fake) = with_github(&[&checks, &merge, &merge, END, OK]).await;
    {
        let mut repos = fake.repos.lock().unwrap();
        let repo = repos.entry("sergio/web".into()).or_default();
        repo.edit("main", "a", "1");
        repo.edit("cambio", "a", "2");
        repo.pulls.push(("Cambio".into(), "cambio".into(), true));
        repo.checks = vec![
            json!({ "id": 7, "name": "pruebas", "status": "completed", "conclusion": "failure", "app": { "slug": "github-actions" } }),
            json!({ "id": 8, "name": "estilo", "status": "completed", "conclusion": "success" }),
        ];
    }
    test.brain.connectors.allow(GITHUB, &["github_merge".into()], Permission::Allow).unwrap();
    let (steps, asked) = run(&test, None, "Mira la PR 1 de web en GitHub y únela", &["no", "sí"]).await;
    let log = output(&steps[0]);
    assert!(log.contains("«pruebas»") && log.contains("punto y coma") && !log.contains("limpieza") && !log.contains("2026-"), "{log}");
    assert_eq!(asked.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(), [InterventionKind::Approval; 2]);
    assert_eq!((steps[1].ok, steps[2].ok), (Some(false), Some(true)), "{steps:?}");
    assert_eq!(fake.repos.lock().unwrap()["sergio/web"].files("main")["a"], "2");
}

#[tokio::test]
async fn a_project_can_turn_a_connector_off() {
    let read = call("github_repos", json!({}));
    let (test, fake) = with_github(&[&read, END, OK, &read, END, OK]).await;
    let project = test.project();
    test.brain.store.set_connectors_off(&project, &[GITHUB.into()]).unwrap();
    let (steps, _) = run(&test, Some(project.clone()), "Mira mis repositorios de GitHub", &[]).await;
    assert!(output(&steps[0]).contains("No existe la herramienta"), "{steps:?}");
    assert!(test.engine.requests.lock().unwrap()[0].system.contains("no lo tiene conectado aquí"));
    test.brain.store.set_connectors_off(&project, &[]).unwrap();
    let before = fake.calls.lock().unwrap().len();
    let (steps, _) = run(&test, Some(project.clone()), "Mira mis repositorios de GitHub", &[]).await;
    assert!(steps.last().is_some_and(|step| step.ok == Some(true)) && fake.calls.lock().unwrap().len() > before, "{steps:?}");
    test.brain.store.set_connectors_off(&project, &[GITHUB.into()]).unwrap();
    test.brain.store.delete_project(&project, true).unwrap();
    assert!(test.brain.store.connectors_off_in(&project).unwrap().is_empty());
}

// ------------------------------------------------------------ Servidores MCP ---

#[derive(Default)]
struct Service {
    base: Mutex<String>,
    /// Sin inicio de sesión y con la versión de antes.
    old: bool,
    challenge: Mutex<String>,
    token: Mutex<String>,
    refreshes: Mutex<u32>,
    revoked: Mutex<bool>,
    calls: Mutex<Vec<Value>>,
}

async fn service(Shared(service): Shared<Arc<Service>>, uri: Uri, headers: HeaderMap, body: Bytes) -> axum::response::Response {
    let base = service.base.lock().unwrap().clone();
    let form: BTreeMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    match uri.path() {
        "/.well-known/oauth-protected-resource/mcp" if !service.old => {
            Json(json!({ "resource": format!("{base}/mcp"), "authorization_servers": [base], "scopes_supported": ["notas"] })).into_response()
        }
        "/.well-known/oauth-authorization-server" if !service.old => Json(json!({
            "issuer": base, "authorization_endpoint": format!("{base}/entrar"), "token_endpoint": format!("{base}/token"),
            "registration_endpoint": format!("{base}/registro"), "authorization_response_iss_parameter_supported": true,
            "code_challenge_methods_supported": ["S256"]
        }))
        .into_response(),
        "/registro" => {
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["application_type"], "native");
            (StatusCode::CREATED, Json(json!({ "client_id": "nova-1" }))).into_response()
        }
        "/token" => {
            assert_eq!((form["client_id"].as_str(), form["resource"].as_str()), ("nova-1", format!("{base}/mcp").as_str()));
            if form["grant_type"] == "refresh_token" {
                if *service.revoked.lock().unwrap() {
                    return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" }))).into_response();
                }
                *service.refreshes.lock().unwrap() += 1;
            } else {
                use base64::Engine;
                let digest = sha2::Sha256::digest(form["code_verifier"].as_bytes());
                assert_eq!(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest), *service.challenge.lock().unwrap());
            }
            let token = format!("t{}", service.refreshes.lock().unwrap());
            service.token.lock().unwrap().clone_from(&token);
            Json(json!({ "access_token": token, "refresh_token": "r", "expires_in": 3600 })).into_response()
        }
        "/mcp" => {
            let given = headers.get("authorization").and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
            if !service.old && (given.is_empty() || given != format!("Bearer {}", service.token.lock().unwrap())) {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            let request: Value = serde_json::from_slice(&body).unwrap();
            let method = request["method"].as_str().unwrap();
            let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default();
            if service.old {
                match method {
                    "server/discover" => return StatusCode::BAD_REQUEST.into_response(),
                    "initialize" => {
                        let reply = json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "protocolVersion": "2025-06-18" } });
                        return ([("mcp-session-id", "s1")], Json(reply)).into_response();
                    }
                    _ => assert_eq!((header("mcp-session-id"), header("mcp-protocol-version")), ("s1", "2025-06-18")),
                }
                if method.starts_with("notifications/") {
                    return StatusCode::ACCEPTED.into_response();
                }
            } else {
                assert_eq!((header("mcp-protocol-version"), header("mcp-method")), ("2026-07-28", method));
            }
            let result = match method {
                "server/discover" => json!({ "resultType": "complete", "supportedVersions": ["2026-07-28"] }),
                "tools/list" => json!({ "resultType": "complete", "tools": [
                    { "name": "buscar-notas", "title": "Buscar notas", "description": "Busca notas", "annotations": { "readOnlyHint": true },
                      "inputSchema": { "type": "object", "properties": { "texto": { "type": "string" } } } },
                    { "name": "crear", "description": "Crea una nota", "annotations": { "destructiveHint": false },
                      "inputSchema": { "type": "object" } },
                    { "name": "borrar", "description": "Borra una nota", "inputSchema": { "type": "object" } }
                ] }),
                "tools/call" => {
                    service.calls.lock().unwrap().push(request["params"].clone());
                    json!({ "resultType": "complete", "content": [{ "type": "text", "text": "Nota: comprar pan" }] })
                }
                _ => panic!("{method}"),
            };
            let reply = json!({ "jsonrpc": "2.0", "id": request["id"], "result": result });
            // Las llamadas contestan con sucesos, y con un aviso antes.
            if method == "tools/call" {
                let text = format!("data: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}}\n\ndata: {reply}\n\n");
                return ([("content-type", "text/event-stream")], text).into_response();
            }
            Json(reply).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn start_service(old: bool) -> (Arc<Service>, String) {
    let fake = Arc::new(Service { old, ..Default::default() });
    let base = serve(axum::Router::new().fallback(service).with_state(Arc::clone(&fake))).await;
    *fake.base.lock().unwrap() = base.clone();
    (fake, format!("{base}/mcp"))
}

/// Hace de navegador: da el permiso y vuelve a Nova.
async fn sign_in(service: &Service, page: &Url, issuer: &str) -> String {
    let query: BTreeMap<String, String> = page.query_pairs().into_owned().collect();
    assert_eq!((query["scope"].as_str(), query["code_challenge_method"].as_str()), ("notas", "S256"));
    service.challenge.lock().unwrap().clone_from(&query["code_challenge"]);
    let mut back = Url::parse(&query["redirect_uri"]).unwrap();
    back.query_pairs_mut().append_pair("code", "c1").append_pair("state", &query["state"]).append_pair("iss", issuer);
    reqwest::get(back).await.unwrap().text().await.unwrap()
}

fn plain(folder: &Path) -> Arc<Connectors> {
    Arc::new(Connectors::open(folder, Arc::new(Secrets::in_memory())).unwrap())
}

#[tokio::test]
async fn a_server_is_connected_from_its_address_and_renews_its_permission() {
    let (fake, address) = start_service(false).await;
    let folder = tempfile::tempdir().unwrap();
    let connectors = plain(folder.path());
    let id = connectors.add("Mis notas", &address).unwrap();
    assert_eq!(id, "mis_notas");

    // Quien contesta no es quien dio la página: no se conecta.
    let page = connectors.connect(&id, Credentials::default()).await.unwrap().unwrap();
    sign_in(&fake, &page, "https://otro.test").await;
    let shown = until(&connectors, &id, |shown| shown.waiting.is_none()).await;
    assert!(!shown.connected && !shown.problem.is_empty());

    let base = fake.base.lock().unwrap().clone();
    let page = connectors.connect(&id, Credentials::default()).await.unwrap().unwrap();
    sign_in(&fake, &page, &base).await;
    let shown = until(&connectors, &id, |shown| shown.connected && shown.waiting.is_none()).await;
    assert!(shown.problem.is_empty());
    // Es un servidor cualquiera: aunque diga que solo lee, se pregunta.
    let tools = connectors.tools(&[]);
    let seen: Vec<_> = tools.iter().map(|tool| (tool.visible.as_str(), tool.permission)).collect();
    assert_eq!(seen, [("mis_notas__buscar_notas", Permission::Ask), ("mis_notas__crear", Permission::Ask), ("mis_notas__borrar", Permission::Ask)]);

    // El permiso caduca antes de tiempo: se renueva y se repite, sin que se note.
    *fake.token.lock().unwrap() = "otro".into();
    let text = connectors.call(&tools[0], &json!({ "texto": "pan" })).await.unwrap();
    assert_eq!((text.as_str(), *fake.refreshes.lock().unwrap()), ("Nota: comprar pan", 1));
    let sent = fake.calls.lock().unwrap()[0].clone();
    assert_eq!((sent["name"].as_str(), sent["arguments"]["texto"].as_str()), (Some("buscar-notas"), Some("pan")));

    // Retirado del todo, se dice y no se insiste.
    *fake.token.lock().unwrap() = "otro".into();
    *fake.revoked.lock().unwrap() = true;
    assert!(connectors.call(&tools[0], &json!({})).await.is_err());
    assert!(until(&connectors, &id, |_| true).await.problem.contains("caducado"));

    connectors.allow(&id, &["buscar-notas".into(), "borrar".into()], Permission::Allow).unwrap();
    connectors.allow(&id, &["crear".into()], Permission::Block).unwrap();
    let left: Vec<_> = connectors.tools(&[]).into_iter().map(|tool| (tool.info.name, tool.permission)).collect();
    assert_eq!(left, [("buscar-notas".to_string(), Permission::Allow), ("borrar".into(), Permission::Ask)]);
    connectors.remove(&id).unwrap();
    assert!(connectors.list().iter().all(|shown| shown.id != id));
}

#[tokio::test]
async fn older_servers_without_sign_in_still_work_from_the_agent() {
    let (fake, address) = start_service(true).await;
    let create = call("notas__crear", json!({ "texto": "pan" }));
    let find = call("find_tools", json!({ "connector": "notas", "search": "crea" }));
    let test = TestBrain::new(&[&find, &create, &create, END, OK]);
    let id = test.brain.connectors.add("Notas", &address).unwrap();
    assert_eq!(test.brain.connectors.connect(&id, Credentials::default()).await.unwrap(), None);
    let (steps, asked) = run(&test, None, "Apunta pan en Notas", &["Mejor mañana", "Permitir"]).await;
    assert!(output(&steps[0]).contains("notas__crear") && output(&steps[0]).contains("JSON Schema"), "{steps:?}");
    assert!(steps[1].ok == Some(false) && output(&steps[1]).contains("Mejor mañana"), "{steps:?}");
    assert_eq!((steps[2].ok, output(&steps[2])), (Some(true), "Nota: comprar pan"));
    assert!(asked[0].1.contains("«crear»") && asked[0].1.contains("texto: pan"), "{asked:?}");
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
}

#[test]
fn only_what_needs_no_registration_is_offered_as_a_plain_sign_in() {
    let folder = tempfile::tempdir().unwrap();
    for shown in plain(folder.path()).list() {
        let known = known(&shown.id).unwrap();
        let nova = if shown.id == GITHUB { github::Places::default().client_id.is_some() } else { known.client_id.is_some() };
        let free = shown.id != GITHUB && known.register.is_none();
        assert_eq!(shown.ready, nova || free, "{}", shown.id);
    }
}

#[test]
fn many_tools_are_searched_instead_of_listed() {
    let tool = |connector: &str, name: &str| ConnectorTool {
        visible: format!("{connector}__{name}"),
        connector: connector.into(),
        label: connector.into(),
        info: ToolInfo { name: name.into(), title: name.into(), description: "x ".repeat(100), schema: json!({}), kind: Kind::Read },
        permission: Permission::Allow,
    };
    let mut tools: Vec<_> = (0..30).map(|n| tool("notion", &format!("a{n}"))).collect();
    tools.push(tool("linear", "issues"));
    let lines = describe(&tools, "Mira linear", 200);
    assert!(lines.len() == 2 && lines[0].contains("linear__issues") && lines[1].contains("notion"), "{lines:?}");
    assert!(search(&tools, &json!({ "connector": "Slack" })).is_err());
    let found = search(&tools, &json!({ "search": "issues" })).unwrap();
    assert!(found.starts_with("linear__issues") && found.contains("notion__a29"), "{found}");
}

#[tokio::test]
async fn the_chat_knows_what_is_connected() {
    let (test, _fake) = with_github(&[]).await;
    let connectors = &test.brain.connectors;
    let note = connectors.chat_note(&[], "Mira mi Notion");
    assert!(note.contains("ha conectado GitHub") && note.contains("puede usar Notion"), "{note}");
    assert!(connectors.chat_note(&[GITHUB.into()], "hola").is_empty());
}

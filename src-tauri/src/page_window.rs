//! La ventana oculta donde Nova prueba las apps que hace.

use crate::builder::page::{read_report, PageReport, PageRunner, Site, SCHEME};
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio_util::sync::CancellationToken;

/// Las pruebas tienen su propio límite. Esto es para una página que se bloquea.
const SILENCE: Duration = Duration::from_secs(12);
const TOTAL: Duration = Duration::from_secs(180);

pub struct WindowPages {
    app: AppHandle,
    /// De una en una: comparten procesador con el modelo.
    turn: tokio::sync::Mutex<()>,
}

impl WindowPages {
    pub fn new(app: AppHandle) -> Self {
        Self { app, turn: Default::default() }
    }
}

/// Al terminar, también si se cancela, la ventana se cierra.
struct Closing(WebviewWindow, std::path::PathBuf);

impl Drop for Closing {
    fn drop(&mut self) {
        if let Err(error) = self.0.destroy() {
            tracing::warn!(%error, "no se pudo cerrar la ventana de pruebas");
        }
        // Solo existe en Linux.
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn own(url: &url::Url) -> bool {
    // En Windows los esquemas propios van como http://prueba.localhost.
    url.scheme() == SCHEME || url.host_str() == Some(&format!("{SCHEME}.localhost")) || matches!(url.scheme(), "about" | "blob" | "data")
}

/// `None` si la página todavía está cargando: el sistema descarta la pregunta.
async fn ask(window: &WebviewWindow) -> Result<Option<String>> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let sender = Mutex::new(Some(sender));
    window.eval_with_callback("JSON.stringify(window.__nova ?? {})", move |reply| {
        if let Some(sender) = sender.lock().unwrap().take() {
            let _ = sender.send(reply);
        }
    })?;
    Ok(receiver.await.ok())
}

#[async_trait]
impl PageRunner for WindowPages {
    async fn run(&self, root: &Path, cancel: &CancellationToken) -> Result<Option<PageReport>> {
        let _turn = self.turn.lock().await;
        let site = Site::open(root)?;
        let base = if cfg!(windows) { format!("http://{SCHEME}.localhost") } else { format!("{SCHEME}://localhost") };
        let url = format!("{base}/{}/", site.0).parse()?;
        let builder = WebviewWindowBuilder::new(&self.app, format!("prueba-{}", site.0), WebviewUrl::CustomProtocol(url))
            .title("Nova prueba la app")
            .inner_size(1120.0, 820.0)
            .visible(false)
            .focused(false)
            .skip_taskbar(true)
            .background_throttling(BackgroundThrottlingPolicy::Disabled)
            .on_navigation(own)
            .on_new_window(|_, _| NewWindowResponse::Deny)
            .on_download(|_, _| false);
        // Nada de una prueba pasa a la siguiente. En Linux, Tauri no da los esquemas
        // propios a las ventanas de incógnito, pero sí a las que tienen su carpeta.
        let data = std::env::temp_dir().join(format!("nova-prueba-{}", site.0));
        #[cfg(target_os = "linux")]
        let builder = builder.data_directory(data.clone());
        #[cfg(not(target_os = "linux"))]
        let builder = builder.incognito(true);
        let window = builder.build().context("no se pudo abrir la ventana de pruebas")?;
        let window = Closing(window, data);
        let work = async {
            let mut last = PageReport::default();
            loop {
                tokio::time::sleep(Duration::from_millis(200)).await;
                match tokio::time::timeout(SILENCE, ask(&window.0)).await {
                    Ok(reply) => {
                        // Mientras carga todavía no hay informe.
                        last = reply?.and_then(|reply| read_report(&reply).ok()).unwrap_or(last);
                        if last.done {
                            return anyhow::Ok(last);
                        }
                    }
                    Err(_) => {
                        last.errors.push("La página se queda bloqueada: hay un bucle que no termina.".into());
                        return Ok(last);
                    }
                }
            }
        };
        tokio::select! {
            report = tokio::time::timeout(TOTAL, work) => match report {
                Ok(report) => Ok(Some(report?)),
                Err(_) => bail!("Las pruebas de la página no han terminado en {} s.", TOTAL.as_secs()),
            },
            () = cancel.cancelled() => bail!(crate::model_engine::CANCELLED),
        }
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

    const PAGE: &str = r#"<!doctype html><html lang="es"><head><title>Notas</title></head><body>
        <input id="texto"><button id="mas" onclick="poner()">Añadir</button><ul id="lista"></ul>
        <script src="app.js"></script></body></html>"#;
    const GOOD: &str = r#"let notas = JSON.parse(localStorage.getItem("notas") ?? "[]");
        const pintar = () => { document.getElementById("lista").innerHTML = notas.map((n) => `<li>${n}</li>`).join(""); };
        function poner() { notas.push(document.getElementById("texto").value); localStorage.setItem("notas", JSON.stringify(notas)); pintar(); }
        pintar();"#;
    const TESTS: &str = r##"test("añade y recuerda", async () => {
            await type("#texto", "pan");
            await click("#mas");
            expect(count("#lista li")).toBe(1);
            await reload();
            expect(text("#lista")).toBe("pan");
        });
        test("empieza vacía", async () => { expect(notas.length).toBe(0); notas = [1]; expect(notas).toEqual([1]); });
        test("falla a propósito", async () => { await click("#no-existe"); });"##;

    /// Una app sin más ventanas que las de pruebas, mientras dura `work`.
    fn with_windows<F: std::future::Future<Output = ()> + Send + 'static>(work: impl FnOnce(WindowPages) -> F + Send + 'static) {
        let app = tauri::Builder::default()
            .any_thread()
            .register_uri_scheme_protocol(SCHEME, |_, request| crate::serve_test_page(request.uri().path()))
            .setup(move |app| {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let done = tauri::async_runtime::spawn(work(WindowPages::new(handle.clone()))).await;
                    handle.exit(if done.is_ok() { 0 } else { 1 });
                });
                Ok(())
            })
            .build(tauri::generate_context!())
            .unwrap();
        let code = app.run_return(|_, event| {
            // Al cerrar la última ventana de pruebas, la app sigue.
            if let tauri::RunEvent::ExitRequested { api, code: None, .. } = event {
                api.prevent_exit();
            }
        });
        assert_eq!(code, 0);
    }

    /// Con la ventana de verdad: `xvfb-run cargo test --lib real_window -- --ignored --nocapture`.
    #[test]
    #[ignore = "necesita una pantalla"]
    fn a_real_window_tests_real_pages() {
        with_windows(|pages| async move {
            let mut found = HashMap::new();
            let wide = PAGE.replace("<ul", "<div style='width:900px'>ancho</div><ul");
            let blank = PAGE.replace("<ul", "<button aria-label='Borrar'></button><ul");
            let launched = format!("{TESTS}\nconst todas = [test(\"sin código\")];\nfor (const test of todas) {{\n  test();\n}}\n");
            for (name, page, code) in [
                ("lanzadas", PAGE, GOOD),
                ("bien", PAGE, GOOD),
                ("rota", PAGE, "nada();"),
                ("bucle", PAGE, "while (true) {}"),
                ("red", PAGE, "fetch('https://example.com/a').catch(() => {});"),
                ("ancha", &wide, GOOD),
                ("vacía", &blank, GOOD),
            ] {
                let folder = tempfile::tempdir().unwrap();
                let tests = if name == "lanzadas" { &launched } else { TESTS };
                for (file, text) in [("index.html", page), ("app.js", code), ("pruebas.js", tests)] {
                    std::fs::write(folder.path().join(file), text).unwrap();
                }
                let start = std::time::Instant::now();
                let report = pages.run(folder.path(), &CancellationToken::new()).await.unwrap().unwrap();
                println!("{name}, {:.1} s: {report:?}", start.elapsed().as_secs_f32());
                found.insert(name, report);
            }
            let errors = |name: &str| found[name].errors.join("\n");
            let good: Vec<bool> = found["bien"].tests.iter().map(|test| test.error.is_none()).collect();
            assert_eq!(good, [true, true, false], "{:?}", found["bien"]);
            let launched: Vec<bool> = found["lanzadas"].tests.iter().map(|test| test.error.is_none()).collect();
            assert_eq!(launched, [true, true, false, false], "{:?}", found["lanzadas"]);
            assert!(errors("lanzadas").is_empty(), "{}", errors("lanzadas"));
            assert!(found["bien"].warnings.is_empty() && !found["ancha"].warnings.is_empty());
            assert!(found["vacía"].warnings.len() == 1 && found["vacía"].warnings[0].contains("se ve vacío"), "{:?}", found["vacía"]);
            let wrong = found["bien"].tests[2].error.as_deref().unwrap();
            assert!(wrong.contains("no hay #no-existe") && wrong.contains("#texto, #mas, #lista"), "{wrong}");
            assert!(errors("rota").contains("nada") && errors("rota").contains("app.js, línea 1"), "{}", errors("rota"));
            assert!(errors("rota").contains("index.html, línea 2"), "{}", errors("rota"));
            assert!(errors("bucle").contains("bucle"), "{}", errors("bucle"));
            assert!(errors("red").contains("internet"), "{}", errors("red"));
        });
    }

    /// Una app entera, con un modelo y una ventana de verdad: `NOVA_TEST_MODEL`. Con `NOVA_TEST_GOALS`,
    /// separados por `;`, se piden otras cosas en la misma conversación. Deja la app en `NOVA_TEST_OUTPUT`.
    #[test]
    #[ignore = "necesita un modelo descargado y una pantalla"]
    fn a_real_model_builds_an_app() {
        use crate::brain::testing::TestBrain;
        use crate::local_engine::LocalEngine;
        use crate::model_engine::ModelEngine;
        use crate::protocol::{ChatMode, ServerEvent};
        with_windows(|pages| async move {
            let _ = tracing_subscriber::fmt().with_env_filter("nova_lib=debug").try_init();
            let mut settings = crate::settings::Settings::default();
            settings.engine.model_path = std::env::var("NOVA_TEST_MODEL").expect("falta NOVA_TEST_MODEL");
            let engine = Arc::new(LocalEngine::start(Arc::new(std::sync::RwLock::new(settings)), Arc::new(|| {})).unwrap());
            let test = TestBrain::with_pages(engine.clone(), Arc::new(pages));
            if let Ok(output) = std::env::var("NOVA_TEST_OUTPUT") {
                let mut settings = test.brain.settings();
                settings.agent.workspace = output;
                test.brain.save_settings(settings).unwrap();
            }
            let mut project = Some(test.project());
            let goals = std::env::var("NOVA_TEST_GOALS").unwrap_or_else(|_| "Hazme una app de tareas pendientes".into());
            let (start, mut chat, mut steps) = (std::time::Instant::now(), None, HashMap::new());
            for goal in goals.split(';') {
                println!("\n== {goal}");
                let mut events = test.brain.subscribe();
                let id = test.brain.send_in_project(chat.take(), project.take(), goal, ChatMode::Agent, Default::default()).unwrap();
                loop {
                    match events.recv().await {
                        Ok(ServerEvent::AgentNodeUpdated { node }) => {
                            let seen = steps.entry(node.id.clone()).or_insert(0);
                            for step in node.steps.iter().skip(*seen).take_while(|step| step.output.is_some()) {
                                *seen += 1;
                                let output = crate::tools::clip(step.output.as_deref().unwrap_or_default(), 700);
                                let input = crate::tools::clip(&step.input, 120);
                                println!("{:>5.0} s  [{}] {} {:?} {input} → {output}", start.elapsed().as_secs_f32(), node.goal, step.tool, step.ok);
                            }
                        }
                        Ok(ServerEvent::RunFinished { status, .. }) => {
                            let reply = test.brain.store.messages(&id).unwrap().pop().unwrap();
                            println!("{status:?} en {:.0} s:\n{}", start.elapsed().as_secs_f32(), reply.content);
                            break;
                        }
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(error) => panic!("{error}"),
                    }
                }
                chat = Some(id);
            }
            engine.unload().await;
        });
    }
}

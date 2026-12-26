use super::*;
use elements::App;
use serde_json::{json, Value};

fn app(pid: u32, name: &str, shown: bool) -> App {
    App { id: (pid, 1), name: name.into(), alias: String::new(), shown }
}

struct Desk {
    desktop: Arc<FakeDesktop>,
    control: ComputerControl,
    run: CancellationToken,
    judge: Judge,
}

impl Desk {
    /// Correo delante, Safari detrás y Notas minimizada.
    fn new(task: &str) -> Self {
        let desktop = Arc::new(FakeDesktop::default());
        *desktop.apps.lock().unwrap() = vec![app(5, "Mail", true), app(6, "Safari", true), app(7, "Notas", false)];
        desktop.controls.lock().unwrap().items.push(button("Aceptar"));
        desktop.controls.lock().unwrap().id = (5, 1);
        let control = control(&desktop);
        Self { desktop, control, run: CancellationToken::new(), judge: Judge { task: task.into(), ..judge(true) } }
    }
    async fn step(&self, args: Value) -> Result<String> {
        let request = Request::parse(&args, false, 16384)?;
        let settings = settings(ComputerMode::Live);
        Ok(self.control.run_request(request, &settings, "r", &self.run, &self.judge).await?.text)
    }
    fn log(&self) -> Vec<String> {
        self.desktop.log.lock().unwrap().clone()
    }
    fn front(&self) -> u32 {
        self.desktop.controls.lock().unwrap().id.0
    }
}

#[tokio::test(start_paused = true)]
async fn the_app_in_the_task_comes_to_the_front() {
    let desk = Desk::new("Configura en safari un Mac mini");
    let seen = desk.step(json!({"action":"look"})).await.unwrap();
    assert_eq!(desk.front(), 6);
    assert!(seen.starts_with("Aplicaciones abiertas: Mail, Safari, Notas."), "{seen}");
    // Solo la primera vez: después decide el modelo.
    desk.step(json!({"action":"look","app":"Notas"})).await.unwrap();
    let seen = desk.step(json!({"action":"look"})).await.unwrap();
    assert!(desk.front() == 7 && !seen.contains("Aplicaciones abiertas"), "{seen}");
}

#[tokio::test(start_paused = true)]
async fn what_the_user_wanted_to_show_stays_in_front() {
    let desk = Desk::new("Copia esto en Safari");
    desk.control.remember_window(false);
    desk.control.begin_screen().unwrap();
    desk.step(json!({"action":"look"})).await.unwrap();
    assert_eq!(desk.front(), 5);
}

#[tokio::test(start_paused = true)]
async fn when_nova_steps_aside_the_window_behind_is_used() {
    let desk = Desk::new("Pulsa Aceptar");
    desk.desktop.nothing.store(true, Ordering::SeqCst);
    desk.control.begin_screen().unwrap();
    assert!(desk.step(json!({"action":"look"})).await.unwrap().contains("Aceptar"));
    assert_eq!(desk.log(), ["activate 5"]);

    let empty = Desk::new("Pulsa Aceptar");
    empty.desktop.nothing.store(true, Ordering::SeqCst);
    empty.desktop.apps.lock().unwrap().retain(|app| !app.shown);
    let error = empty.step(json!({"action":"look"})).await.unwrap_err().to_string();
    assert!(error.contains("No hay ninguna ventana delante. Aplicaciones abiertas: Notas."), "{error}");
}

#[tokio::test(start_paused = true)]
async fn a_window_on_top_does_not_get_the_click() {
    let desk = Desk::new("Pulsa Aceptar en Safari");
    desk.step(json!({"action":"look"})).await.unwrap();
    // Llega un correo y se pone delante.
    desk.desktop.controls.lock().unwrap().id = (5, 1);
    let covered = desk.desktop.controls.lock().unwrap().clone();
    let seen = desk.step(json!({"action":"click","element":1})).await;
    assert_eq!((desk.front(), covered.id.0), (6, 5));
    assert!(seen.unwrap().starts_with("Otra ventana tapaba «Safari»"));
    assert_eq!(desk.log(), ["activate 6", "activate 6", "click Left x1 150,140"]);

    // Si además se ha movido el ratón, ha sido el usuario: se le pregunta antes.
    desk.desktop.controls.lock().unwrap().id = (5, 1);
    *desk.desktop.mouse.lock().unwrap() = (900, 400);
    assert!(desk.step(json!({"action":"look"})).await.is_err());
    assert!(desk.judge.asked.lock().unwrap()[0].contains("movido el ratón"));
    assert_eq!(desk.front(), 5);
}

#[tokio::test(start_paused = true)]
async fn an_app_that_closes_is_not_clicked_elsewhere() {
    let desk = Desk::new("Pulsa Aceptar en Safari");
    desk.step(json!({"action":"look"})).await.unwrap();
    desk.desktop.apps.lock().unwrap().retain(|app| app.name != "Safari");
    desk.desktop.controls.lock().unwrap().id = (5, 1);
    let error = desk.step(json!({"action":"click","element":1})).await.unwrap_err().to_string();
    assert!(error.contains("«Safari» ya no está delante"), "{error}");
    assert_eq!(desk.log(), ["activate 6"]);
}

#[tokio::test(start_paused = true)]
async fn a_closed_app_is_opened_and_some_are_never_used() {
    let mut desk = Desk::new("Mira el mapa");
    desk.judge.closed = Some((desk.desktop.clone(), app(9, "Mapas", true)));
    let seen = desk.step(json!({"action":"look","app":"Mapas"})).await.unwrap();
    assert!(desk.front() == 9 && seen.starts_with("He abierto «Mapas»."), "{seen}");
    let error = desk.step(json!({"action":"look","app":"Fotoss"})).await.unwrap_err().to_string();
    assert!(error.starts_with("No existe. Aplicaciones abiertas: Mail"), "{error}");
    for name in ["Nova", "1Password", "/tmp/x.app"] {
        assert!(desk.step(json!({"action":"look","app":name})).await.is_err(), "{name}");
    }
    assert_eq!(desk.front(), 9);
}

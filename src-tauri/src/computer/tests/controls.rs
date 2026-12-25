use super::*;
use elements::{Elements, Grant, Role};
use serde_json::json;

fn request(n: usize) -> Request {
    Request::parse(&json!({"action":"click","target":"Aceptar","element":n}), false, 16384).unwrap()
}
fn look() -> Request {
    Request::parse(&json!({"action":"look"}), false, 16384).unwrap()
}

#[tokio::test(start_paused = true)]
async fn moved_renamed_expired() {
    let d = Arc::new(FakeDesktop::default());
    let control = control(&d);
    let (settings, run, j) = (settings(ComputerMode::Live), CancellationToken::new(), judge(true));
    let step = |req| control.run_request(req, &settings, "r", &run, &j);
    assert!(step(look()).await.unwrap_err().to_string().contains("visión"));
    d.controls.lock().unwrap().items.push(button("Guardar"));
    let first = step(look()).await.unwrap();
    assert!(first.image.is_none() && first.text.contains("1 botón «Guardar»"));
    d.controls.lock().unwrap().items[0].area.x = 250;
    let second = step(request(1)).await.unwrap();
    assert!(second.image.is_none() && second.text.contains("2 botón"));
    assert!(step(request(1)).await.is_err());
    d.controls.lock().unwrap().items[0].name = "Borrar".into();
    assert!(step(request(2)).await.is_err());
    assert_eq!(*d.log.lock().unwrap(), ["click Left x1 300,140"]);
    assert_eq!(j.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test(start_paused = true)]
async fn real_name_and_focus() {
    let d = Arc::new(FakeDesktop::default());
    let control = control(&d);
    let (settings, run, j) = (settings(ComputerMode::Live), CancellationToken::new(), judge(false));
    let step = |a| control.run(a, &settings, "r", &run, &j);
    d.controls.lock().unwrap().items.push(button("Eliminar todo"));
    step(Action::Look { monitor: None }).await.unwrap();
    assert!(step(click("Aceptar")).await.is_err());
    for key in ["enter", "space"] {
        assert!(step(Action::KeyCombo { keys: key.into(), target: "Aceptar".into() }).await.is_err());
    }
    let questions = j.asked.lock().unwrap().clone();
    assert_eq!(questions.len(), 3);
    assert!(questions.iter().all(|q| q.contains("Eliminar todo")));
    let write = Action::TypeText { text: "hola".into(), target: "Buscar".into() };
    d.controls.lock().unwrap().items[0] = elements::Element { password: true, ..button("") };
    assert!(step(write.clone()).await.is_err());
    d.controls.lock().unwrap().items[0] = button("Buscar");
    d.secure.store(true, Ordering::Relaxed);
    assert!(step(write).await.is_err());
    d.controls.lock().unwrap().items[0].own = true;
    assert!(step(click("Aceptar")).await.is_err());
    assert!(step(Action::KeyCombo { keys: "ctrl+s".into(), target: String::new() }).await.is_err());
    assert!(d.log.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn approval_does_not_follow_a_replaced_button() {
    let d = Arc::new(FakeDesktop::default());
    let mut control = control(&d);
    let (settings, run, j) = (settings(ComputerMode::Live), CancellationToken::new(), judge(true));
    d.controls.lock().unwrap().items.push(button("Eliminar todo"));
    let changed = d.clone();
    let first = AtomicBool::new(true);
    control.hide = Box::new(move || {
        if first.swap(false, Ordering::Relaxed) {
            changed.controls.lock().unwrap().items[0] = button("Otro")
        }
        Ok(())
    });
    let step = |req| control.run_request(req, &settings, "r", &run, &j);
    step(look()).await.unwrap();
    assert!(step(request(1)).await.is_err());
    assert!(d.log.lock().unwrap().is_empty());
    d.controls.lock().unwrap().items[0] = button("Eliminar todo");
    step(look()).await.unwrap();
    step(request(2)).await.unwrap();
    assert_eq!(j.asked.lock().unwrap().len(), 1);
    step(request(3)).await.unwrap();
    assert_eq!(j.asked.lock().unwrap().len(), 2);
    let e = button("Eliminar todo");
    let mut grant = Grant::new(&click("Aceptar"), (1, 2), e.clone(), None);
    grant.until = std::time::Instant::now();
    assert!(!Grant::take(&mut Some(grant), &click("Aceptar"), (1, 2), Some(&e), None));
}

#[test]
fn clipping_privacy_and_limits() {
    let screen = Area { x: -200, y: 0, width: 350, height: 300 };
    let sample = Elements { items: vec![button("Guardar"); 200], ..Default::default() }.visible(screen);
    assert_eq!(sample.items[0].area.width, 50);
    assert_eq!(sample.render(true, 100000, 1).1, 60);
    let (text, n) = sample.render(false, 100000, 1);
    assert_eq!(n, 150);
    assert!(text.contains("Fuera de la lista: 50") && text.chars().count() <= 6000);
    assert!(sample.render(false, 2048, 1).0.len() <= 512);
    let mut long = sample.clone();
    for e in &mut long.items {
        e.name = "á".repeat(300);
    }
    let (rendered, n) = long.render(false, 100000, 1);
    assert!(n < 150 && rendered.chars().count() <= 6000);
    let old = Elements { items: vec![button("Abrir")], ..Default::default() };
    let mut new = old.clone();
    new.items[0].role = Role::Link;
    assert!(old.resolve(0, &new).is_err());
    new.items.clear();
    assert!(old.resolve(0, &new).is_err());
    let mut protected = sample.clone();
    protected.items[0].password = true;
    protected.items[0].value = Some("secreto".into());
    let protected = protected.visible(screen);
    assert!(protected.items[0].name.is_empty() && protected.items[0].value.is_none());
    assert!(Elements { app: "KeePassXC".into(), ..sample }.visible(screen).items.is_empty());
    for p in [Some(true), None] {
        assert_eq!(elements::labels(p, || panic!("no se debe leer")), (String::new(), None));
    }
    assert!(Request::parse(&json!({"action":"click","target":"Aceptar"}), false, 4096).is_err());
    assert!(Request::parse(&json!({"action":"click","element":1}), false, 4096).is_err());
    assert!(Request::parse(&json!({"action":"type_text","target":"Campo","text":"hola"}), false, 4096).is_err());
    for name in ["click", "double_click", "right_click", "scroll", "type_text"] {
        let args = json!({"action":name,"element":2,"target":"Campo","text":"hola","direction":"up"});
        assert_eq!(Request::parse(&args, false, 4096).unwrap().number, Some(2));
    }
}

#[tokio::test(start_paused = true)]
async fn click_field_before_typing() {
    let d = Arc::new(FakeDesktop::default());
    let control = control(&d);
    let (settings, run, j) = (settings(ComputerMode::Live), CancellationToken::new(), judge(true));
    d.controls.lock().unwrap().items.push(elements::Element { role: Role::Field, ..button("Buscar") });
    let step = |req| control.run_request(req, &settings, "r", &run, &j);
    step(look()).await.unwrap();
    let req = Request::parse(&json!({"action":"type_text","target":"Buscar","element":1,"text":"gatos"}), false, 8192)
        .unwrap();
    let response = step(req).await.unwrap();
    assert!(response.text.contains("no ha cambiado"));
    assert_eq!(*d.log.lock().unwrap(), ["click Left x1 150,140", "type gatos"]);
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
#[ignore = "lee la ventana activa sin enviar entradas"]
fn list_active_window() -> Result<()> {
    use elements::ElementSource;
    let start = std::time::Instant::now();
    let list = elements::Native.list(true)?;
    // Sin nombres ni textos: es la pantalla de una persona.
    let mut roles = std::collections::BTreeMap::new();
    for e in &list.items {
        *roles.entry(format!("{:?}", e.role)).or_insert(0) += 1;
    }
    println!("{} controles en {:?} · incompleta={} · {roles:?}", list.items.len(), start.elapsed(), list.incomplete);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn unreadable_controls_work_as_before() {
    let d = Arc::new(FakeDesktop::default());
    let control = control(&d);
    let (settings, run, j) = (settings(ComputerMode::Live), CancellationToken::new(), judge(true));
    let step = |a| control.run(a, &settings, "r", &run, &j);
    step(Action::Look { monitor: None }).await.unwrap();
    step(click("Aceptar")).await.unwrap();
    assert_eq!(j.asked.lock().unwrap().len(), 0);
    step(click("Eliminar todo")).await.unwrap();
    assert_eq!(j.asked.lock().unwrap().len(), 1);
    step(Action::TypeText { text: "hola".into(), target: "Buscar".into() }).await.unwrap();
    assert_eq!(d.log.lock().unwrap().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn unreadable_controls_do_not_hide_what_is_known() {
    let d = Arc::new(FakeDesktop::default());
    let control = control(&d);
    let (settings, run, j) = (settings(ComputerMode::Live), CancellationToken::new(), judge(false));
    let step = |args, vision| {
        let request = Request::parse(&args, vision, 16384).unwrap();
        let (control, settings, run, j) = (&control, &settings, &run, &j);
        async move { control.run_request(request, settings, "r", run, j).await }
    };
    d.controls.lock().unwrap().items.push(elements::Element { password: true, ..button("") });
    step(json!({"action":"look"}), true).await.unwrap();
    d.unreadable.store(true, Ordering::Relaxed);
    // La lista ya decía que ahí hay una contraseña.
    let write = json!({"action":"type_text","target":"Buscar","text":"hola","x":150,"y":280});
    assert!(step(write, true).await.unwrap_err().to_string().contains("contraseñas"));
    // Sin visión no se pulsa a ciegas, aunque el modelo diga que es inofensivo.
    let click = json!({"action":"click","target":"Aceptar","x":150,"y":280});
    assert!(step(click.clone(), false).await.unwrap_err().to_string().contains("No puedo leer"));
    assert!(step(json!({"action":"key_combo","keys":"enter","target":"Aceptar"}), false).await.is_err());
    assert_eq!(j.asked.lock().unwrap().len(), 1);
    assert!(d.log.lock().unwrap().is_empty());
    step(click, true).await.unwrap();
    assert_eq!(d.log.lock().unwrap().len(), 1);
}

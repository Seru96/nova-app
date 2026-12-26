use super::*;
use elements::{Element, Elements, PageInfo, Role};
use serde_json::{json, Value};

/// Una tienda como la de verdad: dos «Seleccionar» iguales y casi todo fuera de la pantalla.
fn shop(url: &str) -> Elements {
    let item = |key: u64, role, name: &str, y| Element {
        role,
        key,
        name: name.into(),
        enabled: true,
        area: Area { x: 100, y, width: 200, height: 40 },
        ..Default::default()
    };
    let title = |name: &str, y| Element { heading: 1, ..item(0, Role::Text, name, y) };
    Elements {
        id: (1, 2),
        app: "Safari".into(),
        window: "Tienda".into(),
        page: Some(PageInfo { url: url.into(), title: "Mac mini".into(), first: 1 }),
        items: vec![
            item(1, Role::Button, "Volver", 0),
            title("Configura tu Mac mini", 100),
            item(2, Role::Radio, "16 GB de memoria", 1000),
            item(3, Role::Radio, "32 GB de memoria. Pago mensual de 90 €", 1100),
            item(4, Role::Button, "Seleccionar", 1200),
            item(5, Role::Button, "Seleccionar", 1300),
            Element { enabled: false, ..item(6, Role::Button, "Añadir a la bolsa", 1400) },
            item(7, Role::Field, "Código postal", 1500),
        ],
        ..Default::default()
    }
}

struct Trial {
    desktop: Arc<FakeDesktop>,
    control: ComputerControl,
    settings: ComputerSettings,
    run: CancellationToken,
    judge: Judge,
}

impl Trial {
    fn new(mode: ComputerMode, allow: bool, url: &str) -> Self {
        let desktop = Arc::new(FakeDesktop::default());
        *desktop.controls.lock().unwrap() = shop(url);
        let control = control(&desktop);
        let settings = ComputerSettings { max_actions: 20, ..settings(mode) };
        Self { desktop, control, settings, run: CancellationToken::new(), judge: judge(allow) }
    }
    async fn step(&self, args: Value) -> Result<String> {
        let request = Request::parse(&args, true, 16384)?;
        let seen = self.control.run_request(request, &self.settings, "r", &self.run, &self.judge).await?;
        assert!(seen.image.is_none(), "una web legible no necesita captura");
        Ok(seen.text)
    }
    fn log(&self) -> Vec<String> {
        self.desktop.log.lock().unwrap().clone()
    }
    fn change(&self, change: impl FnOnce(&mut Vec<Element>)) {
        change(&mut self.desktop.controls.lock().unwrap().items);
    }
}

const SHOP: &str = "https://tienda.example/mac-mini";

#[tokio::test(start_paused = true)]
async fn reads_the_whole_page_and_uses_what_is_offscreen() {
    let t = Trial::new(ComputerMode::Live, false, SHOP);
    let page = t.step(json!({"action":"look"})).await.unwrap();
    assert!(page.contains("# Configura tu Mac mini") && page.contains("[3] opción «32 GB"), "{page}");
    assert!(page.contains("botón «Añadir a la bolsa» (desactivado)") && !page.contains("Volver"), "{page}");
    // Elegir una opción no pregunta, aunque hable de pagos.
    let after = t.step(json!({"action":"click","element":"[3]"})).await.unwrap();
    assert!(after.starts_with("No ha cambiado nada"), "{after}");
    // El ratón ha ido hasta ella, tras desplazar la página.
    assert_eq!(t.log(), ["click Left x1 200,260"]);
    // Si el clic no hizo nada, a la segunda lo acciona el sistema.
    t.step(json!({"action":"click","element":3})).await.unwrap();
    assert_eq!(t.log()[1], "press 32 GB de memoria. Pago mensual de 90 €");
    // Entre dos botones iguales, el que se ha elegido.
    t.step(json!({"action":"click","element":5})).await.unwrap();
    assert_eq!(t.log().len(), 3);
    let (_, y) = *t.desktop.mouse.lock().unwrap();
    let area = t.desktop.controls.lock().unwrap().items[5].area;
    assert!(area.contains(200, y));
    assert!(t.judge.asked.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn numbers_stay_and_changes_are_told() {
    let t = Trial::new(ComputerMode::Live, true, SHOP);
    t.step(json!({"action":"look"})).await.unwrap();
    t.change(|items| {
        items[6].enabled = true;
        items.insert(2, Element { key: 9, role: Role::Link, name: "Oferta".into(), enabled: true, ..Default::default() });
    });
    let found = t.step(json!({"action":"find","text":"anadir BOLSA"})).await.unwrap();
    assert!(found.contains("[6] botón «Añadir a la bolsa»\n") && found.contains("1 coincidencias"), "{found}");
    assert!(t.step(json!({"action":"find","text":"iPad"})).await.unwrap().contains("no está en esta página"));
    t.change(|items| items.retain(|e| e.key != 5));
    let gone = t.step(json!({"action":"click","element":5})).await.unwrap_err();
    assert!(gone.to_string().contains("Vuelve a mirar"));
    t.step(json!({"action":"look"})).await.unwrap();
    assert!(t.step(json!({"action":"click","element":99})).await.unwrap_err().to_string().contains("[99]"));
    assert!(t.log().is_empty());
}

#[tokio::test(start_paused = true)]
async fn disabled_and_renamed_controls_are_not_pressed() {
    let t = Trial::new(ComputerMode::Live, true, SHOP);
    t.step(json!({"action":"look"})).await.unwrap();
    let off = t.step(json!({"action":"click","element":6})).await.unwrap_err();
    assert!(off.to_string().contains("Suele faltar elegir algo antes"));
    t.change(|items| items[4].name = "Comprar ahora".into());
    assert!(t.step(json!({"action":"click","element":4})).await.is_err());
    assert!(t.log().is_empty());
}

#[tokio::test(start_paused = true)]
async fn paying_always_asks_with_the_real_name() {
    let t = Trial::new(ComputerMode::Live, false, "https://tienda.example/checkout/payment");
    let page = t.step(json!({"action":"look"})).await.unwrap();
    assert!(page.starts_with("Estás en la página donde se paga"), "{page}");
    assert!(t.control.at_payment("r") && !t.control.at_payment("otro"));
    // Da igual cómo lo llame el modelo.
    assert!(t.step(json!({"action":"click","element":4,"target":"Cerrar aviso"})).await.is_err());
    let asked = t.judge.asked.lock().unwrap().clone();
    assert!(asked[0].contains("Seleccionar") && asked[0].contains("página de pago"), "{asked:?}");
    assert!(t.step(json!({"action":"key_combo","keys":"enter","target":"Continuar"})).await.is_err());
    t.change(|items| {
        items[7].name = "Número de tarjeta".into();
        items[4].name = "Comprar ahora".into();
    });
    t.step(json!({"action":"look"})).await.unwrap();
    let card = t.step(json!({"action":"type_text","element":7,"text":"4242"})).await.unwrap_err();
    assert!(card.to_string().contains("tarjetas"), "{card}");
    assert!(t.step(json!({"action":"click","element":4})).await.is_err());
    assert!(t.log().is_empty());
}

#[tokio::test(start_paused = true)]
async fn types_only_in_the_chosen_field() {
    let t = Trial::new(ComputerMode::Live, false, SHOP);
    t.change(|items| items[7].value = Some("08001".into()));
    t.step(json!({"action":"look"})).await.unwrap();
    assert!(t.step(json!({"action":"type_text","element":4,"text":"28001"})).await.is_err());
    let blind = json!({"action":"type_text","target":"Código postal","text":"28001","x":350,"y":420});
    assert!(t.step(blind).await.unwrap_err().to_string().contains("«element»"));
    assert!(t.log().is_empty());
    t.step(json!({"action":"type_text","element":7,"text":"28001"})).await.unwrap();
    let all = if cfg!(target_os = "macos") { "keys meta+a" } else { "keys ctrl+a" };
    assert_eq!(t.log()[1..], [all.to_string(), "type 28001".into()]);
}

#[tokio::test(start_paused = true)]
async fn covered_controls_are_pressed_by_the_system() {
    let t = Trial::new(ComputerMode::Live, false, SHOP);
    // El dibujo de la opción va encima y es lo que se encuentra bajo el ratón.
    t.change(|items| {
        let area = items[3].area;
        items.push(Element { role: Role::Text, name: "32 GB".into(), enabled: true, area, ..Default::default() });
    });
    t.step(json!({"action":"look"})).await.unwrap();
    t.step(json!({"action":"click","element":3})).await.unwrap();
    assert_eq!(t.log(), ["press 32 GB de memoria. Pago mensual de 90 €"]);
    assert_eq!(*t.desktop.mouse.lock().unwrap(), (200, 260));
}

#[tokio::test(start_paused = true)]
async fn dry_run_only_points() {
    let t = Trial::new(ComputerMode::DryRun, true, SHOP);
    t.step(json!({"action":"look"})).await.unwrap();
    let text = t.step(json!({"action":"click","element":3})).await.unwrap();
    assert!(text.starts_with("[SIMULACIÓN]") && text.contains("32 GB"), "{text}");
    assert!(t.log().is_empty());
}

#[tokio::test(start_paused = true)]
async fn long_pages_are_read_in_parts() {
    let t = Trial::new(ComputerMode::Live, true, SHOP);
    t.change(|items| {
        for n in 0..400 {
            let name = format!("Accesorio número {n} con un nombre bastante largo");
            items.push(Element { key: 100 + n, role: Role::Link, name, enabled: true, ..Default::default() });
        }
    });
    let first = t.step(json!({"action":"look"})).await.unwrap();
    assert!(first.contains("usa «more»") && !first.contains("número 399 "));
    let mut parts = 1;
    let mut all = first;
    while !all.contains("(Fin de la página)") {
        all.push_str(&t.step(json!({"action":"more"})).await.unwrap());
        parts += 1;
    }
    assert!((0..400).all(|n| all.contains(&format!("número {n} "))) && parts < 8, "{parts}");
    assert!(t.step(json!({"action":"more"})).await.unwrap_err().to_string().contains("No hay más"));
}

#[tokio::test(start_paused = true)]
async fn signing_in_always_asks() {
    let t = Trial::new(ComputerMode::Live, false, "https://tienda.example/cuenta");
    t.change(|items| {
        items[2] = Element { password: true, role: Role::Field, name: String::new(), ..items[2].clone() };
        items[4].name = "Continuar".into();
        items[5] = Element { role: Role::Link, name: "Seguir".into(), ..items[5].clone() };
    });
    t.step(json!({"action":"look"})).await.unwrap();
    // El navegador puede haber rellenado la contraseña: basta un botón, un enlace o Intro.
    for args in [
        json!({"action":"click","element":4}),
        json!({"action":"click","element":5}),
        json!({"action":"key_combo","keys":"enter","target":"Continuar"}),
    ] {
        assert!(t.step(args).await.is_err());
    }
    let asked = t.judge.asked.lock().unwrap().clone();
    assert!(asked.len() == 3 && asked.iter().all(|text| text.contains("iniciar sesión")), "{asked:?}");
    assert!(t.step(json!({"action":"type_text","element":2,"text":"x"})).await.is_err());
    assert!(t.log().is_empty());
}

#[tokio::test(start_paused = true)]
async fn checkout_steps_ask_but_are_not_the_end() {
    let t = Trial::new(ComputerMode::Live, false, "https://tienda.example/checkout/entrega");
    let page = t.step(json!({"action":"look"})).await.unwrap();
    assert!(page.starts_with("Esta aún no es la página donde se paga") && !t.control.at_payment("r"), "{page}");
    assert!(t.step(json!({"action":"click","element":4})).await.is_err());
    assert!(t.judge.asked.lock().unwrap()[0].contains("paso de la compra"));
    assert!(t.log().is_empty());
}

/// Como la tienda de Apple: Ethernet aparece tarde, sin nada marcado, y «Continuar» sigue apagado.
fn late_question(items: &mut Vec<Element>) {
    items[3].chosen = true;
    let area = Area { x: 100, y: 1350, width: 200, height: 40 };
    let heading = |name: &str| Element { role: Role::Text, heading: 2, name: name.into(), area, ..Default::default() };
    let speed = |key, name: &str| Element {
        key,
        role: Role::Radio,
        name: name.into(),
        enabled: true,
        area,
        ..Default::default()
    };
    let new = [heading("Ethernet. Elige una velocidad"), speed(20, "2,5 Gb"), speed(21, "10 Gb")];
    items.splice(6..6, new);
}

#[tokio::test(start_paused = true)]
async fn says_what_is_left_to_choose() {
    let t = Trial::new(ComputerMode::Live, true, SHOP);
    let page = t.step(json!({"action":"look"})).await.unwrap();
    assert!(page.contains("«Añadir a la bolsa» está desactivado") && page.contains("[2] 16 GB"), "{page}");
    t.change(late_question);
    let now = t.step(json!({"action":"click","element":3})).await.unwrap();
    let left = now.split("Aún no se ha elegido").nth(1).unwrap();
    assert!(left.contains("Ethernet") && left.contains("2,5 Gb") && !left.contains("16 GB"), "{now}");
    // Solo lo que cambia, sin repetir la página.
    assert!(now.contains("(elegido)") && !now.contains("Código postal"), "{now}");
    let off = t.step(json!({"action":"click","element":6})).await.unwrap_err();
    assert!(off.to_string().contains("Ethernet"), "{off}");
    assert!(t.step(json!({"action":"scroll","direction":"down"})).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn does_not_open_and_close_the_same_thing() {
    let t = Trial::new(ComputerMode::Live, false, SHOP);
    t.change(|items| {
        items[4] = Element { open: Some(false), name: "Tipos de envío para 28005".into(), ..items[4].clone() };
        items[5] = Element { open: Some(false), name: "Envío a otra persona".into(), ..items[5].clone() };
    });
    t.step(json!({"action":"look"})).await.unwrap();
    // Desplegar no pide permiso.
    t.step(json!({"action":"click","element":5})).await.unwrap();
    t.step(json!({"action":"click","element":4})).await.unwrap();
    assert!(t.judge.asked.lock().unwrap().is_empty());
    // «Enviar» sí, aunque la página diga que se despliega.
    t.change(|items| items[5].name = "Enviar mensaje".into());
    t.step(json!({"action":"look"})).await.unwrap();
    assert!(t.step(json!({"action":"click","element":5})).await.is_err());
    assert_eq!(t.judge.asked.lock().unwrap().len(), 1);
    t.change(|items| items[4].open = Some(true));
    t.step(json!({"action":"find","text":"envío"})).await.unwrap();
    let again = t.step(json!({"action":"click","element":4})).await.unwrap_err();
    assert!(again.to_string().contains("ya está abierto"), "{again}");
    assert_eq!(t.log().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_no_is_remembered() {
    let t = Trial::new(ComputerMode::Live, false, SHOP);
    t.change(|items| items[4].name = "Enviar".into());
    t.step(json!({"action":"look"})).await.unwrap();
    assert!(t.step(json!({"action":"click","element":4})).await.is_err());
    let again = t.step(json!({"action":"click","element":4})).await.unwrap_err();
    assert!(again.to_string().contains("ya ha dicho que no"), "{again}");
    assert_eq!(t.judge.asked.lock().unwrap().len(), 1);
}

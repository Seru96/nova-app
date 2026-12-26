use super::*;
use elements::{Element, ElementSource, Grant, AGAIN};
use serde_json::Value;

pub struct Request {
    pub action: Action,
    pub number: Option<usize>,
    pub(super) field: Option<(i32, i32)>,
    pub vision: bool,
    pub window: usize,
    /// Con «look», la aplicación que tiene que quedar delante.
    pub app: Option<String>,
}
impl Request {
    pub fn parse(args: &Value, vision: bool, window: usize) -> Result<Self> {
        let mut args = args.clone();
        let kind = args["action"].as_str().unwrap_or_default();
        let args_app = args["app"].as_str().filter(|app| kind == "look" && !app.trim().is_empty()).map(str::to_string);
        let mut field = None;
        let number = if let Some(n) = args.get("element") {
            if !matches!(kind, "click" | "double_click" | "right_click" | "scroll" | "type_text")
                || args.get("x").is_some()
                || args.get("y").is_some()
            {
                bail!("Usa «element» en lugar de las coordenadas.")
            }
            // Los modelos pequeños escriben 12, "12" o "[12]".
            let written = n.as_str().map_or_else(|| n.to_string(), str::to_string);
            let n = written
                .trim_matches(|c| matches!(c, '[' | ']' | ' '))
                .parse::<usize>()
                .ok()
                .filter(|v| *v > 0)
                .context("Número de elemento no válido.")?;
            // Con número manda el nombre real del control.
            if args.get("target").is_none() && kind != "scroll" {
                args["target"] = "".into();
            }
            args["x"] = 0.into();
            args["y"] = 0.into();
            Some(n)
        } else {
            if kind == "type_text" {
                let coord = |key: &str| {
                    args[key]
                        .as_i64()
                        .and_then(|n| i32::try_from(n).ok())
                        .context("Indica «element» o las dos coordenadas «x» e «y» del campo.")
                };
                field = Some((coord("x")?, coord("y")?));
            }
            if matches!(kind, "click" | "double_click" | "right_click" | "scroll")
                && (args.get("x").is_none() || args.get("y").is_none())
            {
                bail!("Indica «element» o las dos coordenadas «x» e «y».")
            }
            None
        };
        let action =
            serde_json::from_value(args).context("Acción de pantalla no válida. Comprueba también «target».")?;
        let app = args_app.map(|app| crate::launcher::app_name(&app)).transpose()?;
        Ok(Self { action, number, field, vision, window, app })
    }
}

/// Intro y espacio pulsan el control que tiene el foco.
fn presses(action: &Action) -> bool {
    matches!(action, Action::KeyCombo { keys, .. }
        if matches!(safety::normalize_keys(keys).split('+').next_back(), Some("enter" | "space")))
}

pub(super) fn judge(action: &Action, actual: Option<&Element>) -> Verdict {
    let original = safety::judge(action);
    let Some(e) = actual else { return original };
    if e.own {
        return Verdict::Deny("Nova no puede actuar sobre su propia ventana");
    }
    if e.role == elements::Role::Radio && matches!(action, Action::Click { .. }) {
        // Marcar una opción no compromete a nada, aunque su texto hable de pagos.
        return Verdict::Allow;
    }
    let name = &e.name;
    let actual = match action {
        Action::TypeText { text, .. } => {
            if e.password {
                return Verdict::Deny("Nova no escribe contraseñas");
            }
            let v = safety::judge(&Action::TypeText { text: text.clone(), target: name.clone() });
            if v == Verdict::Allow {
                safety::judge_target(name)
            } else {
                v
            }
        }
        Action::Click { .. } | Action::DoubleClick { .. } | Action::RightClick { .. } | Action::Drag { .. } => {
            safety::judge_target(name)
        }
        Action::KeyCombo { .. } if presses(action) => safety::judge_target(name),
        _ => Verdict::Allow,
    };
    match (&original, &actual) {
        (Verdict::Deny(_), _) | (_, Verdict::Allow) => original,
        _ => actual,
    }
}

fn check(source: &dyn ElementSource, point: Option<(i32, i32)>, action: &Action) -> Result<Option<Element>> {
    let e = if let Some((x, y)) = point { source.at(x, y)? } else { source.focused()? };
    if matches!(action, Action::TypeText { .. }) && source.secure() {
        bail!("Está activa la entrada segura. Escribe tú.")
    }
    if let Verdict::Deny(reason) = judge(action, e.as_ref()) {
        bail!("{reason}.")
    }
    Ok(e)
}

impl ComputerControl {
    pub(super) async fn list(&self, area: Area, hide: bool) -> Result<elements::Elements> {
        let source = self.source.clone();
        tokio::task::spawn_blocking(move || Ok(source.list(hide)?.visible(area))).await?
    }

    pub(super) async fn resolve(&self, s: &Session, n: usize, area: Area, hide: bool) -> Result<Element> {
        let index = n.checked_sub(s.base).filter(|i| *i < s.count).context(AGAIN)?;
        let current = self.list(area, hide).await?;
        s.last.resolve(index, &current)
    }

    pub(super) async fn guarded(
        &self,
        s: &mut Session,
        action: &Action,
        selected: Option<&Element>,
        field: Option<(i32, i32)>,
        settings: &ComputerSettings,
        supervisor: &dyn Supervisor,
    ) -> Result<()> {
        let area = s.area.context(AGAIN)?;
        let point = selected
            .map(|e| e.center())
            .or_else(|| field.or_else(|| action.point()).map(|(x, y)| area.to_screen(x, y)));
        let src = &*self.source;
        let id = src.foreground()?;
        let actual = check(src, point, action)?;
        if field.is_some() && actual.as_ref().is_some_and(|e| !e.enabled || !e.role.writable()) {
            bail!("Ahí no hay un campo de texto. Vuelve a mirar con «look».");
        }
        if let Some(selected) = selected {
            let e = actual.as_ref().context(AGAIN)?;
            if e.name != selected.name
                || e.role != selected.role
                || !e.enabled
                || e.password
                || s.last.id != id
                || !e.area.contains(selected.center().0, selected.center().1)
            {
                bail!(AGAIN)
            }
        }
        let end = if let Action::Drag { to_x, to_y, .. } = action { Some(area.to_screen(*to_x, *to_y)) } else { None };
        let destination = if end.is_some() { check(src, end, action)? } else { None };
        if let (None, Some((x, y)), Action::TypeText { .. }) = (&actual, point, action) {
            // Ahora no se deja leer, pero en la última lista era una contraseña.
            if s.last.id == id && s.last.items.iter().any(|e| e.password && e.area.contains(x, y)) {
                bail!("Nova no escribe contraseñas.")
            }
        }
        let mut decision = judge(action, actual.as_ref());
        // Con visión decide lo que se ve en la captura. Sin ella nadie ha visto qué hay ahí.
        if !s.vision && (actual.is_none() || (end.is_some() && destination.is_none())) {
            match action {
                Action::Move { .. } | Action::Scroll { .. } => {}
                Action::KeyCombo { .. } if !presses(action) => {}
                Action::KeyCombo { .. } if decision == Verdict::Allow => {
                    decision = Verdict::Confirm("No puedo leer qué control se pulsaría")
                }
                Action::KeyCombo { .. } => {}
                _ => bail!("No puedo leer qué hay ahí. Vuelve a mirar con «look»."),
            }
        }
        if let Verdict::Confirm(reason) = judge(action, destination.as_ref()) {
            decision = Verdict::Confirm(reason)
        }
        let commits = presses(action) || matches!(action, Action::Click { .. } | Action::DoubleClick { .. });
        if let (Verdict::Allow, true, Some(reason)) =
            (&decision, commits, s.page.as_ref().and_then(|page| page.caution()))
        {
            decision = Verdict::Confirm(reason);
        }
        if let Verdict::Confirm(reason) = decision {
            if !Grant::take(&mut s.grant, action, id, actual.as_ref(), destination.as_ref()) {
                let mut detail = action.describe();
                for e in actual.iter().chain(destination.iter()) {
                    if !e.name.is_empty() {
                        detail.push_str(&format!(". Control real «{}»", e.name))
                    }
                }
                supervisor.approve(&format!("{detail}. {reason}."), &detail).await?;
                s.grant = actual
                    .clone()
                    .filter(|_| end.is_none() || destination.is_some())
                    .map(|e| Grant::new(action, id, e, destination.clone()));
                (self.hide)()?;
                if !src.restore(id)?
                    || check(src, point, action)? != actual
                    || (end.is_some() && check(src, end, action)? != destination)
                {
                    bail!(AGAIN)
                }
                s.grant = None;
            }
        }
        if matches!(action, Action::KeyCombo { .. }) && check(src, None, action)? != actual {
            bail!(AGAIN)
        }
        if src.foreground()? != id || s.run.is_cancelled() {
            bail!(AGAIN)
        }
        let linger = if settings.overlay { self.show_press(s, action) } else { Duration::ZERO };
        if matches!(action, Action::TypeText { .. }) {
            if let Some(p) = point {
                self.click(p, MouseButton::Left, 1, actual.clone(), id).await?;
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
        self.act(area, action, point, actual, id).await?;
        tokio::time::sleep(linger).await;
        Ok(())
    }
}

impl Element {
    pub(super) fn center(&self) -> (i32, i32) {
        (self.area.x + (self.area.width / 2) as i32, self.area.y + (self.area.height / 2) as i32)
    }
    pub(super) fn grid(&self, a: Area) -> (i32, i32) {
        let (x, y) = self.center();
        (
            ((x - a.x) as f64 * 1000. / a.width as f64).round() as i32,
            ((y - a.y) as f64 * 1000. / a.height as f64).round() as i32,
        )
    }
}

pub(super) fn typing(
    src: &dyn ElementSource,
    id: (u32, usize),
    expected: Option<&Element>,
    point: Option<(i32, i32)>,
    action: &Action,
) -> Result<()> {
    let focus = check(src, None, action)?;
    if src.foreground()? != id {
        bail!(AGAIN)
    }
    if let (Some(e), Some(current)) = (expected, &focus) {
        // Al pulsar en un documento se toca un párrafo, pero el foco es del documento entero.
        let around = point.is_some_and(|(x, y)| current.area.contains(x, y));
        if !around && (e.role != current.role || e.name != current.name || e.area != current.area) {
            bail!(AGAIN)
        }
    }
    Ok(())
}

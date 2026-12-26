//! Usar un control que se ha leído, y no un punto de la pantalla: se busca
//! dónde está ahora, se desplaza la página hasta él y el ratón va a pulsarlo.

use super::*;
use elements::{Element, ElementSource, Role, AGAIN};

/// Lo que tarda una página en acabar de desplazarse.
const SCROLL_STEP: Duration = Duration::from_millis(120);
const SCROLL_STEPS: u32 = 12;

fn same(a: &Element, b: &Element) -> bool {
    a.key == b.key && a.role == b.role && a.name == b.name && a.password == b.password
}

/// El mismo elemento, tal y como está ahora, si sigue siendo lo que se leyó.
fn fresh(source: &dyn ElementSource, known: &Element) -> Result<Element> {
    source.refresh(known)?.filter(|now| same(now, known)).context(AGAIN)
}

/// Lo trae a la vista y espera a que la página se pare.
fn bring(source: &dyn ElementSource, known: &Element) -> Result<Element> {
    source.reveal(known)?;
    let mut last = fresh(source, known)?;
    for _ in 0..SCROLL_STEPS {
        std::thread::sleep(SCROLL_STEP);
        let now = fresh(source, known)?;
        let still = now.area == last.area;
        last = now;
        if still {
            break;
        }
    }
    Ok(last)
}

/// Un punto donde un clic le llega de verdad, y lo que se lee en él. Una
/// cabecera fija o un enlace de dos líneas pueden dejar fuera el centro.
fn spot(source: &dyn ElementSource, e: &Element, screen: Area) -> Result<Option<((i32, i32), Element)>> {
    let Some(seen) = elements::intersection(e.area, screen) else { return Ok(None) };
    if seen.width < 4 || seen.height < 4 {
        return Ok(None);
    }
    let at = |x: u32, y: u32| (seen.x + (seen.width * x / 100) as i32, seen.y + (seen.height * y / 100) as i32);
    for (x, y) in [at(50, 50), at(20, 50), at(50, 80), at(12, 20), at(80, 25)] {
        if let Some(found) = source.at(x, y)? {
            if found.own {
                bail!(elements::OWN);
            }
            if found.key == e.key {
                return Ok(Some(((x, y), found)));
            }
        }
    }
    Ok(None)
}

/// Las reglas de siempre, más lo que se sabe por ser una web.
fn judge(action: &Action, e: &Element, caution: Option<&'static str>) -> Verdict {
    let verdict = guard::judge(action, Some(e));
    // Desplegar «Envío a 28005» solo enseña lo que hay dentro. «Enviar» pregunta siempre:
    // que se despliegue lo dice la página.
    let verdict = match verdict {
        Verdict::Confirm(safety::SENDS) if e.open == Some(false) && safety::is_delivery(&e.name) && matches!(action, Action::Click { .. }) => Verdict::Allow,
        verdict => verdict,
    };
    if !matches!(verdict, Verdict::Allow) || !matches!(action, Action::Click { .. } | Action::DoubleClick { .. }) {
        return verdict;
    }
    match (e.role, caution) {
        // Muchas webs hacen sus botones con enlaces.
        (Role::Button | Role::Link | Role::Other, Some(reason)) => Verdict::Confirm(reason),
        (Role::Button | Role::Other, None) if e.name.is_empty() => Verdict::Confirm("Ese botón no dice para qué sirve"),
        _ => Verdict::Allow,
    }
}

/// Por qué volver a pulsar esto no llevaría a ninguna parte.
fn repeats(used: &[(u64, u64)], e: &Element, state: u64, idle: Option<u64>) -> Option<&'static str> {
    let times = used.iter().filter(|(key, _)| *key == e.key).count();
    let alike = used.iter().filter(|(key, then)| *key == e.key && *then == state).count();
    if times > 0 && e.open == Some(true) {
        return Some("ya está abierto y lo de dentro está en la página; pulsarlo lo cerraría.");
    }
    // Si el primer clic no hizo nada, el segundo lo acciona el sistema.
    if alike > usize::from(idle == Some(e.key)) {
        return Some("ya lo has pulsado con la página igual que ahora y volvería a pasar lo mismo.");
    }
    // «+» o «Siguiente» sí se pulsan muchas veces.
    (times > 2 && !matches!(e.role, Role::Radio | Role::Check) && !safety::advances(&e.name))
        .then_some("ya lo has pulsado varias veces sin avanzar.")
}

impl ComputerControl {
    async fn reading<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn ElementSource) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let source = Arc::clone(&self.source);
        tokio::task::spawn_blocking(move || work(&*source)).await.context("la lectura ha fallado")?
    }

    /// Actúa sobre el elemento `n` de la página. Devuelve la acción con su sitio.
    pub(super) async fn use_control(
        &self,
        s: &mut Session,
        n: usize,
        action: &Action,
        settings: &ComputerSettings,
        supervisor: &dyn Supervisor,
    ) -> Result<Action> {
        let page = s.page.as_ref().context(AGAIN)?;
        let (id, caution, idle) = (page.id, page.caution(), page.idle);
        let known = page
            .control(n)
            .with_context(|| format!("No hay ningún [{n}] en la página. Usa un número de la última lista."))?
            .clone();
        let area = s.area.context(AGAIN)?;
        // Lo que se enseña y lo que se pregunta es el nombre de verdad.
        let mut action = action.clone();
        let label = format!("{} «{}»", known.role.name(), known.name.chars().take(160).collect::<String>());
        match &mut action {
            Action::Click { target, .. }
            | Action::DoubleClick { target, .. }
            | Action::RightClick { target, .. }
            | Action::TypeText { target, .. } => *target = label.clone(),
            _ => {}
        }
        let now = known.clone();
        let e = self.reading(move |source| fresh(source, &now)).await?;
        if !e.enabled {
            let missing = page.missing().map(|missing| format!(" {missing}")).unwrap_or_default();
            bail!("[{n}] {label} está desactivado. Suele faltar elegir algo antes.{missing}");
        }
        if matches!(action, Action::TypeText { .. }) && !e.role.writable() {
            bail!("[{n}] {label} no es un campo de texto.");
        }
        let state = page.state();
        if matches!(action, Action::Click { .. } | Action::DoubleClick { .. }) {
            if s.refused.contains(&known.key) {
                bail!("El usuario ya ha dicho que no a [{n}] {label}. No insistas: sigue con otra cosa o termina.");
            }
            let missing = page.missing().map(|missing| format!(" {missing}")).unwrap_or_default();
            if let Some(reason) = repeats(&s.used_before, &e, state, idle) {
                bail!("No he pulsado [{n}] {label}: {reason} Elige otra cosa o termina.{missing}");
            }
        }
        let verdict = judge(&action, &e, caution);
        if let Verdict::Deny(reason) = verdict {
            bail!("{reason}.");
        }
        let now = known.clone();
        let e = self.reading(move |source| bring(source, &now)).await?;
        let place = |action: &mut Action, e: &Element| {
            let (to_x, to_y) = e.grid(area);
            match action {
                Action::Click { x, y, .. }
                | Action::DoubleClick { x, y, .. }
                | Action::RightClick { x, y, .. }
                | Action::Scroll { x, y, .. } => (*x, *y) = (to_x, to_y),
                _ => {}
            }
        };
        place(&mut action, &e);
        let (x, y) = e.grid(area);
        let cue = Action::Click { x, y, target: label.clone() };
        let travel = if matches!(action, Action::TypeText { .. }) { &cue } else { &action };
        tokio::time::sleep(self.point_at(s, area, travel, settings)).await;
        if settings.mode != ComputerMode::Live {
            return Ok(action);
        }
        self.check_user_is_away(s, supervisor).await?;
        if let Verdict::Confirm(reason) = verdict {
            let detail = action.describe();
            if let Err(error) = supervisor.approve(&format!("{detail}. {reason}."), &detail).await {
                s.refused.insert(known.key);
                return Err(error);
            }
            // Mientras contestaba, la página o la ventana pueden haber cambiado.
            (self.hide)()?;
            let now = known.clone();
            self.reading(move |source| if source.restore(id)? { bring(source, &now) } else { bail!(AGAIN) }).await?;
        }
        if s.run.is_cancelled() {
            bail!(crate::model_engine::CANCELLED);
        }
        let linger = if settings.overlay { self.show_press(s, &action) } else { Duration::ZERO };
        let (button, times) = match action {
            Action::RightClick { .. } => (MouseButton::Right, 1),
            Action::DoubleClick { .. } => (MouseButton::Left, 2),
            _ => (MouseButton::Left, 1),
        };
        let wanted = known.clone();
        let found = self
            .reading(move |source| {
                let e = fresh(source, &wanted)?;
                if source.foreground()? != id {
                    bail!(AGAIN);
                }
                Ok((spot(source, &e, area)?, e))
            })
            .await?;
        // Si el clic anterior en el mismo sitio no hizo nada, esta vez lo acciona el sistema.
        let found = match found {
            (Some(_), e) if idle == Some(known.key) && matches!(action, Action::Click { .. }) => (None, e),
            found => found,
        };
        match (found, &action) {
            ((None, _), Action::Scroll { .. }) => bail!(AGAIN),
            ((Some((point, seen)), _), Action::Scroll { .. }) => {
                self.act(area, &action, Some(point), Some(seen), id).await?;
            }
            ((Some((point, seen)), _), _) => self.click(point, button, times, Some(seen), id).await?,
            // Muchas webs pintan encima otra cosa: el ratón va igual, y lo acciona el sistema.
            ((None, e), Action::Click { .. } | Action::TypeText { .. }) => {
                let (x, y) = e.center();
                if area.contains(x, y) {
                    self.blocking(move |input| input.move_to(x, y)).await?;
                }
                self.reading(move |source| source.press(&e)).await?;
            }
            _ => bail!("No llego a ese sitio con el ratón. Usa click."),
        }
        if matches!(action, Action::TypeText { .. }) {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let wanted = known.clone();
            let focus = self
                .reading(move |source| {
                    let e = fresh(source, &wanted)?;
                    // Lo que se escriba debe ir a ese campo y a ningún otro.
                    if source.focused()?.is_none_or(|focus| focus.key != e.key) {
                        source.press(&e)?;
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    source.focused()?.filter(|focus| focus.key == e.key).context(
                        "El campo no ha cogido el cursor, así que no he escrito nada. Vuelve a mirar con «look».",
                    )
                })
                .await?;
            // Lo que hubiera se sustituye: un buscador puede traer la búsqueda anterior.
            if focus.value.as_deref().is_some_and(|value| !value.is_empty() && value.chars().count() < 200) {
                let keys = if cfg!(target_os = "macos") { "meta+a" } else { "ctrl+a" };
                self.blocking(move |input| input.key_combo(keys)).await?;
            }
            self.act(area, &action, None, Some(focus), id).await?;
        }
        tokio::time::sleep(linger).await;
        s.used = Some(known.key);
        if matches!(action, Action::Click { .. }) {
            s.used_before.push((known.key, state));
        }
        s.mouse = Some(self.blocking(|input| input.position()).await?);
        Ok(action)
    }
}

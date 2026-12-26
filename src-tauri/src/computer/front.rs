//! Qué aplicación está delante. Nova trae la que necesita, la recupera si otra la
//! tapa y la abre si hace falta, para que el usuario no tenga que prepararla.

use super::*;
use elements::App;

type WindowId = (u32, usize);

const POLL: Duration = Duration::from_millis(50);
/// Restaurar una ventana o cambiar de escritorio lleva su animación.
const RAISE_POLLS: u32 = 30;
const LAUNCH_WAIT: Duration = Duration::from_secs(12);
/// Las que se listan al modelo.
const LISTED: usize = 12;

/// Lo que se está usando, para volver a ello si otra ventana lo tapa.
#[derive(Clone)]
pub(super) struct Working {
    id: WindowId,
    app: String,
}

/// La aplicación a la que se refiere `wanted`: por su nombre, o por parte de él
/// («Chrome» es «Google Chrome»). De varias, la que esté más adelante.
fn find<'a>(apps: &'a [App], wanted: &str) -> Option<&'a App> {
    let names = [safety::fold(wanted), safety::fold(crate::launcher::mac_name(wanted))];
    let matches = |test: &dyn Fn(&str, &str) -> bool| {
        apps.iter().find(|app| {
            [&app.name, &app.alias].iter().any(|own| {
                let own = safety::fold(own);
                names.iter().any(|name| !name.is_empty() && test(&own, name))
            })
        })
    };
    matches(&|own, name| own == name).or_else(|| matches(&|own, name| has_words(own, name)))
}

/// `words` aparece en `text` como palabras enteras.
fn has_words(text: &str, words: &str) -> bool {
    text.match_indices(words).any(|(start, found)| {
        let before = text[..start].chars().next_back();
        let after = text[start + found.len()..].chars().next();
        ![before, after].into_iter().flatten().any(char::is_alphanumeric)
    })
}

/// La aplicación abierta que nombra el encargo. «Notas» puede ser también una palabra
/// corriente, así que cuentan las mayúsculas salvo en los navegadores.
fn named_in<'a>(apps: &'a [App], task: &str) -> Option<&'a App> {
    const BROWSERS: [&str; 3] = ["safari", "chrome", "firefox"];
    let lower = task.to_lowercase();
    if let Some(name) = BROWSERS.iter().find(|name| has_words(&lower, name)) {
        return find(apps, name);
    }
    apps.iter().find(|app| app.name.chars().any(char::is_uppercase) && has_words(task, &app.name))
}

impl ComputerControl {
    async fn on_source<T: Send + 'static>(
        &self,
        work: impl FnOnce(&dyn elements::ElementSource) -> T + Send + 'static,
    ) -> Result<T> {
        let source = Arc::clone(&self.source);
        tokio::task::spawn_blocking(move || work(&*source)).await.context("la lectura ha fallado")
    }

    async fn front(&self) -> Option<WindowId> {
        self.on_source(|source| source.foreground().ok()).await.ok().flatten()
    }

    async fn apps(&self) -> Vec<App> {
        self.on_source(|source| source.apps()).await.unwrap_or_default()
    }

    /// Pone delante una ventana, o cualquiera de su aplicación si esa ya no está.
    async fn raise(&self, id: WindowId) -> bool {
        let asked = self.on_source(move |source| source.activate(id)).await;
        if !matches!(asked, Ok(Ok(()))) {
            return false;
        }
        for _ in 0..RAISE_POLLS {
            if self.front().await.is_some_and(|front| front.0 == id.0) {
                return true;
            }
            tokio::time::sleep(POLL).await;
        }
        false
    }

    async fn raise_named(&self, wanted: &str) -> bool {
        let apps = self.apps().await;
        let Some(app) = find(&apps, wanted) else { return false };
        self.front().await.is_some_and(|front| front.0 == app.id.0) || self.raise(app.id).await
    }

    /// Al apartarse Nova puede no quedar nada delante: en el Mac sigue siendo la
    /// aplicación activa aunque no tenga ventana. Pasa a la que había detrás.
    pub(super) async fn raise_behind(&self) {
        if self.front().await.is_none() {
            if let Some(app) = self.apps().await.into_iter().find(|app| app.shown) {
                self.raise(app.id).await;
            }
        }
    }

    /// Deja delante la aplicación con la que hay que trabajar, antes de mirar o de actuar.
    /// Devuelve lo que el modelo debe saber.
    pub(super) async fn face(&self, s: &mut Session, request: &Request, supervisor: &dyn Supervisor) -> Result<String> {
        let first = !std::mem::replace(&mut s.faced, true);
        if let Some(wanted) = &request.app {
            return self.go_to(s, wanted, supervisor).await;
        }
        let looks = matches!(request.action, Action::Look { .. });
        if first && looks && !self.visibility.chosen.load(Ordering::SeqCst) {
            let apps = self.apps().await;
            if let Some(app) = supervisor.task().and_then(|task| named_in(&apps, task)) {
                self.raise_named(&app.name).await;
            }
        }
        if let Some(working) = s.working.clone() {
            let front = self.front().await;
            if front.is_none_or(|front| front.0 != working.id.0) {
                // Si ha sido el usuario, manda él.
                self.check_user_is_away(s, supervisor).await?;
                if !self.raise(working.id).await {
                    s.working = None;
                    bail!("«{}» ya no está delante y no puedo volver a ella. Vuelve a mirar con «look».", working.app);
                }
                return Ok(format!("Otra ventana tapaba «{}» y la he vuelto a poner delante.\n", working.app));
            }
            return Ok(String::new());
        }
        self.raise_behind().await;
        if !first || !looks {
            return Ok(String::new());
        }
        let list = self.open_apps().await;
        if self.front().await.is_none() && !s.vision {
            bail!("No hay ninguna ventana delante.{list} Usa look con «app» para poner delante la que necesites.");
        }
        if list.is_empty() {
            return Ok(list);
        }
        Ok(format!("{} Si necesitas otra, usa look con «app».\n", list.trim_start()))
    }

    async fn go_to(&self, s: &mut Session, wanted: &str, supervisor: &dyn Supervisor) -> Result<String> {
        if safety::fold(wanted) == "nova" {
            bail!(elements::OWN);
        }
        if capture::is_password_manager(wanted) {
            bail!("«{wanted}» guarda contraseñas y Nova no la usa.");
        }
        self.check_user_is_away(s, supervisor).await?;
        s.working = None;
        s.seen = None;
        if self.raise_named(wanted).await {
            return Ok(String::new());
        }
        // Cerrada, o abierta sin ninguna ventana.
        if let Err(error) = supervisor.launch(wanted).await {
            bail!("{error}{}", self.open_apps().await);
        }
        let start = tokio::time::Instant::now();
        while start.elapsed() < LAUNCH_WAIT {
            if self.raise_named(wanted).await {
                return Ok(format!("He abierto «{wanted}».\n"));
            }
            tokio::time::sleep(POLL * 6).await;
        }
        bail!("He abierto «{wanted}», pero su ventana no aparece. Espera un poco y mira otra vez.")
    }

    async fn open_apps(&self) -> String {
        let names: Vec<String> = self
            .apps()
            .await
            .into_iter()
            .take(LISTED)
            .map(|app| app.name.chars().filter(|c| !c.is_control()).take(40).collect())
            .collect();
        if names.is_empty() {
            String::new()
        } else {
            format!(" Aplicaciones abiertas: {}.", names.join(", "))
        }
    }

    /// Apunta con qué se trabaja ahora. Un clic puede haber llevado a otra aplicación.
    pub(super) async fn note_front(&self, s: &mut Session) -> String {
        let Some(id) = self.front().await else { return String::new() };
        let before = s.working.take();
        if let Some(before) = before.as_ref().filter(|before| before.id.0 == id.0) {
            s.working = Some(Working { id, app: before.app.clone() });
            return String::new();
        }
        let app = self.apps().await.into_iter().find(|app| app.id.0 == id.0).map(|app| app.name).unwrap_or_default();
        let news = match before {
            Some(before) if !before.app.is_empty() => {
                format!("Ahora está delante «{app}». Para volver, usa look con «app»: «{}».\n", before.app)
            }
            _ => String::new(),
        };
        s.working = Some(Working { id, app });
        news
    }

    /// El encargo ha abierto otra cosa: lo de antes ya no es lo que hay que tener delante.
    pub(crate) async fn opened(&self, run_id: &str, app: Option<&str>) {
        if let Some(session) = self.session.lock().await.as_mut().filter(|session| session.run_id == run_id) {
            session.working = None;
            session.faced = true;
        }
        if self.apps().await.is_empty() {
            return;
        }
        // Sin esto, el siguiente vistazo podría llegar antes que la ventana.
        let start = tokio::time::Instant::now();
        while start.elapsed() < LAUNCH_WAIT / 2 {
            let ready = match app {
                Some(app) => self.raise_named(app).await,
                None => self.front().await.is_some(),
            };
            if ready {
                return;
            }
            tokio::time::sleep(POLL * 6).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, alias: &str) -> App {
        App { id: (1, 0), name: name.into(), alias: alias.into(), shown: true }
    }

    #[test]
    fn apps_are_found_by_the_name_people_use() {
        let apps = [app("Google Chrome Canary", ""), app("Google Chrome", ""), app("Notas", "Notes"), app("Safari", "")];
        let name = |wanted| find(&apps, wanted).map(|app| app.name.as_str());
        assert_eq!(name("safari"), Some("Safari"));
        assert_eq!(name("Chrome"), Some("Google Chrome"));
        assert_eq!(name("notes"), Some("Notas"));
        assert_eq!(name("Not"), None);
        assert_eq!(name("Mail"), None);
    }

    #[test]
    fn a_task_names_an_app_or_uses_a_common_word() {
        let apps = [app("Notas", "Notes"), app("Safari", "")];
        let name = |task| named_in(&apps, task).map(|app| app.name.as_str());
        assert_eq!(name("configura en safari un Mac mini"), Some("Safari"));
        assert_eq!(name("Escribe en Notas la lista"), Some("Notas"));
        assert_eq!(name("toma notas de esta página"), None);
        assert_eq!(name("Usa Firefox"), None);
        assert_eq!(name("un safarista"), None);
    }
}

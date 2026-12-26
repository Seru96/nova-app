use super::*;

type WindowId = (u32, usize);

#[derive(Default)]
pub(super) struct Visibility {
    pub app: Option<tauri::AppHandle>,
    tray: Mutex<Option<(std::time::Instant, WindowId)>>,
    /// Se ha escondido sola porque tapaba lo que tenía que usar.
    aside: AtomicBool,
    previous: Mutex<Option<(std::time::Instant, WindowId)>>,
    /// El usuario ha llamado a Nova desde otra ventana: esa es la que quiere enseñarle.
    pub chosen: AtomicBool,
}

impl ComputerControl {
    pub(crate) fn tray_pressed(&self) {
        *self.visibility.tray.lock().unwrap() = self.source.foreground().ok().map(|id| (std::time::Instant::now(), id));
    }

    pub(crate) fn remember_window(&self, tray: bool) {
        let saved = self.visibility.tray.lock().unwrap().take();
        let id = saved
            .filter(|(at, _)| tray && at.elapsed() < Duration::from_secs(30))
            .map(|(_, id)| id)
            .or_else(|| self.source.foreground().ok());
        *self.visibility.previous.lock().unwrap() = id.map(|id| (std::time::Instant::now(), id));
    }

    pub(crate) fn show_main(&self) {
        if let Some(app) = &self.visibility.app {
            crate::desktop::show_window(app);
        }
    }

    pub(crate) fn is_aside(&self) -> bool {
        self.visibility.aside.load(Ordering::SeqCst)
    }

    /// Si la ventana de Nova está delante, se aparta. Sin esto, quien le pide algo
    /// desde el chat sin pulsar «Usar la pantalla» solo vería fallos.
    pub(super) async fn step_aside(&self) -> Result<()> {
        let source = self.source.clone();
        let covered = move || source.foreground().is_err_and(|error| error.to_string() == elements::OWN);
        if !tokio::task::spawn_blocking(covered).await? {
            return Ok(());
        }
        self.visibility.aside.store(true, Ordering::SeqCst);
        (self.hide)()?;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if self.source.foreground().is_ok() {
                return Ok(());
            }
        }
        self.raise_behind().await;
        Ok(())
    }

    /// Vuelve a enseñar la ventana si se había apartado.
    pub(super) fn come_back(&self) {
        if self.visibility.aside.swap(false, Ordering::SeqCst) {
            self.show_main();
        }
    }

    pub(crate) fn begin_screen(&self) -> Result<()> {
        let previous = self
            .visibility
            .previous
            .lock()
            .unwrap()
            .take()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(120))
            .map(|(_, id)| id);
        self.visibility.chosen.store(previous.is_some(), Ordering::SeqCst);
        self.resume_screen(previous)
    }

    pub(crate) fn before_question(&self) -> Option<WindowId> {
        let previous = self.source.foreground().ok();
        self.show_main();
        previous
    }

    pub(crate) fn resume_screen(&self, previous: Option<WindowId>) -> Result<()> {
        (self.hide)()?;
        if let Some(id) = previous {
            if id.0 == std::process::id() || !self.source.restore(id)? {
                bail!("No he podido volver a la ventana anterior. Vuelve a abrirla e inténtalo de nuevo.");
            }
        } else {
            for _ in 0..10 {
                if self.source.foreground().is_ok_and(|id| id.0 != std::process::id()) {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            // Al mirar o al actuar se trae la aplicación que haga falta.
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computer::testing::{control, FakeDesktop};

    #[test]
    fn simulated_return_never_targets_nova() {
        let c = control(&Arc::new(FakeDesktop::default()));
        c.tray_pressed();
        c.remember_window(true);
        c.begin_screen().unwrap();
        assert!(c.resume_screen(Some((std::process::id(), 1))).is_err());
        assert!(c.resume_screen(Some((42, 1))).is_err());
        c.resume_screen(c.before_question()).unwrap();
    }
}

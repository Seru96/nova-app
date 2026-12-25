use super::*;

type WindowId = (u32, usize);

#[derive(Default)]
pub(super) struct Visibility {
    pub app: Option<tauri::AppHandle>,
    tray: Mutex<Option<(std::time::Instant, WindowId)>>,
    previous: Mutex<Option<(std::time::Instant, WindowId)>>,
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

    pub(crate) fn begin_screen(&self) -> Result<()> {
        let previous = self
            .visibility
            .previous
            .lock()
            .unwrap()
            .take()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(120))
            .map(|(_, id)| id);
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
            bail!("No he podido comprobar qué ventana está delante.");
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

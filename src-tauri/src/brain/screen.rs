use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScreenRequest {
    Normal,
    Local,
    Remote,
}

impl ScreenRequest {
    pub fn remote(screen: bool) -> Self {
        if screen {
            Self::Remote
        } else {
            Self::Normal
        }
    }
}

impl Brain {
    pub(crate) fn screen_request(&self, id: &str) -> ScreenRequest {
        self.runs.lock().unwrap().get(id).map_or(ScreenRequest::Normal, |r| r.screen)
    }

    pub(crate) fn simulation(&self, id: &str) -> bool {
        self.runs.lock().unwrap().get(id).is_some_and(|run| run.simulation)
    }

    pub(super) fn check_screen(&self, request: ScreenRequest) -> Result<bool> {
        if request == ScreenRequest::Normal {
            return Ok(false);
        }
        let mode = self.settings().computer.mode;
        if mode == ComputerMode::Off {
            bail!("Activa el control de pantalla en Ajustes › Control de pantalla.");
        }
        if request == ScreenRequest::Local
            && self.runs.lock().unwrap().values().any(|r| r.screen == ScreenRequest::Local)
        {
            bail!("Espera a que termine el otro encargo de pantalla.");
        }
        Ok(mode == ComputerMode::DryRun)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::TestBrain;

    #[tokio::test]
    async fn chat_goes_straight_to_screen_agent() {
        for mode in [ComputerMode::DryRun, ComputerMode::Live] {
            let test = TestBrain::new(&[
                r#"{"thought":"","action":"computer","args":{"action":"look"}}"#,
                r#"{"thought":"","action":"finish","args":{"result":"Guardar"}}"#,
                r#"{"ok":true,"problem":""}"#,
            ]);
            test.desktop.controls.lock().unwrap().items.push(crate::computer::testing::button("Guardar"));
            test.brain.settings.write().unwrap().computer.mode = mode;
            let mut events = test.brain.subscribe();
            test.brain
                .submit(None, None, "¿Qué ves?", ChatMode::Chat, Default::default(), ScreenRequest::Local)
                .unwrap();
            testing::wait_for(&mut events, |e| matches!(e, ServerEvent::RunFinished { .. }).then_some(())).await;
            let requests = test.engine.requests.lock().unwrap();
            assert!(requests[0].system.contains("en la pantalla con computer"));
            assert!(requests[1].messages.iter().any(|m| m.text.contains("1 botón «Guardar»")));
            assert!(test.desktop.log.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn screen_respects_settings() {
        let test = TestBrain::new(&[]);
        for mode in [ComputerMode::Off, ComputerMode::DryRun, ComputerMode::Live] {
            test.brain.settings.write().unwrap().computer.mode = mode;
            assert_eq!(test.brain.engine_status().screen.unwrap().mode, mode);
            assert!(test.brain.check_screen(ScreenRequest::remote(false)).is_ok());
            for request in [ScreenRequest::Local, ScreenRequest::Remote] {
                assert_eq!(test.brain.check_screen(request).is_ok(), mode != ComputerMode::Off);
            }
        }
    }
}

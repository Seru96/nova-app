use super::*;
use crate::computer::ScreenModel;
use crate::engine::{CloudProvider, ModelEngine};

#[derive(Default)]
pub(super) struct Decisions {
    denied: Vec<CloudProvider>,
    accepted: Vec<CloudProvider>,
}

fn matches_server(settings: &crate::settings::Settings, provider: CloudProvider, base: &str) -> bool {
    provider != CloudProvider::Openai || settings.engine.openai_base_url.trim_end_matches('/') == base
}

fn grant(brain: &Brain, provider: CloudProvider, base: &str) -> Result<()> {
    let mut settings = brain.settings.write().unwrap();
    if !matches_server(&settings, provider, base) {
        bail!("Ha cambiado el servidor. Vuelve a pedir el control de pantalla.");
    }
    if !settings.computer.cloud_allowed.contains(&provider) {
        let mut updated = settings.clone();
        updated.computer.cloud_allowed.push(provider);
        updated.save(&brain.settings_path())?;
        *settings = updated;
        drop(settings);
        brain.config_changed();
    }
    Ok(())
}

impl Decisions {
    async fn allow(&mut self, ctx: &ToolContext<'_>, engine: &dyn ModelEngine) -> Result<bool> {
        if engine.is_local() {
            return Ok(true);
        }
        let (provider, base) = engine.screen_destination().context("No puedo comprobar el destino de la pantalla.")?;
        self.permission(ctx.brain, provider, base, |question| async move {
            ctx.intervene(
                InterventionKind::Approval,
                &question,
                Some("Incluye imágenes o textos visibles. Puedes retirar el permiso en Ajustes › Control de pantalla."),
                vec![],
            )
            .await
        })
        .await
    }

    async fn permission<F, A>(&mut self, brain: &Brain, provider: CloudProvider, base: &str, ask: F) -> Result<bool>
    where
        F: FnOnce(String) -> A,
        A: std::future::Future<Output = Result<Option<InterventionAnswer>>>,
    {
        let settings = brain.settings();
        if self.denied.contains(&provider) || !matches_server(&settings, provider, base) {
            return Ok(false);
        }
        if settings.computer.cloud_allowed.contains(&provider) {
            if !self.accepted.contains(&provider) {
                self.accepted.push(provider);
            }
            return Ok(true);
        }
        if self.accepted.contains(&provider) {
            return Ok(false);
        }
        let name = match provider {
            CloudProvider::Claude => "Claude".to_owned(),
            CloudProvider::Gemini => "Gemini".to_owned(),
            CloudProvider::Openai if base == "https://api.openai.com/v1" => "OpenAI".to_owned(),
            CloudProvider::Openai => {
                let origin = Url::parse(base)?.origin().ascii_serialization();
                format!("tu servidor compatible con OpenAI ({origin})")
            }
        };
        let question = format!("Para manejar la pantalla, Nova enviará lo que se ve en ella a {name}. ¿Lo permites?");
        let answer = ask(question).await?;
        if !matches!(answer, Some(InterventionAnswer::Approve)) {
            self.denied.push(provider);
            return Ok(false);
        }
        grant(brain, provider, base)?;
        self.accepted.push(provider);
        Ok(true)
    }
}

impl ToolContext<'_> {
    pub(super) async fn screen_model(&self) -> Result<&ScreenModel> {
        let mut decisions = self.toolbox.cloud.lock().await;
        if let Some(screen) = self.toolbox.screen.get() {
            if let Some(engine) = &screen.vision {
                if !decisions.allow(self, &**engine).await? {
                    bail!("Se ha retirado el permiso para enviar la pantalla.");
                }
            }
            return Ok(screen);
        }
        let chosen = self.brain.engine_for(self.conversation_id)?;
        if !decisions.allow(self, &*chosen).await? {
            bail!("No se permite enviar la pantalla a este modelo. Usa un modelo local.");
        }
        let other = if chosen.supports_vision() { None } else { self.brain.engines.vision().ok() };
        let allowed = match &other {
            Some(engine) => decisions.allow(self, &**engine).await?,
            None => false,
        };
        Ok(self.toolbox.screen.get_or_init(|| ScreenModel::choose(chosen, other, allowed)))
    }

    pub(crate) async fn check_screen_send(&self, engine: &dyn ModelEngine) -> Result<()> {
        if self.toolbox.screen.get().is_some()
            && !engine.is_local()
            && !self.toolbox.cloud.lock().await.allow(self, engine).await?
        {
            bail!("No se permite enviar la pantalla a este proveedor.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::TestBrain;

    #[tokio::test]
    async fn denial_expires_with_goal_and_revocation_stops_transmission() {
        let test = TestBrain::new(&[]);
        let brain = &test.brain;
        let provider = CloudProvider::Openai;
        let base = "https://api.openai.com/v1";
        async fn never(_: String) -> Result<Option<InterventionAnswer>> {
            panic!("no debía preguntar")
        }
        for answer in [None, Some(InterventionAnswer::Reject { reason: None })] {
            let mut goal = Decisions::default();
            assert!(!goal.permission(brain, provider, base, |_| async { Ok(answer) }).await.unwrap());
            assert!(!goal.permission(brain, provider, base, never).await.unwrap());
            assert!(brain.settings().computer.cloud_allowed.is_empty());
        }

        let mut goal = Decisions::default();
        assert!(goal
            .permission(brain, provider, base, |question| async move {
                assert!(question.contains("a OpenAI. ¿Lo permites?"));
                Ok(Some(InterventionAnswer::Approve))
            })
            .await
            .unwrap());
        let saved = crate::settings::Settings::load(&brain.settings_path()).unwrap();
        assert_eq!(saved.computer.cloud_allowed, [provider]);
        assert!(Decisions::default().permission(brain, provider, base, never).await.unwrap());
        let mut revoked = saved.clone();
        revoked.computer.cloud_allowed.clear();
        brain.save_settings(revoked).unwrap();
        brain.save_settings(saved).unwrap();
        assert!(!goal.permission(brain, provider, base, never).await.unwrap());
    }

    #[tokio::test]
    async fn changed_server_needs_fresh_consent() {
        let test = TestBrain::new(&[]);
        let brain = &test.brain;
        let provider = CloudProvider::Openai;
        let old = "https://api.openai.com/v1";
        grant(brain, provider, old).unwrap();
        let mut settings = brain.settings();
        settings.engine.openai_base_url = "https://otro.example/v1".into();
        brain.save_settings(settings).unwrap();
        assert!(brain.settings().computer.cloud_allowed.is_empty());
        assert!(grant(brain, provider, old).is_err());
    }
}

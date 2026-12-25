use crate::model_engine::ModelEngine;
use std::sync::Arc;

pub(crate) struct ScreenModel {
    pub vision: Option<Arc<dyn ModelEngine>>,
    pub window: usize,
}

impl ScreenModel {
    pub fn choose(chosen: Arc<dyn ModelEngine>, other: Option<Arc<dyn ModelEngine>>, allow_remote: bool) -> Self {
        let window = chosen.context_window();
        let vision = if chosen.supports_vision() {
            Some(chosen)
        } else {
            other.filter(|engine| engine.supports_vision() && (engine.is_local() || allow_remote))
        };
        let window = vision.as_ref().map_or(window, |e| window.min(e.context_window()));
        Self { vision, window }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_engine::{GenerateRequest, TokenSink};
    struct Model(bool, bool);
    #[async_trait::async_trait]
    impl ModelEngine for Model {
        fn name(&self) -> String {
            "prueba".into()
        }
        fn supports_vision(&self) -> bool {
            self.0
        }
        fn is_local(&self) -> bool {
            self.1
        }
        fn context_window(&self) -> usize {
            8192
        }
        async fn generate(
            &self,
            _: GenerateRequest,
            _: Option<TokenSink>,
            _: tokio_util::sync::CancellationToken,
        ) -> anyhow::Result<String> {
            unreachable!()
        }
    }
    #[test]
    fn routes() {
        let chosen: Arc<dyn ModelEngine> = Arc::new(Model(true, true));
        let blind: Arc<dyn ModelEngine> = Arc::new(Model(false, true));
        let cloud: Arc<dyn ModelEngine> = Arc::new(Model(true, false));
        let plan = ScreenModel::choose(chosen.clone(), Some(cloud.clone()), false);
        assert!(Arc::ptr_eq(&plan.vision.unwrap(), &chosen));
        assert!(ScreenModel::choose(blind.clone(), Some(chosen), false).vision.is_some());
        assert!(ScreenModel::choose(blind.clone(), None, false).vision.is_none());
        assert!(ScreenModel::choose(blind.clone(), Some(cloud.clone()), false).vision.is_none());
        assert!(ScreenModel::choose(blind, Some(cloud), true).vision.is_some());
    }
}

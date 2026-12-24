//! Une `device_chat` con el modelo de Apple a través del puente en Swift.

use crate::device_chat::{DeviceModel, DeviceRequest, DeviceStatus};
use crate::protocol::Role;
use anyhow::{anyhow, Result};
use futures_util::future::BoxFuture;
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_device_model::{DeviceModel as Bridge, Request, Turn};
use tokio::sync::mpsc;

pub struct AppleModel(pub AppHandle);

impl DeviceModel for AppleModel {
    fn status(&self) -> BoxFuture<'_, Result<DeviceStatus>> {
        Box::pin(async {
            let status = self.0.state::<Bridge<Wry>>().inner().status().await.map_err(|error| anyhow!(error))?;
            Ok(serde_json::from_value(status)?)
        })
    }

    fn generate(&self, request: DeviceRequest, texts: mpsc::UnboundedSender<String>) -> BoxFuture<'_, Result<()>> {
        let turn = |(role, text)| Turn { role: if role == Role::User { "user" } else { "assistant" }, text };
        let request = Request {
            id: request.id,
            instructions: request.instructions,
            history: request.history.into_iter().map(turn).collect(),
            prompt: request.prompt,
        };
        Box::pin(async move {
            let on_text = move |text| {
                let _ = texts.send(text);
            };
            let bridge = self.0.state::<Bridge<Wry>>().inner();
            bridge.generate(request, on_text).await.map_err(|error| anyhow!(error))
        })
    }

    fn cancel(&self, id: &str) {
        if let Err(error) = self.0.state::<Bridge<Wry>>().cancel(id) {
            tracing::warn!(%error, "no se pudo parar la respuesta");
        }
    }
}

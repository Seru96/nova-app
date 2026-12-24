//! Modelo de Apple Intelligence del iPhone o el iPad (Foundation Models).
//!
//! Aquí solo está el puente: qué se pregunta y dónde se guarda lo decide Nova,
//! en `device_chat.rs`. El código de Apple está en `ios/Sources`.
#![cfg(target_os = "ios")]

use serde::Serialize;
use serde_json::{json, Value};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::plugin::{Builder, PluginHandle, TauriPlugin};
use tauri::{Manager, Runtime};

tauri::ios_plugin_binding!(init_plugin_device_model);

pub struct DeviceModel<R: Runtime>(PluginHandle<R>);

#[derive(Serialize)]
pub struct Turn {
    /// `user` o `assistant`.
    pub role: &'static str,
    pub text: String,
}

#[derive(Serialize)]
pub struct Request {
    /// Identifica la respuesta para poder pararla.
    pub id: String,
    pub instructions: String,
    pub history: Vec<Turn>,
    pub prompt: String,
}

type Result<T> = std::result::Result<T, String>;

impl<R: Runtime> DeviceModel<R> {
    pub async fn open_login(&self, url: String, closed: impl Fn() + Send + Sync + 'static) -> Result<()> {
        let channel = Channel::<String>::new(move |_| {
            closed();
            Ok(())
        });
        self.0.run_mobile_plugin_async::<Value>("openLogin", json!({ "url": url, "onClose": channel }))
            .await.map_err(shown)?;
        Ok(())
    }

    pub async fn close_login(&self) -> Result<()> {
        self.0.run_mobile_plugin_async::<Value>("closeLogin", json!({})).await.map_err(shown)?;
        Ok(())
    }

    pub async fn status(&self) -> Result<Value> {
        self.0.run_mobile_plugin_async("status", json!({})).await.map_err(shown)
    }

    /// Contesta. `on_text` recibe cada vez el texto completo escrito hasta ahora.
    pub async fn generate(&self, request: Request, on_text: impl Fn(String) + Send + Sync + 'static) -> Result<()> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Payload {
            #[serde(flatten)]
            request: Request,
            on_text: Channel<String>,
        }
        let on_text = Channel::new(move |body| {
            if let InvokeResponseBody::Json(text) = body {
                on_text(serde_json::from_str(&text)?);
            }
            Ok(())
        });
        self.0.run_mobile_plugin_async::<Value>("generate", Payload { request, on_text }).await.map_err(shown)?;
        Ok(())
    }

    pub fn cancel(&self, id: &str) -> Result<()> {
        self.0.run_mobile_plugin::<Value>("cancel", json!({ "id": id })).map_err(shown)?;
        Ok(())
    }
}

/// El texto que ha escrito el lado de Swift, sin el código que lo acompaña.
fn shown(error: tauri::plugin::mobile::PluginInvokeError) -> String {
    match error {
        tauri::plugin::mobile::PluginInvokeError::InvokeRejected(response) => {
            response.message.unwrap_or_else(|| "El modelo de este dispositivo ha fallado.".into())
        }
        other => other.to_string(),
    }
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("device-model")
        .setup(|app, api| {
            app.manage(DeviceModel(api.register_ios_plugin(init_plugin_device_model)?));
            Ok(())
        })
        .build()
}

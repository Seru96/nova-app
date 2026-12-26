//! Inicio de sesión de un servidor MCP: dónde se pide el permiso, con qué
//! identidad y cómo se renueva.

use crate::oauth::{self, Callback, Issuer, Login, OAuthConfig, Tokens};
use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::LazyLock;
use url::Url;

/// Lo que hace falta para renovar el permiso. No es secreto.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    pub token_url: String,
    pub client_id: String,
    pub resource: String,
}

/// La aplicación que ha registrado el usuario en el servicio, si hace falta.
#[derive(Debug, Clone, Default)]
pub struct Client {
    pub id: String,
    pub secret: Option<String>,
}

pub struct Asked<'a> {
    pub url: &'a Url,
    /// La cabecera con la que el servidor ha pedido el permiso.
    pub challenge: &'a str,
    pub client: Option<Client>,
    pub scopes: &'a str,
    pub extra: &'a [(&'static str, &'static str)],
    pub redirect_host: &'static str,
    /// Cero elige un puerto libre.
    pub port: u16,
}

pub struct Prepared {
    pub login: Login,
    pub grant: Grant,
    /// El secreto que da el servicio al registrarse, si da alguno.
    pub secret: Option<String>,
}

/// `https`, o este mismo equipo.
pub fn check_url(text: &str) -> Result<Url> {
    let url = Url::parse(text.trim()).context("La dirección no es válida.")?;
    let here = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() != "https" && !(url.scheme() == "http" && here) {
        bail!("La dirección debe empezar por https://.");
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        bail!("La dirección no puede llevar claves ni «#».");
    }
    Ok(url)
}

fn field(challenge: &str, name: &str) -> Option<String> {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"([A-Za-z_]+)\s*=\s*(?:"([^"]*)"|([^\s,"]+))"#).unwrap());
    FIELD
        .captures_iter(challenge)
        .find(|found| found[1].eq_ignore_ascii_case(name))
        .and_then(|found| found.get(2).or(found.get(3)).map(|value| value.as_str().to_string()))
}

/// Un servicio de internet no puede mandar a Nova a este equipo.
fn same_care(from: &Url, to: &str) -> Result<()> {
    if from.scheme() == "https" && !to.starts_with("https://") {
        bail!("El servicio usa una dirección que no es segura: no se conecta.");
    }
    Ok(())
}

/// `None` si ahí no hay un documento JSON.
async fn document(http: &reqwest::Client, url: &str) -> Result<Option<Value>> {
    let url = check_url(url)?;
    let response = http.get(url).header("Accept", "application/json").send().await;
    let Ok(response) = response.and_then(reqwest::Response::error_for_status) else { return Ok(None) };
    if response.content_length().is_some_and(|size| size > 1_000_000) {
        return Ok(None);
    }
    Ok(response.json::<Value>().await.ok().filter(Value::is_object))
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// Los sitios donde la norma manda buscar, del más concreto al más general.
fn well_known(url: &Url, name: &str) -> Vec<String> {
    let (base, path) = (origin(url), url.path().trim_end_matches('/'));
    let mut places = Vec::new();
    if !path.is_empty() {
        places.push(format!("{base}/.well-known/{name}{path}"));
    }
    places.push(format!("{base}/.well-known/{name}"));
    places
}

async fn resource(http: &reqwest::Client, url: &Url, challenge: &str) -> Result<Option<Value>> {
    let places = match field(challenge, "resource_metadata") {
        Some(place) => vec![place],
        None => well_known(url, "oauth-protected-resource"),
    };
    for place in places {
        same_care(url, &place)?;
        let Some(found) = document(http, &place).await? else { continue };
        // Un documento de otro sitio podría mandar el permiso a quien no es.
        let same = found["resource"].as_str().and_then(|text| Url::parse(text).ok()).is_some_and(|named| origin(&named) == origin(url));
        if !same {
            bail!("El servidor dice ser otro distinto: no se conecta.");
        }
        return Ok(Some(found));
    }
    Ok(None)
}

async fn authorization_server(http: &reqwest::Client, issuer: &str) -> Result<Value> {
    let url = check_url(issuer)?;
    let mut places = Vec::new();
    let path = url.path().trim_end_matches('/');
    let base = origin(&url);
    if path.is_empty() {
        places.push(format!("{base}/.well-known/oauth-authorization-server"));
        places.push(format!("{base}/.well-known/openid-configuration"));
    } else {
        places.push(format!("{base}/.well-known/oauth-authorization-server{path}"));
        places.push(format!("{base}/.well-known/openid-configuration{path}"));
        places.push(format!("{base}{path}/.well-known/openid-configuration"));
    }
    for place in places {
        let Some(found) = document(http, &place).await? else { continue };
        // La barra final es la única diferencia que se admite: `Url` la añade.
        let named = found["issuer"].as_str().unwrap_or_default();
        if named.trim_end_matches('/') != issuer.trim_end_matches('/') {
            bail!("Quien da el permiso dice ser otro distinto: no se conecta.");
        }
        return Ok(found);
    }
    bail!("El servicio no dice cómo iniciar sesión.")
}

async fn register(http: &reqwest::Client, server: &Value, redirect: &str, scopes: &str) -> Result<Client> {
    let Some(place) = server["registration_endpoint"].as_str() else {
        bail!("Este servicio pide que registres antes una aplicación. Añade su ID de cliente.");
    };
    let mut body = json!({
        "client_name": "Nova",
        "client_uri": "https://github.com/Seru96/nova-app",
        "application_type": "native",
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none"
    });
    if !scopes.is_empty() {
        body["scope"] = scopes.into();
    }
    let response = http.post(check_url(place)?).json(&body).send().await?;
    let status = response.status();
    let reply: Value = response.json().await.unwrap_or_default();
    let Some(id) = reply["client_id"].as_str().filter(|_| status.is_success()) else {
        let reason = reply["error_description"].as_str().or(reply["error"].as_str()).unwrap_or("sin motivo");
        bail!("El servicio no ha aceptado a Nova ({status}): {reason}");
    };
    Ok(Client { id: id.into(), secret: reply["client_secret"].as_str().map(str::to_string) })
}

pub async fn prepare(http: &reqwest::Client, asked: Asked<'_>) -> Result<Prepared> {
    let described = resource(http, asked.url, asked.challenge).await?;
    let issuer = described
        .as_ref()
        .and_then(|found| found["authorization_servers"][0].as_str())
        .map_or_else(|| origin(asked.url), str::to_string);
    same_care(asked.url, &issuer)?;
    let server = authorization_server(http, &issuer).await?;
    if let Some(place) = server["registration_endpoint"].as_str() {
        same_care(asked.url, place)?;
    }
    let place = |name: &str| -> Result<String> {
        let text = server[name].as_str().with_context(|| format!("al servicio le falta «{name}»"))?;
        same_care(asked.url, text)?;
        Ok(check_url(text)?.into())
    };
    let (auth_url, token_url) = (place("authorization_endpoint")?, place("token_endpoint")?);

    let list = |value: &Value| -> Vec<String> {
        value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
    };
    let mut scopes: Vec<String> = if asked.scopes.is_empty() {
        match field(asked.challenge, "scope") {
            Some(scope) => scope.split_whitespace().map(str::to_string).collect(),
            None => described.as_ref().map(|found| list(&found["scopes_supported"])).unwrap_or_default(),
        }
    } else {
        asked.scopes.split_whitespace().map(str::to_string).collect()
    };
    // Sin esto, algunos servicios piden entrar otra vez cada hora.
    if list(&server["scopes_supported"]).iter().any(|scope| scope == "offline_access") && !scopes.iter().any(|s| s == "offline_access") {
        scopes.push("offline_access".into());
    }
    let scopes = scopes.join(" ");

    let callback = Callback::open(asked.redirect_host, asked.port, "/callback").await?;
    let client = match asked.client {
        Some(client) => client,
        None => register(http, &server, &callback.address, &scopes).await?,
    };
    let resource = described
        .as_ref()
        .and_then(|found| found["resource"].as_str())
        .map_or_else(|| asked.url.as_str().trim_end_matches('/').to_string(), str::to_string);
    let mut extra = vec![("resource", resource.clone())];
    extra.extend(asked.extra.iter().map(|(name, value)| (*name, value.to_string())));
    let config = OAuthConfig {
        auth_url,
        token_url: token_url.clone(),
        client_id: client.id.clone(),
        client_secret: client.secret.clone(),
        scopes,
        extra,
        redirect_host: asked.redirect_host,
        issuer: Some(Issuer {
            name: server["issuer"].as_str().unwrap_or(&issuer).into(),
            always: server["authorization_response_iss_parameter_supported"].as_bool() == Some(true),
        }),
    };
    let login = Login::with(callback, config)?;
    Ok(Prepared { login, grant: Grant { token_url, client_id: client.id, resource }, secret: client.secret })
}

pub async fn refresh(http: &reqwest::Client, grant: &Grant, secret: Option<String>, token: &str) -> Result<Tokens> {
    let config = OAuthConfig {
        auth_url: String::new(),
        token_url: grant.token_url.clone(),
        client_id: grant.client_id.clone(),
        client_secret: secret,
        scopes: String::new(),
        extra: Vec::new(),
        redirect_host: "127.0.0.1",
        issuer: None,
    };
    let fields = [("grant_type", "refresh_token"), ("refresh_token", token), ("resource", grant.resource.as_str())];
    oauth::exchange(http, &config, &fields).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenges_and_places_are_read() {
        let challenge = r#"Bearer error="invalid_token", resource_metadata="https://x.test/.well-known/a", scope="read write""#;
        assert_eq!(field(challenge, "resource_metadata").unwrap(), "https://x.test/.well-known/a");
        assert_eq!(field(challenge, "scope").unwrap(), "read write");
        assert_eq!(field("Bearer", "scope"), None);
        let url = Url::parse("https://x.test/v1/mcp").unwrap();
        assert_eq!(
            well_known(&url, "oauth-protected-resource"),
            ["https://x.test/.well-known/oauth-protected-resource/v1/mcp", "https://x.test/.well-known/oauth-protected-resource"]
        );
    }

    #[test]
    fn only_safe_addresses() {
        assert!(check_url("https://mcp.notion.com/mcp").is_ok() && check_url("http://localhost:8000/mcp").is_ok());
        for bad in ["http://mcp.notion.com/mcp", "file:///etc/passwd", "https://yo:clave@x.test", "https://x.test/#a", "x.test"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }
}

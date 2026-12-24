use super::*;
use axum::{
    extract::ws::WebSocketUpgrade,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use tokio::net::TcpListener;

#[derive(Default)]
struct Log {
    events: Mutex<Vec<Value>>,
    states: Mutex<Vec<ConnectionState>>,
}

impl ClientSink for Log {
    fn event(&self, event: Value) {
        self.events.lock().unwrap().push(event);
    }
    fn connection(&self, state: ConnectionState) {
        self.states.lock().unwrap().push(state);
    }
}

pub(crate) struct Test {
    _dir: tempfile::TempDir,
    log: Arc<Log>,
    pub(crate) client: Arc<RemoteClient>,
}

pub(crate) fn fixture() -> Test {
    let dir = tempfile::tempdir().unwrap();
    let log = Arc::new(Log::default());
    let path = dir.path().join("connection.json");
    let client = RemoteClient::new(Arc::new(Secrets::in_memory()), path, log.clone()).unwrap();
    Test { _dir: dir, log, client: Arc::new(client) }
}

#[derive(Default)]
pub(crate) struct Requests {
    auth: Mutex<Vec<Option<String>>>,
    pub(crate) started: Notify,
    pub(crate) release: Notify,
}

pub(crate) async fn server(name: &'static str, nova: bool) -> (String, Arc<Requests>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let requests = Arc::new(Requests::default());
    let status = requests.clone();
    let pending = requests.clone();
    let app = Router::new()
        .route(
            "/api/v1/status",
            get(move |headers: HeaderMap| async move {
                let auth = headers.get("authorization").map(|v| v.to_str().unwrap().to_owned());
                status.auth.lock().unwrap().push(auth.clone());
                if !nova {
                    (StatusCode::UNAUTHORIZED, Json(json!({"error":"Otro servidor"})))
                } else if auth.is_none() || auth.as_deref() == Some("Bearer mal") {
                    (StatusCode::UNAUTHORIZED, Json(json!({"error":"Token no válido."})))
                } else {
                    (StatusCode::OK, Json(json!({"name":name})))
                }
            }),
        )
        .route(
            "/api/v1/ws",
            get(|ws: WebSocketUpgrade| async move {
                ws.on_upgrade(|mut socket| async move { while socket.recv().await.is_some() {} })
            }),
        )
        .route(
            "/api/v1/conversations/{id}/import",
            post(move || async move {
                pending.started.notify_one();
                pending.release.notified().await;
                Json(json!({"ok":true}))
            }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, requests)
}

pub(crate) async fn connected(client: &RemoteClient) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(id) = client.connected_id() {
                return id;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn legacy_profiles_keep_the_key() {
    let test = fixture();
    let client = &test.client;
    std::fs::write(&client.profile_path, r#"{"mode":"local"}"#).unwrap();
    let local = client.profile().unwrap();
    assert!(local.selected.is_none() && local.computers.is_empty());
    let (url, _) = server("Mac", true).await;
    std::fs::write(&client.profile_path, json!({"mode":"remote","url":url}).to_string()).unwrap();
    client.secrets.set("remote_token", "original").unwrap();
    let profile = client.profile().unwrap();
    assert_eq!(profile.selected.as_deref(), Some("remote"));
    assert_eq!(profile.computers[0].name, "127.0.0.1");
    client.choose("remote").unwrap();
    assert_eq!(connected(client).await, "remote");
    assert_eq!(client.current(None).unwrap().token, "original");
    assert!(!std::fs::read_to_string(&client.profile_path).unwrap().contains("original"));
    client.pause();
}

#[tokio::test]
async fn verify_before_replacing_and_match_token_url_or_id() {
    let test = fixture();
    let client = &test.client;
    let (a, _) = server("Mac", true).await;
    let (b, _) = server("PC", true).await;
    client.add(&a, "uno", None).await.unwrap();
    let id = connected(client).await;
    let old = client.current(None).unwrap();
    assert!(client.add(&b, "mal", None).await.is_err());
    assert!(Arc::ptr_eq(&old, &client.current(None).unwrap()));
    assert_eq!(client.connected_id().unwrap(), id);
    client.add(&b, "uno", None).await.unwrap();
    client.add(b.trim_end_matches('/'), "dos", None).await.unwrap();
    client.add(&a, "tres", Some(&id)).await.unwrap();
    let profile = client.profile().unwrap();
    assert_eq!(profile.computers.len(), 1);
    assert_eq!(profile.find(&id).unwrap().name, "Mac");
    client.receive(&client.current(None).unwrap(), json!({"type":"snapshot","snapshot":{"node_name":"Casa"}}));
    assert_eq!(client.profile().unwrap().find(&id).unwrap().name, "Casa");
    client.pause();
}

#[tokio::test]
async fn cancelled_session_cannot_publish_or_finish_a_request() {
    let test = fixture();
    let client = &test.client;
    let (a, requests) = server("Mac", true).await;
    let (b, _) = server("PC", true).await;
    client.add(&a, "uno", None).await.unwrap();
    let first = connected(client).await;
    let old = client.current(None).unwrap();
    let call = client.request_to(&first, "POST", "conversations/pc/import", None);
    let switch = async {
        tokio::time::timeout(Duration::from_secs(5), requests.started.notified()).await.unwrap();
        client.add(&b, "dos", None).await.unwrap();
        let second = connected(client).await;
        requests.release.notify_one();
        second
    };
    let (result, second) = tokio::join!(call, switch);
    assert_eq!(result.unwrap_err().to_string(), CHANGED);
    assert!(client.request_to(&first, "POST", "conversations/pc/import", None).await.is_err());
    let count = test.log.states.lock().unwrap().len();
    client.receive(&old, json!({"type":"notice"}));
    client.publish(&old, ConnectionState::Rejected { computer: Some(first.clone()) });
    assert!(test.log.events.lock().unwrap().is_empty());
    assert_eq!(test.log.states.lock().unwrap().len(), count);
    client.choose(&first).unwrap();
    assert_eq!(connected(client).await, first);
    client.remove(&second).unwrap();
    assert_eq!(client.connected_id().unwrap(), first);
    assert!(client.secrets.get(&format!("{second}_token")).unwrap().is_none());
    client.add(&b, "dos", None).await.unwrap();
    let new = connected(client).await;
    client.remove(&new).unwrap();
    assert!(matches!(client.state(), ConnectionState::Disconnected));
    assert!(client.profile().unwrap().selected.is_none());
    assert!(client.profile().unwrap().find(&first).is_some());
    assert!(client.secrets.get(&format!("{new}_token")).unwrap().is_none());
}

#[tokio::test]
async fn anonymous_probes_require_the_nova_error() {
    let test = fixture();
    let client = &test.client;
    let (a, nova) = server("Mac", true).await;
    let (b, other) = server("Otro", false).await;
    let off = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", off.local_addr().unwrap());
    drop(off);
    let mut profile = client.profile().unwrap();
    for (id, url) in [("a", a), ("b", b), ("c", url)] {
        profile.computers.push(Computer { id: id.into(), name: id.into(), url });
        client.secrets.set(&format!("{id}_token"), "secreto").unwrap();
    }
    profile.save(&client.profile_path).unwrap();
    let results = client.probe().await.unwrap();
    assert!(results["a"] && !results["b"] && !results["c"]);
    client.choose("a").unwrap();
    connected(client).await;
    assert!(client.probe().await.unwrap()["a"]);
    assert_eq!(*nova.auth.lock().unwrap(), vec![None]);
    assert_eq!(*other.auth.lock().unwrap(), vec![None, None]);
    client.pause();
}

#[tokio::test]
async fn a_new_address_keeps_the_saved_token() {
    let test = fixture();
    let client = &test.client;
    let (one, _) = server("Mac", true).await;
    client.add(&one, "a", None).await.unwrap();
    let id = connected(client).await;
    assert!(client.add(&one, "", None).await.unwrap_err().to_string().contains("token"));
    let (two, requests) = server("Mac", true).await;
    client.add(&two, "", Some(&id)).await.unwrap();
    assert_eq!(requests.auth.lock().unwrap()[0].as_deref(), Some("Bearer a"));
    let profile = client.profile().unwrap();
    assert_eq!((profile.computers.len(), profile.computers[0].url.as_str()), (1, two.as_str()));
    assert_eq!(profile.selected.as_deref(), Some(id.as_str()));
}

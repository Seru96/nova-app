//! Un GitHub de mentira, con lo justo de Git, para no tocar el de verdad.

use super::folders::{blob_sha, Entry, Remote as Tree};
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

pub const TOKEN: &str = "clave-de-prueba";

#[derive(Default)]
pub struct Repo {
    pub private: bool,
    pub refs: BTreeMap<String, String>,
    trees: BTreeMap<String, Tree>,
    /// De cada punto, su árbol y su padre.
    commits: BTreeMap<String, (String, Option<String>)>,
    blobs: BTreeMap<String, Vec<u8>>,
    /// Título, rama y si sigue abierta.
    pub pulls: Vec<(String, String, bool)>,
    pub checks: Vec<Value>,
}

#[derive(Default)]
pub struct FakeGitHub {
    pub repos: Mutex<BTreeMap<String, Repo>>,
    pub calls: Mutex<Vec<String>>,
    /// Veces que falta por preguntar antes de dar el permiso.
    pub pending: Mutex<u32>,
    pub base: Mutex<String>,
    /// Lo que duran los permisos, si caducan.
    pub expires: Mutex<Option<u32>>,
    pub renewed: Mutex<u32>,
}

pub async fn serve(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

fn json_reply(status: u16, body: Value) -> Response {
    Response::builder().status(status).header("content-type", "application/json").body(Body::from(body.to_string())).unwrap()
}

impl Repo {
    fn add(&mut self, tree: Tree, parent: Option<String>) -> String {
        let number = self.commits.len() + 1;
        let (tree_sha, commit) = (format!("arbol{number}"), format!("punto{number}"));
        self.trees.insert(tree_sha.clone(), tree);
        self.commits.insert(commit.clone(), (tree_sha, parent));
        commit
    }

    /// Alguien cambia un archivo desde otro sitio.
    pub fn edit(&mut self, branch: &str, path: &str, text: &str) {
        let head = self.refs.get(branch).cloned();
        let mut tree = head.as_ref().map(|head| self.trees[&self.commits[head].0].clone()).unwrap_or_default();
        let sha = blob_sha(text.as_bytes());
        self.blobs.insert(sha.clone(), text.into());
        tree.insert(path.into(), Entry { sha, mode: "100644".into() });
        let commit = self.add(tree, head);
        self.refs.insert(branch.into(), commit);
    }

    pub fn files(&self, branch: &str) -> BTreeMap<String, String> {
        let tree = &self.trees[&self.commits[&self.refs[branch]].0];
        tree.iter().map(|(path, entry)| (path.clone(), String::from_utf8_lossy(&self.blobs[&entry.sha]).into_owned())).collect()
    }

    fn tree_of(&self, name: &str) -> &Tree {
        let sha = self.commits.get(name).map_or(name, |commit| &commit.0);
        &self.trees[sha]
    }
}

impl FakeGitHub {
    pub async fn start() -> (Arc<Self>, super::github::Places) {
        let fake = Arc::new(Self::default());
        let address = serve(axum::Router::new().fallback(answer).with_state(Arc::clone(&fake))).await;
        *fake.base.lock().unwrap() = address.clone();
        (fake, super::github::Places { api: address.clone(), web: address, client_id: Some("nova".into()) })
    }

    fn reply(&self, method: &Method, path: &str, query: &str, body: &Value) -> Response {
        let base = self.base.lock().unwrap().clone();
        let missing = || json_reply(404, json!({ "message": "Not Found" }));
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let mut repos = self.repos.lock().unwrap();
        match (method.as_str(), &parts[..]) {
            ("GET", ["user"]) => json_reply(200, json!({ "login": "sergio" })),
            ("GET", ["user", "repos"]) => {
                json_reply(200, repos.iter().map(|(name, repo)| json!({ "full_name": name, "private": repo.private })).collect())
            }
            ("POST", ["user", "repos"]) => {
                let mut repo = Repo { private: body["private"].as_bool().unwrap(), ..Default::default() };
                assert_eq!(body["auto_init"], true);
                repo.edit("main", "README.md", "# nuevo");
                repos.insert(format!("sergio/{}", body["name"].as_str().unwrap()), repo);
                json_reply(201, json!({ "default_branch": "main" }))
            }
            (_, ["repos", owner, name, rest @ ..]) => {
                let Some(repo) = repos.get_mut(&format!("{owner}/{name}")) else { return missing() };
                let full = format!("{owner}/{name}");
                match (method.as_str(), rest) {
                    ("GET", []) => json_reply(
                        200,
                        json!({ "full_name": full, "private": repo.private, "default_branch": "main", "permissions": { "push": true } }),
                    ),
                    ("GET", ["git", "ref", "heads", branch @ ..]) => match repo.refs.get(&branch.join("/")) {
                        Some(sha) => json_reply(200, json!({ "object": { "sha": sha } })),
                        None => missing(),
                    },
                    ("GET", ["git", "trees", sha]) => {
                        assert_eq!(query, "recursive=1");
                        let entry = |(path, entry): (&String, &Entry)| json!({ "path": path, "sha": entry.sha, "mode": entry.mode, "type": "blob" });
                        json_reply(200, json!({ "truncated": false, "tree": repo.tree_of(sha).iter().map(entry).collect::<Vec<_>>() }))
                    }
                    ("POST", ["git", "blobs"]) => {
                        let data = STANDARD.decode(body["content"].as_str().unwrap()).unwrap();
                        let sha = blob_sha(&data);
                        repo.blobs.insert(sha.clone(), data);
                        json_reply(201, json!({ "sha": sha }))
                    }
                    ("POST", ["git", "trees"]) => {
                        let mut tree = body["base_tree"].as_str().map(|base| repo.tree_of(base).clone()).unwrap_or_default();
                        for entry in body["tree"].as_array().unwrap() {
                            let path = entry["path"].as_str().unwrap().to_string();
                            let mode = entry["mode"].as_str().unwrap().to_string();
                            if let Some(text) = entry["content"].as_str() {
                                let sha = blob_sha(text.as_bytes());
                                repo.blobs.insert(sha.clone(), text.into());
                                tree.insert(path, Entry { sha, mode });
                            } else if let Some(sha) = entry["sha"].as_str() {
                                tree.insert(path, Entry { sha: sha.into(), mode });
                            } else {
                                assert!(tree.remove(&path).is_some(), "se borra algo que no está");
                            }
                        }
                        let sha = format!("suelto{}", repo.trees.len());
                        repo.trees.insert(sha.clone(), tree);
                        json_reply(201, json!({ "sha": sha }))
                    }
                    ("POST", ["git", "commits"]) => {
                        let sha = format!("punto{}", repo.commits.len() + 1);
                        let parent = body["parents"][0].as_str().map(str::to_string);
                        repo.commits.insert(sha.clone(), (body["tree"].as_str().unwrap().into(), parent));
                        json_reply(201, json!({ "sha": sha }))
                    }
                    ("POST", ["git", "refs"]) => {
                        let branch = body["ref"].as_str().unwrap().strip_prefix("refs/heads/").unwrap().to_string();
                        if repo.refs.contains_key(&branch) {
                            return json_reply(422, json!({ "message": "Reference already exists" }));
                        }
                        repo.refs.insert(branch, body["sha"].as_str().unwrap().into());
                        json_reply(201, json!({}))
                    }
                    ("PATCH", ["git", "refs", "heads", branch @ ..]) => {
                        let (branch, sha) = (branch.join("/"), body["sha"].as_str().unwrap());
                        assert_eq!(body["force"], false);
                        if repo.commits[sha].1.as_ref() != repo.refs.get(&branch) {
                            return json_reply(422, json!({ "message": "Update is not a fast forward" }));
                        }
                        repo.refs.insert(branch, sha.into());
                        json_reply(200, json!({}))
                    }
                    ("POST", ["pulls"]) => {
                        assert_eq!(body["base"], "main");
                        let text = |name: &str| body[name].as_str().unwrap().to_string();
                        repo.pulls.push((text("title"), text("head"), true));
                        let number = repo.pulls.len();
                        json_reply(201, json!({ "number": number, "html_url": format!("https://github.com/{full}/pull/{number}") }))
                    }
                    ("GET", ["pulls", number]) => {
                        let (_, branch, open) = &repo.pulls[number.parse::<usize>().unwrap() - 1];
                        json_reply(200, json!({ "state": if *open { "open" } else { "closed" }, "head": { "sha": repo.refs[branch] } }))
                    }
                    ("PUT", ["pulls", number, "merge"]) => {
                        let index = number.parse::<usize>().unwrap() - 1;
                        let sha = repo.refs[&repo.pulls[index].1].clone();
                        assert_eq!(body["sha"], sha);
                        repo.pulls[index].2 = false;
                        repo.refs.insert("main".into(), sha);
                        json_reply(200, json!({ "merged": true }))
                    }
                    ("POST", ["issues", number, "comments"]) => {
                        json_reply(201, json!({ "html_url": format!("https://github.com/{full}/issues/{number}") }))
                    }
                    ("GET", ["commits", _, "check-runs"]) => json_reply(200, json!({ "check_runs": repo.checks })),
                    ("GET", ["commits", _, "status"]) => json_reply(200, json!({ "statuses": [] })),
                    ("GET", ["commits", name]) => {
                        let sha = repo.refs.get(*name).cloned().unwrap_or_else(|| name.to_string());
                        json_reply(200, json!({ "sha": sha }))
                    }
                    ("GET", ["actions", "jobs", _, "logs"]) => {
                        Response::builder().status(302).header("location", format!("{base}/registro")).body(Body::empty()).unwrap()
                    }
                    ("GET", ["zipball", sha]) => {
                        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
                        for (path, entry) in repo.tree_of(sha) {
                            let options = zip::write::SimpleFileOptions::default();
                            if entry.mode == "120000" {
                                zip.add_symlink(format!("{name}-abc/{path}"), "/etc/passwd", options).unwrap();
                            } else {
                                zip.start_file(format!("{name}-abc/{path}"), options).unwrap();
                                zip.write_all(&repo.blobs[&entry.sha]).unwrap();
                            }
                        }
                        Response::new(Body::from(zip.finish().unwrap().into_inner()))
                    }
                    _ => missing(),
                }
            }
            ("GET", ["registro"]) => Response::new(Body::from(
                "2026-12-26T10:00:00.1Z compilando\n2026-12-26T10:00:01.1Z falta un punto y coma\n\
                 2026-12-26T10:00:02.1Z ##[error]Process completed with exit code 1.\n2026-12-26T10:00:03.1Z limpieza\n",
            )),
            _ => missing(),
        }
    }

    pub fn link(&self, repo: &str, path: &str) {
        let mut repos = self.repos.lock().unwrap();
        let repo = repos.get_mut(repo).unwrap();
        repo.edit("main", path, "/etc/passwd");
        let tree = repo.commits[&repo.refs["main"]].0.clone();
        repo.trees.get_mut(&tree).unwrap().get_mut(path).unwrap().mode = "120000".into();
    }
}

async fn answer(State(fake): State<Arc<FakeGitHub>>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    fake.calls.lock().unwrap().push(format!("{method} {}", uri.path()));
    match uri.path() {
        "/login/device/code" => {
            let form: BTreeMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
            assert_eq!((form["client_id"].as_str(), form["scope"].as_str()), ("nova", "repo workflow"));
            let page = format!("{}/login/device", fake.base.lock().unwrap());
            json_reply(
                200,
                json!({ "device_code": "d1", "user_code": "ABCD-1234", "verification_uri": page, "expires_in": 60, "interval": 0 }),
            )
        }
        "/login/oauth/access_token" => {
            let mut pending = fake.pending.lock().unwrap();
            if *pending > 0 {
                *pending -= 1;
                return json_reply(200, json!({ "error": "authorization_pending" }));
            }
            let form: BTreeMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
            assert!(!form.contains_key("client_secret"));
            let Some(expires) = *fake.expires.lock().unwrap() else {
                return json_reply(200, json!({ "access_token": TOKEN, "token_type": "bearer" }));
            };
            let mut next = "r1";
            if form["grant_type"] == "refresh_token" {
                if form["refresh_token"] != "r1" {
                    return json_reply(200, json!({ "error": "bad_refresh_token" }));
                }
                *fake.renewed.lock().unwrap() += 1;
                next = "r2";
            }
            json_reply(200, json!({ "access_token": TOKEN, "refresh_token": next, "expires_in": expires, "token_type": "bearer" }))
        }
        path => {
            let allowed = headers.get("authorization").is_some_and(|given| given == &format!("Bearer {TOKEN}"));
            if !allowed && path != "/registro" {
                return json_reply(401, json!({ "message": "Bad credentials" }));
            }
            let body = serde_json::from_slice(&body).unwrap_or_default();
            fake.reply(&method, path, uri.query().unwrap_or_default(), &body)
        }
    }
}

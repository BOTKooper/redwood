// Each WebSocket owns one Redis worker. Only the server resolves saved credentials.
mod catalog;
use super::*;
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    extract::{
        State as Shared, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response as HttpResponse},
    routing::get,
};
use catalog::{Catalog, Entry};
use tokio::sync::Notify;

pub(super) fn password(path: Option<&std::path::Path>) -> Result<Option<String>> {
    path.map(|file| {
        let secret = std::fs::read_to_string(file).context("Cannot read server password file")?;
        Ok(secret.trim_end_matches(['\r', '\n']).to_owned())
    })
    .transpose()
}

#[derive(Clone)]
struct Server {
    instance: String,
    catalog: Arc<Catalog>,
}

// Keep browser mutations and sockets same-origin, including behind an HTTPS proxy.
fn same_origin(headers: &HeaderMap) -> bool {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let origin = headers.get(header::ORIGIN).and_then(|h| h.to_str().ok());
    host.is_some()
        && origin.and_then(|o| {
            o.strip_prefix("http://")
                .or_else(|| o.strip_prefix("https://"))
        }) == host
}

async fn check_editor(
    Shared(server): Shared<Server>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> HttpResponse {
    let headers = request.headers();
    if headers
        .get("x-redwood-instance")
        .and_then(|h| h.to_str().ok())
        != Some(&server.instance)
    {
        return (
            StatusCode::CONFLICT,
            "The server restarted. Reload Redwood.",
        )
            .into_response();
    }
    if request.method() != axum::http::Method::GET && !same_origin(headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

struct Asset {
    mime: &'static str,
    bytes: &'static [u8],
    gzip: Option<&'static [u8]>,
}

fn asset(name: &str) -> Option<Asset> {
    include!(concat!(env!("OUT_DIR"), "/assets.rs"))
}

pub fn run() -> Result<()> {
    let mut args = std::env::args().skip(2);
    let mut host = String::from("127.0.0.1");
    let mut port = 8080;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--host" => host = args.next().context("Missing --host address")?,
            "--port" => {
                port = args
                    .next()
                    .context("Missing --port number")?
                    .parse()
                    .context("Invalid --port number")?
            }
            _ => anyhow::bail!("Usage: redwood --serve [--host HOST] [--port PORT]"),
        }
    }

    ensure!(
        asset("app_bg.wasm").is_some(),
        "This desktop-only build has no web assets. Run scripts/build-web.sh first."
    );
    let catalog = Arc::new(Catalog::open()?);
    tokio::runtime::Runtime::new()?.block_on(async move {
        let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
        let address = listener.local_addr()?;
        println!(
            "Redwood · {} profiles · http://{address}/",
            catalog.entries.borrow().len()
        );
        let state = Server {
            instance: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
                .to_string(),
            catalog,
        };
        axum::serve(listener, router(state)).await?;
        Ok(())
    })
}

fn router(state: Server) -> Router {
    Router::new()
        .route("/profiles", axum::routing::post(catalog::save))
        .route(
            "/profiles/{id}",
            get(catalog::detail)
                .put(catalog::save)
                .delete(catalog::remove),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            check_editor,
        ))
        .route("/profiles", get(catalog::list))
        .route("/session", get(upgrade))
        .fallback(get(files))
        .layer(axum::middleware::map_response(
            |mut response: HttpResponse| async move {
                let headers = response.headers_mut();
                headers
                    .entry(header::CACHE_CONTROL)
                    .or_insert("no-store".parse().unwrap());
                headers.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
                headers.insert(header::X_FRAME_OPTIONS, "DENY".parse().unwrap());
                headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
                response
            },
        ))
        .with_state(state)
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|coding| {
            let mut parts = coding.split(';').map(str::trim);
            parts.next().is_some_and(|s| s.eq_ignore_ascii_case("gzip"))
                && parts.all(|param| {
                    param.split_once('=').is_some_and(|(key, value)| {
                        key.trim().eq_ignore_ascii_case("q")
                            && value.trim().parse::<f32>().is_ok_and(|q| q > 0. && q <= 1.)
                    })
                })
        })
}

async fn files(uri: Uri, request: HeaderMap) -> HttpResponse {
    let path = uri.path();
    let versioned =
        option_env!("REDWOOD_ASSET_PREFIX").and_then(|prefix| path.strip_prefix(prefix));
    let name = match path {
        "/" => "index.html",
        _ => versioned.unwrap_or_else(|| path.trim_start_matches('/')),
    };
    let Some(asset) = asset(name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let gzip = asset.gzip.filter(|_| accepts_gzip(&request));
    let mut response = (
        [(header::CONTENT_TYPE, asset.mime)],
        gzip.unwrap_or(asset.bytes),
    )
        .into_response();
    let headers = response.headers_mut();
    if versioned.is_some() && name != "index.html" {
        headers.insert(
            header::CACHE_CONTROL,
            "public, max-age=31536000, immutable".parse().unwrap(),
        );
    }
    if asset.gzip.is_some() {
        headers.insert(header::VARY, "Accept-Encoding".parse().unwrap());
    }
    if gzip.is_some() {
        headers.insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
    }
    response
}

fn public_profile(index: usize, p: &Profile) -> Profile {
    let db = url::Url::parse(&p.url)
        .ok()
        .and_then(|u| u.path().trim_matches('/').parse::<i64>().ok())
        .unwrap_or_default();
    Profile {
        name: p.name.clone(),
        url: format!("redis://profile-{index}/{db}"),
        ssh: None,
        read_only: p.read_only,
    }
}

async fn upgrade(
    uri: Uri,
    Shared(server): Shared<Server>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> HttpResponse {
    if uri.query() != Some(format!("instance={}", server.instance).as_str())
        || !same_origin(&headers)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(256 * 1024 * 1024)
        .on_upgrade(move |socket| session(socket, server))
}

struct Connection {
    current: Option<Profile>,
    opening: Option<Profile>,
    batch: Option<Arc<bulk::Progress>>,
}
impl Drop for Connection {
    fn drop(&mut self) {
        if let Some(p) = &self.batch {
            p.cancel();
        }
    }
}

impl Connection {
    fn job(&mut self, cmd: Command, profiles: &[Entry]) -> Result<Job> {
        ensure!(self.opening.is_none(), "Connection in progress");
        if let Command::Connect(n) = cmd {
            let entry = profiles
                .iter()
                .find(|e| e.id == n)
                .context("Connection changed. Reload Redwood.")?;
            let p = &entry.profile;
            let public = public_profile(n, p);
            let db = url::Url::parse(&public.url)?
                .path()
                .trim_matches('/')
                .parse()?;
            self.opening = Some(public);
            return Ok(Job::Connect {
                login: Login::Server(entry.password_file.clone(), entry.password.clone()),
                name: p.name.clone(),
                url: p.url.clone(),
                db,
                read_only: p.read_only,
                ssh: p.ssh.clone(),
            });
        }
        let profile = self.current.as_ref().context("Choose a connection first")?;
        match cmd {
            Command::Run(req, expected) => {
                ensure!(
                    !profile.read_only || allows_read(&req),
                    "This connection is read only."
                );
                Ok(Job::Run(req, expected))
            }
            Command::Select(db, cached) => Ok(Job::Select(db, cached)),
            Command::Batch(keys, action) => {
                ensure!(!profile.read_only, "This connection is read only.");
                ensure!(self.batch.is_none(), "Batch in progress");
                let progress = bulk::Progress::new(keys.len());
                self.batch = Some(progress.clone());
                Ok(Job::Batch(keys, action, progress))
            }
            Command::Disconnect => {
                self.current = None;
                Ok(Job::Disconnect)
            }
            _ => anyhow::bail!("Invalid command"),
        }
    }
}

async fn session(mut socket: WebSocket, server: Server) {
    use std::time::Duration;
    let notify = Arc::new(Notify::new());
    let wake = notify.clone();
    let worker = Worker::spawn(Arc::new(move || wake.notify_one()));
    let mut state = Connection {
        current: None,
        opening: None,
        batch: None,
    };
    let mut entries = server.catalog.entries.subscribe();
    let mut pending = 0usize;
    let mut updates = tokio::time::interval(Duration::from_millis(150));
    updates.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = entries.changed() => {
                let latest = entries.borrow_and_update();
                if state.current.iter().chain(&state.opening).any(|p| {
                    !latest.iter().any(|e| public_profile(e.id, &e.profile) == *p)
                }) { break; }
            }
            incoming = socket.recv() => {
                let Some(Ok(message)) = incoming else { break };
                let Message::Text(data) = message else {
                    if matches!(message, Message::Close(_)) { break }
                    continue;
                };
                let Ok(cmd) = serde_json::from_str::<Command>(&data) else { break };
                if matches!(cmd, Command::Cancel) {
                    if let Some(p) = &state.batch { p.cancel() }
                    continue;
                }
                // Connection changes are barriers. A failed login must never
                // run a queued write against the previous Redis endpoint.
                if pending >= 16 || (pending > 0 && matches!(cmd, Command::Connect(_) | Command::Disconnect)) {
                    break;
                }
                let result = state.job(cmd, &entries.borrow());
                match result {
                    Ok(job) => {
                        if !matches!(job, Job::Disconnect) { pending += 1 }
                        if worker.jobs.send(job).is_err() { break }
                    }
                    Err(e) => if !reply(&mut socket, Err(e.to_string())).await { break },
                }
            }
            _ = updates.tick(), if state.batch.is_some() => {
                let count = state.batch.as_ref().unwrap().processed();
                if !reply(&mut socket, Ok(Event::Progress(count))).await { break }
            }
            _ = notify.notified() => {
                while let Ok(mut event) = worker.replies.try_recv() {
                    pending -= 1;
                    if let Some(p) = state.opening.take()
                        && let Ok(Event::Connected(profile, _, _, _)) = &mut event
                    {
                        *profile = p.clone();
                        state.current = Some(p);
                    }
                    if matches!(event, Ok(Event::Batch(_)) | Err(_)) { state.batch = None }
                    if !reply(&mut socket, event).await { return }
                }
            }
        }
    }
}
async fn reply(socket: &mut WebSocket, result: Result<Event, String>) -> bool {
    let Ok(json) = serde_json::to_string(&result) else {
        return false;
    };
    socket.send(Message::Text(json.into())).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile() -> Profile {
        Profile {
            name: "Test".into(),
            url: "redis://alice@internal.example:6379/4".into(),
            ssh: Some("private-jump".into()),
            read_only: true,
        }
    }
    #[test]
    fn external_password_files_preserve_spaces() {
        assert_eq!(password(None).unwrap(), None);
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "  password  \r\n").unwrap();
        assert_eq!(
            password(Some(file.path())).unwrap().as_deref(),
            Some("  password  ")
        );
    }
    #[test]
    fn only_the_server_resolves_profile_handles() {
        let profiles = [Entry {
            id: 0,
            password: None,
            profile: profile(),
            password_file: Some("/private/test".into()),
        }];
        let mut state = Connection {
            current: None,
            opening: None,
            batch: None,
        };
        assert!(
            state
                .job(Command::Run(Request::Stats, None), &profiles)
                .is_err()
        );
        assert!(state.job(Command::Connect(99), &profiles).is_err());
        let job = state.job(Command::Connect(0), &profiles).unwrap();
        assert!(matches!(
            job,
            Job::Connect {
                login: Login::Server(Some(_), None),
                db: 4,
                read_only: true,
                ssh: Some(_),
                ..
            }
        ));
        let body = serde_json::to_string(state.opening.as_ref().unwrap()).unwrap();
        assert!(body.contains("profile-0/4"));
        for private in ["internal.example", "private-jump", "alice"] {
            assert!(!body.contains(private));
        }
        assert!(serde_json::from_str::<Command>(r#"{"Connect":"redis://elsewhere"}"#).is_err());
        assert!(serde_json::from_str::<Command>(r#"{"Export":["path","data"]}"#).is_err());
    }
    #[test]
    fn read_only_is_enforced_before_dispatch() {
        let mut state = Connection {
            current: Some(profile()),
            opening: None,
            batch: None,
        };
        assert!(state.job(Command::Run(Request::Stats, None), &[]).is_ok());
        assert!(
            state
                .job(Command::Run(Request::Console("GET a".into()), None), &[])
                .is_ok()
        );
        for cmd in [
            Command::Run(Request::Console("SET a b".into()), None),
            Command::Run(Request::Delete { key: "a".into() }, None),
            Command::Batch(vec!["a".into()], bulk::Action::Delete),
        ] {
            assert!(state.job(cmd, &[]).is_err());
        }
    }
}

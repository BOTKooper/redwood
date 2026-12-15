// One authenticated WebSocket owns one desktop worker. Commands cannot supply
// an endpoint, a password, an SSH host or a server-side file path.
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
use std::net::SocketAddr;
use tokio::sync::Notify;

#[derive(Clone, serde::Deserialize)]
struct Entry {
    #[serde(flatten)]
    profile: Profile,
    password_file: Option<PathBuf>,
}

pub(super) fn password(path: Option<&std::path::Path>) -> Result<Option<String>> {
    path.map(|file| {
        let secret = std::fs::read_to_string(file).context("Cannot read server password file")?;
        Ok(secret.trim_end_matches(['\r', '\n']).to_owned())
    })
    .transpose()
}

fn profiles_for_server() -> Result<Vec<Entry>> {
    let Some(path) = std::env::var_os("REDWOOD_SERVER_PROFILES") else {
        return Ok(profiles::saved_profiles()?
            .into_iter()
            .map(|profile| Entry {
                profile,
                password_file: None,
            })
            .collect());
    };
    let entries: Vec<Entry> = serde_json::from_slice(&std::fs::read(path)?)?;
    for entry in &entries {
        let (url, secret) = profiles::split_url(&entry.profile.url)?;
        ensure!(secret.is_none(), "Use password_file for server credentials");
        if let Some(alias) = &entry.profile.ssh {
            crate::tunnel::validate(alias, &url)?;
        }
        if let Some(path) = &entry.password_file {
            ensure!(path.is_absolute(), "password_file must be an absolute path");
        }
    }
    Ok(entries)
}

#[derive(Clone)]
struct Server {
    instance: u128,
    address: SocketAddr,
    owner: Option<u64>,
    profiles: Arc<Vec<Entry>>,
}

fn tailscale(args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("tailscale")
        .args(args)
        .output()
        .context("Run tailscale on the server to bind a tailnet address")?;
    ensure!(
        output.status.success(),
        "Tailscale could not verify the address"
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn owner(ip: std::net::IpAddr) -> Result<u64> {
    let info: serde_json::Value =
        serde_json::from_str(&tailscale(&["whois", "--json", &ip.to_string()])?)?;
    info["UserProfile"]["ID"]
        .as_u64()
        .filter(|id| *id != 0)
        .context("No Tailscale user for this device")
}

fn access(bind: SocketAddr) -> Result<Option<u64>> {
    if bind.ip().is_loopback() {
        return Ok(None);
    }
    let ip = tailscale(&["ip", "-4"])?;
    ensure!(
        ip.trim() == bind.ip().to_string(),
        "Use loopback or this machine's Tailscale IPv4 address"
    );
    Ok(Some(owner(bind.ip())?))
}

async fn authorize(
    Shared(server): Shared<Server>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> HttpResponse {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok());
    let addr = server.address;
    let valid_host = host == Some(addr.to_string().as_str())
        || (addr.ip().is_loopback() && host == Some(format!("localhost:{}", addr.port()).as_str()));
    if !valid_host {
        return StatusCode::FORBIDDEN.into_response();
    }
    let allowed = match server.owner {
        None => peer.ip().is_loopback(),
        Some(user) => tokio::task::spawn_blocking(move || owner(peer.ip()).ok() == Some(user))
            .await
            .unwrap_or(false),
    };
    if !allowed {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

fn asset(name: &str) -> Option<(&'static str, &'static [u8])> {
    include!(concat!(env!("OUT_DIR"), "/assets.rs"))
}

pub fn run() -> Result<()> {
    let mut args = std::env::args().skip(2);
    let bind: SocketAddr = args
        .next()
        .unwrap_or_else(|| "127.0.0.1:8080".into())
        .parse()
        .context("Usage: redwood --serve [127.0.0.1:8080]")?;
    ensure!(
        args.next().is_none(),
        "Usage: redwood --serve [127.0.0.1:8080]"
    );
    let owner = access(bind)?;
    ensure!(
        asset("app_bg.wasm").is_some(),
        "This desktop-only build has no web assets. Run scripts/build-web.sh first."
    );
    let profiles = Arc::new(profiles_for_server()?);
    tokio::runtime::Runtime::new()?.block_on(async move {
        let listener = tokio::net::TcpListener::bind(bind).await?;
        let address = listener.local_addr()?;
        println!("Redwood · {} profiles · http://{address}/", profiles.len());
        let state = Server {
            instance: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos(),
            address,
            profiles,
            owner,
        };
        axum::serve(
            listener,
            router(state).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await?;
        Ok(())
    })
}

fn router(state: Server) -> Router {
    Router::new()
        .route("/profiles", get(catalog))
        .route("/session", get(upgrade))
        .fallback(get(files))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            authorize,
        ))
        .layer(axum::middleware::map_response(
            |mut response: HttpResponse| async move {
                let headers = response.headers_mut();
                headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
                headers.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
                headers.insert(header::X_FRAME_OPTIONS, "DENY".parse().unwrap());
                headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
                response
            },
        ))
        .with_state(state)
}

async fn files(uri: Uri) -> HttpResponse {
    let (mime, bytes): (&str, &[u8]) = match uri.path() {
        "/" => (
            "text/html; charset=utf-8",
            include_bytes!("../../web/index.html"),
        ),
        "/session.js" => ("text/javascript", include_bytes!("../../web/session.js")),
        "/mobile.js" => ("text/javascript", include_bytes!("../../web/mobile.js")),
        "/boot.js" => ("text/javascript", include_bytes!("../../web/boot.js")),
        path => match asset(path.trim_start_matches('/')) {
            Some(data) => data,
            None => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    ([(header::CONTENT_TYPE, mime)], bytes).into_response()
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

async fn catalog(Shared(server): Shared<Server>) -> HttpResponse {
    let mut response = axum::Json(
        server
            .profiles
            .iter()
            .enumerate()
            .map(|(n, p)| public_profile(n, &p.profile))
            .collect::<Vec<_>>(),
    )
    .into_response();
    response.headers_mut().insert(
        "x-redwood-instance",
        server.instance.to_string().parse().unwrap(),
    );
    response
}

async fn upgrade(
    uri: Uri,
    Shared(server): Shared<Server>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> HttpResponse {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let origin = headers.get(header::ORIGIN).and_then(|h| h.to_str().ok());
    // A profile index is meaningful only in the process that issued it.
    if uri.query() != Some(format!("instance={}", server.instance).as_str())
        || host.is_none()
        || origin.and_then(|o| {
            o.strip_prefix("http://")
                .or_else(|| o.strip_prefix("https://"))
        }) != host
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
            let entry = profiles.get(n).context("Unknown server")?;
            let p = &entry.profile;
            let public = public_profile(n, p);
            let db = url::Url::parse(&public.url)?
                .path()
                .trim_matches('/')
                .parse()?;
            self.opening = Some(public);
            return Ok(Job::Connect {
                login: Login::Server(entry.password_file.clone()),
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
    let mut pending = 0usize;
    let mut updates = tokio::time::interval(Duration::from_millis(150));
    updates.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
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
                match state.job(cmd, &server.profiles) {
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
    fn headless_login_uses_only_explicit_files() {
        assert_eq!(password(None).unwrap(), None);
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "  password  \r\n").unwrap();
        assert_eq!(
            password(Some(file.path())).unwrap().as_deref(),
            Some("  password  ")
        );
        assert_eq!(access("127.0.0.1:8080".parse().unwrap()).unwrap(), None);
    }
    #[test]
    fn only_the_server_resolves_profile_handles() {
        let profiles = [Entry {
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
                login: Login::Server(Some(_)),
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

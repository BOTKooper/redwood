// Handles belong to one process. Editing a connection retires its handle,
// so a delayed command or reconnect can never switch Redis destinations.
use super::*;
use std::fs;
use tokio::sync::watch;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Entry {
    #[serde(skip)]
    pub id: usize,
    #[serde(flatten)]
    pub profile: Profile,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password_file: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

pub(super) struct Catalog {
    pub entries: watch::Sender<Vec<Entry>>,
    writer: Mutex<Writer>,
}

struct Writer {
    path: PathBuf,
    previous: Option<blake3::Hash>,
    next: usize,
}

impl Catalog {
    pub fn open() -> Result<Self> {
        let (path, seed) = match (
            std::env::var_os("REDWOOD_SERVER_PROFILES"),
            std::env::var_os("REDWOOD_DATA_DIR"),
        ) {
            (Some(path), _) => (PathBuf::from(path), None),
            (_, Some(dir)) => (PathBuf::from(dir).join("connections.json"), None),
            (None, None) => {
                let desktop = profiles::location()?;
                (
                    desktop.with_file_name("server-connections.json"),
                    Some(desktop),
                )
            }
        };
        let mut data = read(&path)?;
        let previous = data.as_deref().map(blake3::hash);
        // Keep desktop profiles and credentials independent after the first save.
        if data.is_none()
            && let Some(seed) = seed
        {
            data = read(&seed)?;
        }
        let mut entries: Vec<Entry> = serde_json::from_slice(data.as_deref().unwrap_or(b"[]"))?;
        for (id, entry) in entries.iter_mut().enumerate() {
            entry.id = id;
            let (url, secret) = profiles::split_url(&entry.profile.url)?;
            ensure!(
                secret.is_none(),
                "Remove embedded passwords from Redis URLs"
            );
            if let Some(alias) = &entry.profile.ssh {
                crate::tunnel::validate(alias, &url)?;
            }
            if let Some(path) = &entry.password_file {
                ensure!(path.is_absolute(), "password_file must be an absolute path");
                ensure!(entry.password.is_none(), "Choose one password source");
            }
        }
        let next = entries.len();
        Ok(Self {
            entries: watch::channel(entries).0,
            writer: Mutex::new(Writer {
                path,
                previous,
                next,
            }),
        })
    }

    fn change(&self, id: Option<usize>, edit: Option<Edit>) -> ApiResult<axum::Json<Update>> {
        let mut writer = self.writer.lock().unwrap();
        let mut entries = self.entries.borrow().clone();
        let index = match id {
            Some(id) => entries.iter().position(|e| e.id == id).ok_or_else(stale)?,
            None => entries.len(),
        };
        let saved = if let Some(edit) = edit {
            let entry = edit
                .prepare(writer.next, entries.get(index))
                .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            if entries
                .iter()
                .any(|e| Some(e.id) != id && e.profile.name == entry.profile.name)
            {
                return Err((
                    StatusCode::CONFLICT,
                    "A connection already has this name.".into(),
                ));
            }
            if index == entries.len() {
                entries.push(entry);
            } else {
                entries[index] = entry;
            }
            Some(index)
        } else {
            entries.remove(index);
            None
        };
        writer.save(&entries).map_err(|e| {
            eprintln!("Cannot save server connections: {e:#}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Cannot save connections. Check the server log.".into(),
            )
        })?;
        writer.next += 1;
        let profiles = public_list(&entries);
        self.entries.send_replace(entries);
        Ok(axum::Json(Update { profiles, saved }))
    }
}

fn read(path: &std::path::Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

impl Writer {
    fn save(&mut self, entries: &[Entry]) -> Result<()> {
        let dir = self.path.parent().context("Missing profile directory")?;
        fs::create_dir_all(dir)?;
        ensure!(
            read(&self.path)?.as_deref().map(blake3::hash) == self.previous,
            "Connections changed on disk. Restart Redwood to load them."
        );
        let data = serde_json::to_vec_pretty(entries)?;
        // NamedTempFile creates a private (0600) file in the same directory.
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&data)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.path)?;
        self.previous = Some(blake3::hash(&data));
        Ok(())
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edit {
    name: String,
    url: String,
    ssh: Option<String>,
    read_only: bool,
    password: Option<String>,
    #[serde(default)]
    forget: bool,
}

impl Edit {
    fn prepare(self, id: usize, old: Option<&Entry>) -> Result<Entry> {
        let (url, embedded) = profiles::split_url(&self.url)?;
        let ssh = self
            .ssh
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if let Some(alias) = &ssh {
            crate::tunnel::validate(alias, &url)?;
        }
        let name = self.name.trim();
        let profile = Profile {
            name: if name.is_empty() {
                url.host_str().unwrap()
            } else {
                name
            }
            .to_owned(),
            url: url.into(),
            ssh,
            read_only: self.read_only,
        };
        let password = self.password.filter(|s| !s.is_empty());
        ensure!(
            embedded.is_none() || password.is_none(),
            "Supply the password only once."
        );
        let mut password = password.or(embedded);
        let mut password_file = None;
        if password.is_none()
            && !self.forget
            && let Some(old) = old
        {
            ensure!(
                (old.password.is_none() && old.password_file.is_none())
                    || credentials::same_server(&old.profile, &profile),
                "The endpoint changed. Enter a new password or forget the saved one."
            );
            password.clone_from(&old.password);
            password_file.clone_from(&old.password_file);
        }
        Ok(Entry {
            id,
            profile,
            password,
            password_file,
        })
    }
}

fn public_list(entries: &[Entry]) -> Vec<Profile> {
    entries
        .iter()
        .map(|e| public_profile(e.id, &e.profile))
        .collect()
}

pub(super) async fn list(Shared(server): Shared<Server>) -> HttpResponse {
    let mut response = axum::Json(public_list(&server.catalog.entries.borrow())).into_response();
    response
        .headers_mut()
        .insert("x-redwood-instance", server.instance.parse().unwrap());
    response
}

type ApiResult<T> = Result<T, (StatusCode, String)>;
fn stale() -> (StatusCode, String) {
    (
        StatusCode::CONFLICT,
        "This connection changed. Reload Redwood.".into(),
    )
}

pub(super) async fn detail(
    Shared(server): Shared<Server>,
    axum::extract::Path(id): axum::extract::Path<usize>,
) -> ApiResult<axum::Json<serde_json::Value>> {
    let entries = server.catalog.entries.borrow();
    let entry = entries.iter().find(|e| e.id == id).ok_or_else(stale)?;
    Ok(axum::Json(serde_json::json!({
        "profile": entry.profile,
        "has_password": entry.password.is_some() || entry.password_file.is_some(),
    })))
}

#[derive(serde::Serialize)]
pub(super) struct Update {
    profiles: Vec<Profile>,
    saved: Option<usize>,
}

pub(super) async fn save(
    Shared(server): Shared<Server>,
    id: Option<axum::extract::Path<usize>>,
    body: Result<axum::Json<Edit>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<axum::Json<Update>> {
    let edit = body.map_err(|_| (StatusCode::BAD_REQUEST, "Invalid connection data.".into()))?;
    change(server, id.map(|p| p.0), Some(edit.0)).await
}

pub(super) async fn remove(
    Shared(server): Shared<Server>,
    axum::extract::Path(id): axum::extract::Path<usize>,
) -> ApiResult<axum::Json<Update>> {
    change(server, Some(id), None).await
}

async fn change(
    server: Server,
    id: Option<usize>,
    edit: Option<Edit>,
) -> ApiResult<axum::Json<Update>> {
    tokio::task::spawn_blocking(move || server.catalog.change(id, edit))
        .await
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not save connections.".into(),
            )
        })?
}

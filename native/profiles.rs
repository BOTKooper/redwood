use super::*;
use anyhow::{Context, Result, bail, ensure};
use redis::IntoConnectionInfo;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use url::Url;

const LOCAL: &str = "redis://127.0.0.1:6379/0";

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
}

pub struct Profiles {
    pub saved: Vec<Profile>,
    pub selected: Option<usize>,
    name: TextEdit,
    endpoint: TextEdit,
    password: TextEdit,
    ssh: TextEdit,
    read_only: bool,
    password_for: String,
    stored: Option<(Profile, credentials::Store)>,
    confirming: bool,
    file: Result<PathBuf, String>,
}

fn location() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    profile_path(home.as_deref(), config.as_deref())
}

fn profile_path(home: Option<&Path>, config: Option<&Path>) -> Result<PathBuf> {
    let home = home.filter(|p| !p.as_os_str().is_empty());
    let missing = "No home directory for saved connections";
    if cfg!(target_os = "macos") {
        return Ok(home
            .context(missing)?
            .join("Library/Application Support/Redwood/connections.json"));
    }

    // Keep an existing HOME file in use even when the session sets a custom
    // XDG directory. Otherwise XDG is the destination for both reads and saves.
    let default = home.map(|h| h.join(".config/redwood/connections.json"));
    let Some(dir) = config.filter(|p| p.is_absolute()) else {
        return default.context(missing);
    };
    if let Some(path) = default
        && path
            .try_exists()
            .with_context(|| format!("Cannot check {}", path.display()))?
    {
        return Ok(path);
    }
    Ok(dir.join("redwood/connections.json"))
}

fn read_profiles(path: &Path) -> Result<Vec<Profile>> {
    match fs::read(path) {
        Ok(data) => {
            let profiles: Vec<Profile> = serde_json::from_slice(&data)
                .with_context(|| format!("Cannot read {}", path.display()))?;
            for profile in &profiles {
                let (url, secret) = split_url(&profile.url)
                    .with_context(|| format!("Invalid connection in {}", path.display()))?;
                if let Some(ssh) = &profile.ssh {
                    crate::tunnel::validate(ssh, &url)
                        .context("Invalid SSH settings in saved connections")?;
                }
                ensure!(
                    secret.is_none(),
                    "Remove embedded passwords from {}",
                    path.display()
                );
            }
            Ok(profiles)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn write_profiles(path: &Path, saved: &[Profile]) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec_pretty(saved)?)?;
    fs::rename(tmp, path)?;
    Ok(())
}

impl Default for Profiles {
    fn default() -> Self {
        Self::open(location())
    }
}

impl Profiles {
    fn open(path: Result<PathBuf>) -> Self {
        // Keep the startup choice for the whole session, including the first
        // save. A failed load must never turn into an empty, writable list.
        let (saved, file) = match path.and_then(|p| Ok((read_profiles(&p)?, p))) {
            Ok((profiles, path)) => (profiles, Ok(path)),
            Err(e) => (Vec::new(), Err(e.to_string())),
        };
        Self {
            saved,
            file,
            selected: None,
            name: TextEdit::new("Local Redis"),
            endpoint: TextEdit::new(LOCAL),
            password: TextEdit::new("").secure(),
            ssh: TextEdit::default(),
            read_only: false,
            password_for: String::new(),
            stored: None,
            confirming: false,
        }
    }
}

// Use the same decoder as the client so pasted credentials round-trip exactly.
pub(super) fn split_url(raw: &str) -> Result<(Url, Option<String>)> {
    let raw = raw.trim();
    ensure!(
        !raw.chars().any(char::is_control),
        "Enter a single Redis URL"
    );
    let mut url = Url::parse(raw).context("Enter a Redis URL with a host and optional port")?;
    ensure!(
        !url.scheme().contains("cluster") && !url.host_str().is_some_and(|host| host.contains(',')),
        "Use one redis:// or rediss:// address. Cluster discovery starts from that server."
    );
    ensure!(
        matches!(url.scheme(), "redis" | "rediss"),
        "Use redis:// or rediss:// for TLS"
    );
    ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "Remove query parameters and fragments from the Redis URL"
    );
    // Validate before path normalization. URL parsers otherwise silently turn "/2/.." into db0.
    let (_, address) = raw
        .split_once("://")
        .context("Enter a Redis URL with a host")?;
    let (authority, database) = address.split_once('/').unwrap_or((address, ""));
    ensure!(
        url.host_str().is_some_and(|s| !s.is_empty()),
        "Enter a Redis hostname"
    );
    ensure!(
        !authority.ends_with(':') && url.port() != Some(0),
        "Enter a port between 1 and 65535"
    );
    ensure!(
        database.bytes().all(|b| b.is_ascii_digit()),
        "Use a single database number after the host, such as /0"
    );
    let info = url
        .clone()
        .into_connection_info()
        .context("Check the Redis host, port and database number")?;
    ensure!(info.redis.db >= 0, "Enter a nonnegative database number");
    url.set_password(None)
        .map_err(|_| anyhow::anyhow!("Invalid Redis host"))?;
    Ok((url, info.redis.password))
}

pub(super) fn with_password(mut url: Url, password: &str) -> Result<String> {
    if !password.is_empty() {
        // set_password percent-encodes delimiters, but preserves existing % escapes.
        url.set_password(Some(&password.replace('%', "%25")))
            .map_err(|_| anyhow::anyhow!("Invalid Redis host"))?;
    }
    Ok(url.into())
}

impl Profiles {
    pub fn editing(&self, entry: &Profile) -> bool {
        entry.name == self.name.text
            && entry.url == self.endpoint.text
            && entry.read_only == self.read_only
            && entry.ssh == self.ssh()
    }
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    pub fn ssh(&self) -> Option<String> {
        let target = self.ssh.text.trim();
        (!target.is_empty()).then(|| target.to_string())
    }

    pub fn clear_secret(&mut self) {
        self.password.clear();
        self.password_for.clear();
        // Clear credentials that may have been typed rather than pasted.
        if self.endpoint.text.contains('@') {
            let redacted = split_url(&self.endpoint.text)
                .map(|(url, _)| url.to_string())
                .unwrap_or_default();
            self.endpoint.replace_text(redacted);
        }
    }

    pub fn select(&mut self, index: usize) {
        if let Some(profile) = self.saved.get(index).cloned() {
            self.load(&profile, Some(index))
        }
    }
    pub fn load(&mut self, profile: &Profile, index: Option<usize>) {
        self.name.replace_text(&profile.name);
        self.endpoint.replace_text(&profile.url);
        self.password.clear();
        self.password_for.clear();
        self.read_only = profile.read_only;
        self.ssh
            .replace_text(profile.ssh.as_deref().unwrap_or_default());
        self.stored = credentials::stored(profile)
            .ok()
            .flatten()
            .map(|store| (profile.clone(), store));
        self.selected = index;
        self.confirming = false;
    }

    pub fn new_profile(&mut self) {
        self.stored = None;
        self.selected = None;
        self.name.replace_text("Local Redis");
        self.endpoint.replace_text(LOCAL);
        self.clear_secret();
        self.ssh.clear();
        self.read_only = false;
        self.confirming = false;
    }

    fn import(&mut self, raw: &str) -> Result<()> {
        let (url, password) = split_url(raw)?;
        self.password_for = url.to_string();
        self.endpoint.replace_text(url.as_str());
        self.password.replace_text(password.unwrap_or_default());
        self.confirming = false;
        if self.selected.is_none()
            && self.name.text == "Local Redis"
            && url.host_str() != Some("127.0.0.1")
        {
            self.name.replace_text(url.host_str().unwrap_or_default());
        }
        Ok(())
    }

    fn toggle_tls(&mut self) -> Result<()> {
        let (mut url, password) = split_url(&self.endpoint.text)?;
        let scheme = if url.scheme() == "redis" {
            "rediss"
        } else {
            "redis"
        };
        ensure!(
            scheme != "rediss" || self.ssh().is_none(),
            "TLS over SSH is not supported. Clear the SSH host to use direct TLS."
        );
        url.set_scheme(scheme)
            .map_err(|_| anyhow::anyhow!("Cannot change URL scheme"))?;
        if let Some(secret) = password {
            self.password.replace_text(secret);
        } else if self.password_for != self.endpoint.text {
            self.password.clear();
        }
        self.endpoint.replace_text(url.as_str());
        self.password_for = url.into();
        self.confirming = false;
        Ok(())
    }

    fn prepare(&mut self) -> Result<(Profile, Url)> {
        let (url, password) = split_url(&self.endpoint.text)?;
        if let Some(password) = password {
            self.password_for = url.to_string();
            self.password.replace_text(password);
            self.endpoint.replace_text(url.as_str());
        }
        ensure!(
            self.password.text.is_empty() || self.password_for == self.endpoint.text,
            "Re-enter the password for this server"
        );
        let ssh = self.ssh();
        if let Some(host) = &ssh {
            crate::tunnel::validate(host, &url)?;
        }
        let name = self.name.text.trim();
        let name = if name.is_empty() {
            url.host_str().unwrap_or_default()
        } else {
            name
        };
        Ok((
            Profile {
                name: name.to_owned(),
                url: url.to_string(),
                read_only: self.read_only,
                ssh,
            },
            url,
        ))
    }

    fn persist(&mut self, remove: bool) -> Result<()> {
        let path = match &self.file {
            Ok(path) => path.clone(),
            Err(err) => bail!("{err}. Fix the connections file before saving."),
        };
        let mut next = self.saved.clone();
        let index = self.selected.unwrap_or(next.len());
        let previous = next.get(index).cloned();
        if remove {
            ensure!(index < next.len(), "Select a connection to remove");
            next.remove(index);
        } else {
            let (entry, _) = self.prepare()?;
            ensure!(
                !next
                    .iter()
                    .enumerate()
                    .any(|(i, item)| i != index && item.name == entry.name),
                "A saved connection already has this name"
            );
            if !self.password.text.is_empty() {
                credentials::save(&entry, &self.password.text)?;
            } else if let Some(old) = &previous
                && old.name != entry.name
                && credentials::same_server(old, &entry)
                && let Some(password) = credentials::get(old)?
            {
                credentials::save(&entry, &password)?;
            }
            self.name.replace_text(&entry.name);
            self.endpoint.replace_text(&entry.url);
            self.password_for.clone_from(&entry.url);
            if index == next.len() {
                next.push(entry)
            } else {
                next[index] = entry
            }
        }
        write_profiles(&path, &next).context("Could not save connections")?;
        let cleanup = if let Some(old) = previous
            && (remove
                || old.name != next[index].name
                || !credentials::same_server(&old, &next[index]))
        {
            credentials::forget(&old)
        } else {
            Ok(())
        };
        self.saved = next;
        if remove {
            self.new_profile()
        } else {
            self.select(index);
        }
        cleanup.context("Profile updated, but the previous password could not be removed")
    }
    pub fn connected(&mut self, profile: &Profile) {
        self.clear_secret();
        self.stored = credentials::stored(profile)
            .ok()
            .flatten()
            .map(|store| (profile.clone(), store));
    }
}

pub fn store_from_stdin() -> Result<()> {
    use std::io::{IsTerminal, Read};
    let name = std::env::args()
        .nth(2)
        .context("Supply a saved profile name")?;
    let profile = read_profiles(&location()?)?
        .into_iter()
        .find(|p| p.name == name)
        .context("Unknown saved connection")?;
    let mut password = String::new();
    ensure!(
        !std::io::stdin().is_terminal(),
        "Pipe the password through standard input"
    );
    std::io::stdin().read_to_string(&mut password)?;
    if password.ends_with('\n') {
        password.pop();
        if password.ends_with('\r') {
            password.pop();
        }
    }
    let store = credentials::save(&profile, &password)?;
    ensure!(
        credentials::get(&profile)?.as_deref() == Some(password.as_str()),
        "Password verification failed"
    );
    println!("Saved and verified in {}", store.label());
    Ok(())
}

pub(super) fn connect(s: &mut State) {
    if s.busy {
        return;
    }
    let p = &mut s.profiles;
    match p
        .prepare()
        .and_then(|(entry, url)| Ok((entry.name, with_password(url, &p.password.text)?)))
    {
        Ok((name, url)) => s.connect(name, url),
        Err(e) => s.error = Some(e.to_string()),
    }
}

fn field(title: &str, control: El, hint: &str) -> El {
    let mut right = col().grow(1.).min_w(0.).gap(6.).child(control);
    if !hint.is_empty() {
        right = right.child(label(hint, 12., MUTED).w_full().wrap())
    }
    row()
        .w_full()
        .items_start()
        .child(label(title, 13., FG).w(112.).pt(6.))
        .child(right)
}

fn toggle(key: &str, title: &str, enabled: bool, f: impl Fn(&mut State) + 'static) -> El {
    let track = row()
        .size(30., 18.)
        .radius(9.)
        .fill(if enabled { ACCENT } else { LINE })
        .child(
            el().size(14., 14.)
                .radius(7.)
                .fill(Color::WHITE)
                .absolute(if enabled { 14. } else { 2. }, 2.),
        );
    interactive(
        row()
            .key(key)
            .self_start()
            .gap(9.)
            .items_center()
            .h(28.)
            .px(4.)
            .radius(4.)
            .role("switch")
            .label(title)
            .checked(enabled)
            .on_press(f),
    )
    .child(track)
    .child(label(title, 13., FG))
}

pub fn view(s: &State, _: &mut Cx<State>) -> El {
    let p = &s.profiles;
    let title = if p.selected.is_some() {
        "Connection settings"
    } else {
        "New connection"
    };
    let name = input("profile-name", &p.name, "Connection name", |s| {
        &mut s.profiles.name
    })
    .label("Connection name")
    .on_submit(|s: &mut State, _| connect(s));
    let url = input(
        "profile-url",
        &p.endpoint,
        "redis://user@host:6379/0",
        |s| &mut s.profiles.endpoint,
    )
    .label("Redis URL")
    .required(true)
    .font(tok::TextStyle::new(13., 430.).mono())
    .on_input_paste(|s: &mut State, data, _| {
        if !data.text().contains("://") {
            return false;
        }
        s.error = s.profiles.import(data.text()).err().map(|e| e.to_string());
        true
    })
    .on_input_change(|s: &mut State, _| {
        // Rune also emits a change after our paste handler updates the endpoint.
        if s.profiles.password_for != s.profiles.endpoint.text {
            s.profiles.password.clear();
        }
        s.profiles.confirming = false;
    })
    .on_submit(|s: &mut State, _| connect(s));
    let saved_credentials = p
        .stored
        .as_ref()
        .filter(|(entry, _)| {
            entry.url == p.endpoint.text && entry.ssh == p.ssh() && entry.name == p.name.text
        })
        .map(|(_, store)| *store);
    let password = input(
        "profile-password",
        &p.password,
        if saved_credentials.is_some() {
            "Saved · type to replace"
        } else {
            "Optional"
        },
        |s| &mut s.profiles.password,
    )
    .secure()
    .label("Password")
    .on_input_change(|s: &mut State, _| {
        s.profiles
            .password_for
            .clone_from(&s.profiles.endpoint.text);
    })
    .on_submit(|s: &mut State, _| connect(s));
    let ssh = input(
        "profile-ssh",
        &p.ssh,
        "Optional SSH alias or user@host",
        |s| &mut s.profiles.ssh,
    )
    .label("SSH host")
    .font(tok::TextStyle::new(13., 430.).mono())
    .on_input_change(|s: &mut State, _| {
        // A different jump host can send the same Redis URL to a different server.
        s.profiles.password.clear();
        s.profiles.password_for.clear();
        s.profiles.confirming = false;
    })
    .on_submit(|s: &mut State, _| connect(s));
    let mut password_row = row()
        .w_full()
        .gap(8.)
        .items_center()
        .child(password.w(0.).min_w(0.).grow(1.));
    if saved_credentials.is_some() {
        password_row = password_row.child(
            button("Forget", |s| {
                let p = &mut s.profiles;
                if let Some((entry, _)) = &p.stored {
                    match credentials::forget(entry) {
                        Ok(()) => {
                            p.clear_secret();
                            p.stored = None;
                            s.error = None;
                        }
                        Err(e) => s.error = Some(format!("{e:#}")),
                    }
                }
            })
            .key("forget-password"),
        );
    }
    let hint = match saved_credentials {
        Some(store) => format!("Saved in {}. Connect uses it automatically.", store.label()),
        None => {
            if cfg!(target_os = "macos") {
                "Save or connect to remember this password in Keychain.".into()
            } else {
                "Uses the system keyring when available, otherwise a private plaintext file.".into()
            }
        }
    };
    let saved = p
        .selected
        .and_then(|i| p.saved.get(i))
        .is_some_and(|entry| p.editing(entry));
    let mut actions = row().w_full().gap(8.).center_y();
    if p.confirming {
        actions = actions
            .child(label("Remove this saved connection?", 13., FG))
            .child(spacer())
            .child(button("Cancel", |s| s.profiles.confirming = false))
            .child(danger("Remove", |s| {
                s.error = s.profiles.persist(true).err().map(|e| format!("{e:#}"))
            }));
    } else {
        if p.selected.is_some() {
            actions = actions.child(danger("Remove…", |s| s.profiles.confirming = true));
        }
        actions = actions.child(spacer());
        if !saved || !p.password.text.is_empty() {
            actions = actions.child(
                button(
                    if p.selected.is_some() {
                        "Save changes"
                    } else {
                        "Save"
                    },
                    |s| s.error = s.profiles.persist(false).err().map(|e| format!("{e:#}")),
                )
                .key("profile-save"),
            );
        }
        actions = actions.child(
            primary(
                if s.busy {
                    "Connecting…"
                } else if saved
                    && p.selected.and_then(|i| p.saved.get(i)) == s.active_profile.as_ref()
                {
                    "Reconnect"
                } else if saved
                    && p.password.text.is_empty()
                    && s.parked.iter().any(|session| {
                        session.active_profile.as_ref() == p.selected.and_then(|i| p.saved.get(i))
                    })
                {
                    "Resume"
                } else {
                    "Connect"
                },
                connect,
            )
            .key("profile-connect")
            .disabled(s.busy),
        );
    }
    let tls = p
        .endpoint
        .text
        .trim()
        .split_once("://")
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("rediss"));
    let encryption = toggle("profile-tls", "Use TLS", tls, |s| {
        s.error = s.profiles.toggle_tls().err().map(|e| e.to_string());
    });
    let readonly = toggle("profile-read-only", "Read only", p.read_only, |s| {
        s.profiles.read_only = !s.profiles.read_only;
        s.profiles.confirming = false;
    });
    let mut header = row()
        .w_full()
        .h(52.)
        .px(20.)
        .items_center()
        .border_sides([0., 0., 1., 0.], LINE)
        .child(bold(title, 16., FG).role("heading").level(1));
    if !s.url.is_empty() {
        header = header.child(spacer()).child(
            button("Done", |_| {})
                .key("close-settings")
                .on_press(State::close_settings),
        );
    }
    let mut form = col()
        .w_full()
        .max_w(722.)
        .padding(20.)
        .gap(13.)
        .child(field("Name", name, ""))
        .child(field(
            "Redis URL",
            url,
            "Paste a Redis URL. For ACL users, include user@ before the host.",
        ))
        .child(field(
            "SSH host",
            ssh,
            "OpenSSH uses your agent and known hosts. Redis connects from this host.",
        ))
        .child(field("Password", password_row, &hint))
        .child(el().h(1.).w_full().fill(LINE))
        .child(field(
            "Transport",
            encryption,
            if p.ssh().is_some() {
                if tls {
                    "TLS over SSH is unavailable. Use one transport."
                } else {
                    "SSH encrypts traffic up to the SSH host."
                }
            } else if tls {
                "TLS uses the system trust store."
            } else {
                "The connection is unencrypted."
            },
        ))
        .child(field(
            "Access",
            readonly,
            "Block edits and restrict console commands for this connection.",
        ));
    if let Err(err) = &p.file {
        form = form.child(label(err, 12., RED).role("alert").w_full().wrap());
    }
    let footer = col()
        .w_full()
        .px(20.)
        .py(12.)
        .border_sides([1., 0., 0., 0.], LINE)
        .child(actions);
    let editor = col()
        .w_full()
        .h_full()
        .fill(PANEL)
        .child(header)
        .child(
            col()
                .key("profile-fields")
                .w_full()
                .grow(1.)
                .min_h(0.)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(form),
        )
        .child(footer);
    if s.busy { editor.inert() } else { editor }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_connections_use_the_platform_config_directory() -> Result<()> {
        let home = tempfile::tempdir()?;
        let home = home.path();
        let custom = home.join("custom");
        if cfg!(target_os = "macos") {
            assert_eq!(
                profile_path(Some(home), Some(&custom))?,
                home.join("Library/Application Support/Redwood/connections.json")
            );
        } else {
            assert_eq!(
                profile_path(None, Some(&custom))?,
                custom.join("redwood/connections.json")
            );
            for config in [None, Some(Path::new("")), Some(Path::new("relative"))] {
                assert_eq!(
                    profile_path(Some(home), config)?,
                    home.join(".config/redwood/connections.json")
                );
            }
        }
        assert!(profile_path(None, None).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn existing_home_file_wins_and_saves_stay_in_the_file_opened_at_startup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let config = home.join("custom config");
        let default = home.join(".config/redwood/connections.json");
        let xdg = config.join("redwood/connections.json");
        let open = || Profiles::open(profile_path(Some(home), Some(&config)));

        // Neither exists. A first save goes to XDG.
        let mut profiles = open();
        assert!(profiles.saved.is_empty());
        profiles.name.replace_text("Custom");
        profiles.persist(false)?;
        assert!(!default.exists());
        assert_eq!(read_profiles(&xdg)?[0].name, "Custom");

        // Only XDG exists at startup. A HOME file appearing later must not
        // redirect the open session's edits.
        let mut profiles = open();
        assert_eq!(profiles.saved[0].name, "Custom");
        fs::create_dir_all(default.parent().unwrap())?;
        let original = r#"[{"name":"Home","url":"redis://localhost/0"}]"#;
        fs::write(&default, original)?;
        profiles.select(0);
        profiles.read_only = true;
        profiles.persist(false)?;
        assert!(read_profiles(&xdg)?[0].read_only);
        assert_eq!(fs::read_to_string(&default)?, original);

        // Both exist on restart. Only HOME is read and written.
        let untouched = fs::read(&xdg)?;
        let mut profiles = open();
        assert_eq!(profiles.saved[0].name, "Home");
        profiles.select(0);
        profiles.read_only = true;
        profiles.persist(false)?;
        assert!(read_profiles(&default)?[0].read_only);
        assert_eq!(fs::read(&xdg)?, untouched);

        fs::write(&default, "[]")?;
        assert!(open().saved.is_empty());
        fs::write(&default, "invalid")?;
        assert!(open().persist(false).is_err());
        assert_eq!(fs::read_to_string(&default)?, "invalid");
        assert_eq!(fs::read(&xdg)?, untouched);
        Ok(())
    }

    #[test]
    fn home_profiles_stay_in_place_when_xdg_is_enabled() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let config = home.join("xdg");
        let default = profile_path(Some(home), None)?;
        Profiles::open(Ok(default.clone())).persist(false)?;
        assert!(default.is_file());
        let mut profiles = Profiles::open(profile_path(Some(home), Some(&config)));
        profiles.select(0);
        profiles.read_only = true;
        profiles.persist(false)?;
        assert!(read_profiles(&default)?[0].read_only);
        assert!(!config.exists());
        Ok(())
    }

    #[test]
    fn credentials_are_removed_and_round_trip() {
        let (endpoint, password) =
            split_url("rediss://alice:abc%40%2523%3A%23@localhost:6380/2").unwrap();
        assert_eq!(endpoint.as_str(), "rediss://alice@localhost:6380/2");
        assert_eq!(password.as_deref(), Some("abc@%23:#"));
        let url = with_password(endpoint, password.as_deref().unwrap()).unwrap();
        assert_eq!(split_url(&url).unwrap().1, password);
        let (endpoint, _) = split_url("redis://:secret@localhost").unwrap();
        assert_eq!(endpoint.as_str(), "redis://localhost");
    }

    #[test]
    fn rejects_invalid_and_insecure_urls() {
        for raw in [
            "redis://host/-1",
            "redis://host/+1",
            "redis://host//1",
            "redis://host/1/2",
            "redis://host/1/..",
            "redis://host/%2E%2e",
            "redis://host/5/",
            "redis://host:0/1",
            "redis://host:/1",
            "redis:///3",
            "redis://host/99999999999999999999999999",
            "redis://host/1\nredis://other/2",
            "http://host",
            "redis://host?pass=pw",
            "rediss://host/#insecure",
        ] {
            assert!(split_url(raw).is_err());
        }
    }

    #[test]
    fn old_settings_remain_writable_and_new_settings_omit_secrets() {
        let old: Profile =
            serde_json::from_str(r#"{"name":"Old","url":"redis://host/2"}"#).unwrap();
        assert!(!old.read_only);
        let mut p = Profiles {
            saved: vec![old],
            ..Default::default()
        };
        p.import("redis://alice:hello%23%40world@host:6379/2")
            .unwrap();
        p.read_only = true;
        p.toggle_tls().unwrap();
        let (entry, url) = p.prepare().unwrap();
        assert_eq!(url.as_str(), "rediss://alice@host:6379/2");
        assert_eq!(p.password.text, "hello#@world");
        let text = serde_json::to_string(&entry).unwrap();
        assert!(!text.contains("hello"));
        assert!(serde_json::from_str::<Profile>(&text).unwrap().read_only);
        p.select(0);
        assert!(p.password.text.is_empty());
        assert!(!p.read_only());
        p.import("redis://:password@host/2").unwrap();
        p.clear_secret();
        assert!(p.password.text.is_empty());
        assert!(p.password_for.is_empty());
        assert_eq!(p.endpoint.text, "redis://host/2");
    }
    #[test]
    fn changing_the_endpoint_cannot_forward_an_old_password() {
        let mut p = Profiles::default();
        p.import("rediss://account:secret@localhost/4").unwrap();
        p.endpoint.replace_text("rediss://server/4");
        assert!(p.prepare().is_err());
        p.toggle_tls().unwrap();
        assert!(p.password.text.is_empty());
        p.clear_secret();
        assert!(p.prepare().is_ok());
    }

    #[test]
    fn ssh_settings_round_trip_without_passwords() {
        let mut p = Profiles::default();
        p.ssh.replace_text("alice@jump");
        p.import("redis://:secret@localhost/4").unwrap();
        let (entry, _) = p.prepare().unwrap();
        let encoded = serde_json::to_string(&entry).unwrap();
        assert!(!encoded.contains("secret"));
        p.saved = vec![serde_json::from_str(&encoded).unwrap()];
        p.new_profile();
        assert!(p.ssh().is_none());
        p.select(0);
        assert_eq!(p.ssh().as_deref(), Some("alice@jump"));
        assert!(p.password.text.is_empty());
        assert!(p.toggle_tls().is_err());
        p.import("rediss://server/2").unwrap();
        assert!(p.prepare().is_err());
        p.import("redis://server/2").unwrap();
        p.ssh.replace_text("alice:secret@jump");
        assert!(p.prepare().is_err());
        assert!(split_url("redis+cluster://example/2").is_err());
    }
}

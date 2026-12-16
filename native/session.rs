// Each open server owns a worker, its Redis sockets and its optional SSH tunnel. A SELECT is committed
// to the UI only after Redis accepts it and the target tree is ready.
use super::*;
#[cfg(not(target_arch = "wasm32"))]
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Mutex;
#[cfg(not(target_arch = "wasm32"))]
type TunnelGuard = Arc<Mutex<Option<tunnel::Tunnel>>>;

#[cfg(not(target_arch = "wasm32"))]
fn export(path: PathBuf, value: String) -> anyhow::Result<Event> {
    let mut file = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| anyhow::anyhow!("Missing directory"))?,
    )?;
    file.write_all(&protocol::bytes(&value)?)?;
    file.persist(&path)?;
    Ok(Event::Exported(format!(
        "Saved {}",
        path.file_name().unwrap_or_default().to_string_lossy()
    )))
}

#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::Sender;
use std::sync::mpsc::{self, Receiver};

enum Login {
    Desktop,
    #[cfg(not(target_arch = "wasm32"))]
    Server(Option<PathBuf>, Option<String>),
}

// The browser forwards only the profile handle and never creates file jobs.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
enum Job {
    Connect {
        login: Login,
        name: String,
        url: String,
        db: i64,
        read_only: bool,
        ssh: Option<String>,
    },
    Select(i64, bool),
    Run(Request, Option<String>),
    Batch(Vec<String>, bulk::Action, Arc<bulk::Progress>),
    Export(PathBuf, String),
    Disconnect,
}
#[cfg(not(target_arch = "wasm32"))]
pub struct Worker {
    wake: rune::Waker,
    jobs: Sender<Job>,
    tunnel: TunnelGuard,
    replies: Receiver<Result<Event, String>>,
}
#[cfg(target_arch = "wasm32")]
mod remote;
#[cfg(not(target_arch = "wasm32"))]
pub mod server;
#[cfg(target_arch = "wasm32")]
pub use remote::Worker;

#[derive(serde::Serialize, serde::Deserialize)]
enum Command {
    Connect(usize),
    Select(i64, bool),
    Run(Request, Option<String>),
    Batch(Vec<String>, bulk::Action),
    Disconnect,
    Cancel,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Event {
    Connected(profiles::Profile, i64, bool, Option<String>),
    Batch(bulk::Report),
    Progress(usize),
    Exported(String),
    Selected(i64, Option<(Vec<Key>, u64)>),
    Reply(Response),
}
#[derive(Default)]
pub struct Workspace {
    browser: browser::Browser,
    tools: tools::Tools,
    recent: Vec<String>,
}
pub enum Navigation {
    Db(i64),
    Key(String),
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Worker {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.tunnel.lock() {
            guard.take();
        }
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl Worker {
    pub fn spawn(wake: rune::Waker) -> Self {
        let (jobs, rx) = mpsc::channel();
        let (tx, replies) = mpsc::channel();
        let tunnel: TunnelGuard = Default::default();
        let guard = tunnel.clone();
        let notify = wake.clone();
        std::thread::spawn(move || {
            let mut active: Option<Backend> = None;
            for job in rx {
                if matches!(job, Job::Disconnect) {
                    active = None;
                    guard.lock().unwrap().take();
                    continue;
                }
                let result = (|| -> anyhow::Result<Event> {
                    if !matches!(job, Job::Connect { .. } | Job::Export(..))
                        && let Some(t) = guard.lock().unwrap().as_mut()
                    {
                        t.check()?
                    }
                    match job {
                        Job::Batch(keys, action, progress) => Ok(Event::Batch(bulk::apply(
                            active
                                .as_mut()
                                .ok_or_else(|| anyhow::anyhow!("Connect first"))?,
                            keys,
                            action,
                            &progress,
                        ))),
                        Job::Export(path, value) => export(path, value),
                        Job::Connect {
                            login,
                            name,
                            url,
                            db,
                            read_only,
                            ssh,
                        } => {
                            let (clean, entered) = profiles::split_url(&url)?;
                            let profile = profiles::Profile {
                                name,
                                url: clean.to_string(),
                                read_only,
                                ssh,
                            };
                            let password = match login {
                                Login::Desktop => match &entered {
                                    Some(raw) => Some(raw.clone()),
                                    None => credentials::get(&profile)?,
                                },
                                Login::Server(ref path, ref password) => match password {
                                    Some(value) => Some(value.clone()),
                                    None => server::password(path.as_deref())?,
                                },
                            };
                            let url = profiles::with_password(
                                clean,
                                password.as_deref().unwrap_or_default(),
                            )?;
                            let (backend, t) = if let Some(alias) = &profile.ssh {
                                let (t, local) = tunnel::Tunnel::open(alias, &url)?;
                                (Backend::connect_tunnel(&local, db)?, Some(t))
                            } else {
                                (Backend::connect(&url, db)?, None)
                            };
                            let cluster = backend.is_cluster();
                            // Only remember a new password after Redis accepted it.
                            let warning = match login {
                                Login::Desktop => entered.and_then(|secret| {
                                    credentials::remember_after_login(&profile, &secret)
                                }),
                                Login::Server(..) => None,
                            };
                            active = Some(backend);
                            *guard.lock().unwrap() = t;
                            Ok(Event::Connected(profile, db, cluster, warning))
                        }
                        Job::Select(db, cached) => match &mut active {
                            Some(backend) => backend
                                .select(db, cached)
                                .map(|page| Event::Selected(db, page)),
                            None => Err(anyhow::anyhow!("Connect to a server first")),
                        },
                        Job::Run(req, expected) => match &mut active {
                            Some(backend) => if expected.is_some() {
                                backend.run_checked(req, expected)
                            } else {
                                backend.run(req)
                            }
                            .map(Event::Reply),
                            None => Err(anyhow::anyhow!("Connect to a server first")),
                        },
                        Job::Disconnect => unreachable!(),
                    }
                })();
                if tx.send(result.map_err(|e| format!("{e:#}"))).is_err() {
                    break;
                }
                notify()
            }
        });
        Self {
            wake,
            jobs,
            replies,
            tunnel,
        }
    }
}

// Conservative local guard for read-only profiles. Redis ACLs remain authoritative.
fn allows_read(req: &Request) -> bool {
    match req {
        Request::Stats | Request::Overview | Request::Scan { .. } | Request::Inspect { .. } => true,
        Request::Console(line) => read_command(line),
        _ => false,
    }
}
fn read_command(line: &str) -> bool {
    let Ok(words) = shell_words::split(line) else {
        return false;
    };
    let Some(name) = words.first() else {
        return false;
    };
    match name.to_ascii_uppercase().as_str() {
        "PING" | "INFO" | "TIME" | "DBSIZE" | "GET" | "GETRANGE" | "MGET" | "STRLEN" | "TYPE"
        | "TTL" | "PTTL" | "SCAN" | "EXISTS" | "HGET" | "HMGET" | "HGETALL" | "HLEN" | "HSCAN"
        | "HEXISTS" | "HKEYS" | "HVALS" | "LLEN" | "LRANGE" | "LINDEX" | "LPOS" | "SMEMBERS"
        | "SCARD" | "SSCAN" | "SISMEMBER" | "ZRANGE" | "ZREVRANGE" | "ZSCAN" | "ZCARD"
        | "ZSCORE" | "ZRANK" | "ZCOUNT" | "XLEN" | "XRANGE" | "XREVRANGE" | "XINFO" | "OBJECT" => {
            true
        }
        "MEMORY" => words
            .get(1)
            .is_some_and(|s| s.eq_ignore_ascii_case("usage")),
        "SLOWLOG" => words
            .get(1)
            .is_some_and(|s| s.eq_ignore_ascii_case("get") || s.eq_ignore_ascii_case("len")),
        _ => false,
    }
}
impl State {
    pub fn stop_batch(&self) {
        if let Some(progress) = &self.batch {
            progress.cancel();
            #[cfg(target_arch = "wasm32")]
            if let Some(worker) = &self.worker {
                worker.cancel();
            }
        }
    }
    pub fn start_batch(&mut self, keys: Vec<String>, action: bulk::Action) {
        if self.read_only || self.busy || keys.is_empty() || self.inspector.dirty() {
            return;
        }
        self.error = None;
        let progress = bulk::Progress::new(keys.len());
        self.queue(Job::Batch(keys, action, progress.clone()));
        if self.busy {
            self.batch = Some(progress)
        }
    }
    pub fn export_value(&mut self, tx: &mut rune::Tx) {
        let Some(key) = self.inspector.key() else {
            return;
        };
        let name: String = key
            .chars()
            .take(80)
            .map(|c| {
                if c.is_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let value = self.inspector.original().to_owned();
        let ext = if value.starts_with("hex:") {
            "bin"
        } else if value.trim_start().starts_with(['{', '[']) {
            "json"
        } else {
            "txt"
        };
        #[cfg(target_arch = "wasm32")]
        {
            let _ = tx;
            match protocol::bytes(&value) {
                Ok(data) => remote::download(&format!("{name}.{ext}"), &data),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        tx.save_file(
            rune::FileDialogOptions {
                title: "Export raw value".into(),
                file_name: Some(format!("{name}.{ext}")),
                ..Default::default()
            },
            move |s: &mut State, result, _| match result {
                Ok(Some(path)) => {
                    s.notice = None;
                    s.error = None;
                    s.queue(Job::Export(path, value))
                }
                Ok(None) => {}
                Err(e) => s.error = Some(e.to_string()),
            },
        )
    }
    fn queue(&mut self, job: Job) {
        let replaces = !matches!(
            &job,
            Job::Batch(..)
                | Job::Export(..)
                | Job::Run(
                    Request::Stats | Request::Overview | Request::Scan { .. } | Request::Console(_),
                    _
                )
        );
        let destination = if matches!(&job, Job::Connect { .. }) {
            self.opening.as_ref().or(self.worker.as_ref())
        } else {
            self.worker.as_ref()
        };
        if let Some(worker) = destination
            && worker.jobs.send(job).is_ok()
        {
            self.replacing_detail |= replaces;
            self.pending += 1;
            self.busy = true;
            self.started.get_or_insert_with(web_time::Instant::now);
        } else {
            let message = "The Redis worker is unavailable. Reopen Redwood.".to_string();
            self.loading_key = None;
            self.tools.failed(message.clone());
            self.error = Some(message)
        }
    }
    pub fn connect(&mut self, name: String, url: String) {
        if self.busy {
            return;
        }
        let Ok((endpoint, password)) = profiles::split_url(&url) else {
            self.error = Some("Invalid Redis URL".into());
            return;
        };
        let target = profiles::Profile {
            name: name.clone(),
            url: endpoint.to_string(),
            ssh: self.profiles.ssh(),
            read_only: self.profiles.read_only(),
        };
        if let Some(i) = self
            .parked
            .iter()
            .position(|w| w.active_profile.as_ref() == Some(&target))
        {
            self.resume(i);
            if password.is_none() {
                return;
            }
        }
        let reconnect = self.active_profile.as_ref() == Some(&target);
        if reconnect && !self.can_leave() {
            return;
        }
        // Keep the entire old workspace live until the next login succeeds.
        if !self.url.is_empty() && !reconnect {
            let Some(worker) = &self.worker else {
                self.error = Some("Redis worker unavailable".into());
                return;
            };
            self.opening = Some(Worker::spawn(worker.wake.clone()));
        }
        let db = endpoint.path().trim_matches('/').parse().unwrap_or(0);
        self.error = None;
        self.queue(Job::Connect {
            login: Login::Desktop,
            name,
            url,
            db,
            read_only: self.profiles.read_only(),
            ssh: self.profiles.ssh(),
        })
    }
    pub fn choose_db(&mut self, db: i64) {
        if self.url.is_empty() || self.batch.is_some() || (self.cluster && db != 0) {
            return;
        }
        if self.busy {
            self.navigation = Some(Navigation::Db(db));
            return;
        }
        if db == self.db {
            self.page = Page::Browser;
            return;
        }
        if !self.can_leave() {
            return;
        }
        self.error = None;
        self.selecting = true;
        self.queue(Job::Select(
            db,
            self.cache.get(&db).is_some_and(|w| w.browser.can_reuse()),
        ))
    }
    fn park_current(&mut self, next: Session) {
        self.tools.cancel_confirmation();
        self.tools.clear_cursor();
        self.browser.cancel_review();
        if self.page == Page::Connections {
            self.page = self.previous_page();
        }

        self.navigation = None;
        self.restore_scroll = Some(next.browser.offsets());
        self.parked.push(std::mem::replace(&mut self.current, next));
    }
    fn resume(&mut self, index: usize) {
        let next = self.parked.remove(index);
        self.park_current(next);
        self.profiles.clear_secret();
        self.next_refresh = 0.;
    }
    pub fn open_server(&mut self, p: profiles::Profile) {
        if self.batch.is_some() {
            return;
        }
        if self.busy {
            self.queued_server = Some(p);
            return;
        }
        if self.active_profile.as_ref() == Some(&p) {
            if self.page == Page::Connections {
                self.page = self.previous_page();
                self.error = None;
            }
        } else if let Some(i) = self
            .parked
            .iter()
            .position(|w| w.active_profile.as_ref() == Some(&p))
        {
            self.resume(i)
        } else if let Some(i) = self.profiles.saved.iter().position(|v| v == &p) {
            if self.page != Page::Connections || !self.profiles.editing(&p) {
                self.profiles.select(i);
            }
            profiles::connect(self);
        }
    }
    pub fn disconnect_other(&mut self, profile: &profiles::Profile) {
        let Some(i) = self
            .parked
            .iter()
            .position(|w| w.active_profile.as_ref() == Some(profile))
        else {
            return;
        };
        if self.parked[i].inspector.dirty() {
            if !self.busy {
                self.resume(i);
                self.can_leave();
            }
            return;
        }
        self.parked.remove(i);
        if self.queued_server.as_ref() == Some(profile) {
            self.queued_server = None
        }
    }
    pub fn disconnect(&mut self) {
        if !self.can_leave() {
            return;
        }
        self.profiles.clear_secret();
        self.queued_server = None;
        if let Some(next) = self.parked.pop() {
            self.restore_scroll = Some(next.browser.offsets());
            self.current = next;
            self.next_refresh = 0.;
        } else {
            if let Some(i) = self
                .profiles
                .saved
                .iter()
                .position(|p| Some(p) == self.active_profile.as_ref())
            {
                self.profiles.select(i);
            }
            if let Some(w) = &self.worker {
                let _ = w.jobs.send(Job::Disconnect);
            }
            self.current = Session {
                worker: self.worker.take(),
                ..Default::default()
            };
        }
    }
    pub fn send(&mut self, req: Request) {
        if self.busy {
            return;
        }
        self.error = None;
        if self.read_only && !allows_read(&req) {
            let msg = "This command is unavailable on a read-only connection.".to_string();
            self.tools.failed(msg.clone());
            self.error = Some(msg);
            return;
        }
        if let Request::Inspect { key, cursor } = &req {
            self.inspector.request_cursor(cursor);
            self.loading_key = Some(key.clone());
        }
        let expected = self.inspector.expected(&req);
        self.queue(Job::Run(req, expected))
    }
    pub fn scan(&mut self, more: bool) {
        if !more {
            self.browser.pattern = self.browser.scan_pattern();
        }
        self.browser.append = more;
        self.queue(Job::Run(
            Request::Scan {
                pattern: self.browser.pattern.clone(),
                cursor: if more { self.browser.cursor } else { 0 },
            },
            None,
        ))
    }
    pub fn refresh(&mut self) {
        if self.busy {
            return;
        }
        self.send(if self.page == Page::Overview {
            Request::Overview
        } else {
            Request::Stats
        });
        self.scan(false);
    }
    // Keep the last successful inspector intact until the new key arrives.
    // Paging, refresh and post-write reloads should retain the existing value.
    pub fn opening_key(&self) -> Option<&String> {
        if !self.busy || self.ignore_detail || self.committed {
            return None;
        }
        let current = self.loading_key.as_ref()?;
        let key = match &self.navigation {
            Some(Navigation::Key(next)) => next,
            _ => current,
        };
        (self.inspector.key() != Some(key.as_str())).then_some(key)
    }

    pub fn detail_visible(&self) -> bool {
        self.show_detail || self.opening_key().is_some()
    }

    pub fn inspect(&mut self, key: String) {
        if self.selecting || self.batch.is_some() {
            return;
        }
        self.page = Page::Browser;
        if self.busy {
            self.navigation = Some(Navigation::Key(key));
            return;
        }
        if !self.can_leave() {
            return;
        }
        self.send(Request::Inspect {
            key,
            cursor: String::new(),
        });
    }
    // Only an accepted detail reply should move the tree or announce a key.
    fn receive(&mut self, event: Event) -> Option<&str> {
        match event {
            Event::Progress(n) => {
                if let Some(progress) = &self.batch {
                    progress.update(n);
                }
            }
            Event::Batch(report) => {
                self.batch = None;
                if report.action == bulk::Action::Delete {
                    self.recent.retain(|k| !report.done.contains(k))
                }
                self.browser.finish_batch(report);
                self.queue(Job::Run(Request::Stats, None));
            }
            Event::Exported(msg) => self.notice = Some(msg),
            Event::Connected(profile, db, cluster, warning) => {
                if let Some(worker) = self.opening.take() {
                    self.started = None;
                    self.slow = false;
                    self.park_current(Session {
                        worker: Some(worker),
                        ..Default::default()
                    });
                }
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                self.server_id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.restore_scroll = None;
                self.ssh = profile.ssh.is_some();

                self.profiles.connected(&profile);
                self.name = profile.name.clone();
                self.url = profile.url.clone();
                self.read_only = profile.read_only;
                self.active_profile = Some(profile);
                self.cluster = cluster;
                self.notice = None;
                self.cache.clear();
                self.cache_order.clear();
                self.navigation = None;
                self.tools = Default::default();
                self.db = db;
                self.stats = Stats::default();
                self.recent.clear();
                self.browser = Default::default();
                self.close_inspector();
                self.page = Page::Browser;
                self.refresh();
                self.error = warning;
            }
            Event::Selected(db, page) => {
                let mut next = self.cache.remove(&db).unwrap_or_default();
                if let Some((keys, cursor)) = page {
                    next.browser.merge(keys, cursor);
                }
                self.tools.cancel_confirmation();
                self.browser.clear_selection();
                std::mem::swap(&mut self.browser, &mut next.browser);
                std::mem::swap(&mut self.recent, &mut next.recent);
                std::mem::swap(&mut self.tools, &mut next.tools);
                self.current.cache.insert(self.current.db, next);
                self.cache_order.retain(|i| *i != db);
                self.current.cache_order.push_back(self.current.db);
                if self.cache_order.len() > 8
                    && let Some(i) = self.cache_order.pop_front()
                {
                    self.cache.remove(&i);
                }
                self.db = db;
                self.stats.size = self
                    .stats
                    .databases
                    .iter()
                    .find(|(i, _)| *i == db)
                    .map_or(self.browser.len() as u64, |(_, n)| *n);
                self.selecting = false;
                self.close_inspector();
                self.page = Page::Browser;
            }
            Event::Reply(reply) => match reply {
                Response::Stats(stats) => {
                    self.cluster = stats.cluster;
                    self.tools.sample(&stats);
                    self.stats = stats
                }
                Response::Scan { keys, cursor } => self.browser.merge(keys, cursor),
                Response::Detail(d) => {
                    self.loading_key = None;
                    if std::mem::take(&mut self.ignore_detail) && !self.committed {
                        return None;
                    }
                    if matches!(self.navigation, Some(Navigation::Key(_))) && !self.committed {
                        return None;
                    }
                    if !self.recent.contains(&d.key) {
                        if self.recent.len() == 4 {
                            self.recent.remove(0);
                        }
                        self.recent.push(d.key.clone());
                    }
                    self.current.browser.update(&d, self.current.committed);
                    self.committed = false;
                    self.inspector.load(d);
                    self.show_detail = true;
                    return self.inspector.key();
                }
                Response::Changed(key) => {
                    let same = self.inspector.key() == key.as_deref();
                    if !same && let Some(old) = self.current.inspector.key() {
                        self.current.recent.retain(|k| k != old);
                        self.current.browser.forget(old);
                    }
                    if let Some(key) = key {
                        self.committed = true;
                        let cursor = if same {
                            self.inspector.reload_cursor()
                        } else {
                            String::new()
                        };
                        self.send(Request::Inspect { key, cursor });
                    } else {
                        self.close_inspector()
                    }
                    self.queue(Job::Run(Request::Stats, None));
                }
                Response::Output(out) => self.tools.output(out),
            },
        }
        None
    }
    pub fn poll(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let mut changed = self.batch.is_some();
        if changed {
            tx.wake_after(std::time::Duration::from_millis(100))
        }
        #[cfg(target_arch = "wasm32")]
        {
            changed |= mobile::poll(self, tx);
        }
        while let Some(worker) = self.opening.as_ref().or(self.worker.as_ref()) {
            let reply = match worker.replies.try_recv() {
                Ok(reply) => reply,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if self.opening.take().is_none() {
                        self.worker = None;
                    }
                    self.batch = None;
                    self.replacing_detail = false;
                    self.busy = false;
                    self.pending = 0;
                    self.loading_key = None;
                    let message = "Redis worker stopped. Reopen Redwood.".to_string();
                    self.tools.failed(message.clone());
                    self.error = Some(message);
                    return true;
                }
            };
            if !matches!(reply, Ok(Event::Progress(_))) {
                self.pending = self.pending.saturating_sub(1);
            }
            self.busy = self.pending != 0;
            if !self.busy {
                self.replacing_detail = false;
            }
            changed = true;
            match reply {
                Ok(event) => {
                    // Announce user-requested results, never command contents or periodic stats.
                    let announcement = match &event {
                        Event::Connected(_, db, ..) => Some(format!("Connected to db{db}")),
                        Event::Selected(db, _) => Some(format!("Switched to db{db}")),
                        Event::Reply(Response::Output(_)) => {
                            Some("Command finished. Reply available.".into())
                        }
                        Event::Exported(msg) => Some(msg.clone()),
                        _ => None,
                    };
                    let opened = self.receive(event);
                    if let Some(msg) = announcement {
                        tx.announce(msg, rune::LiveRegion::Polite);
                    }
                    if let Some(key) = opened {
                        tx.announce(format!("Opened {key}"), rune::LiveRegion::Polite);
                        tx.scroll_into_view(format!("k:{key}"));
                    }
                }
                Err(message) => {
                    if self.opening.take().is_some() {
                        if self.page != Page::Connections {
                            self.return_page = self.page
                        }
                        self.page = Page::Connections;
                        self.error = Some(message);
                        continue;
                    }
                    self.ignore_detail = false;
                    self.batch = None;
                    self.selecting = false;
                    self.navigation = None;
                    if let Some(k) = self.loading_key.take()
                        && message.starts_with("Key expired or was deleted")
                    {
                        self.browser.forget(&k);
                        self.recent.retain(|v| v != &k);
                        if self.inspector.key() == Some(&k) {
                            self.close_inspector()
                        }
                    }
                    self.tools.failed(message.clone());
                    self.error = Some(if self.committed {
                        self.committed = false;
                        self.close_inspector();
                        format!("Saved, but reload failed. {message}")
                    } else {
                        message
                    })
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        if !self.busy {
            changed |= profiles::poll(self);
        }
        // Drain ready replies before deciding whether to show a running command.
        changed |= self.tools.poll_command(web_time::Instant::now(), tx);
        if !self.busy
            && let Some(target) = self.queued_server.take()
        {
            self.open_server(target);
            changed = true;
        }
        if !self.busy
            && let Some(nav) = self.navigation.take()
        {
            match nav {
                Navigation::Db(db) => self.choose_db(db),
                Navigation::Key(k) => self.inspect(k),
            }
            changed = true;
        }
        if let Some([tree, table]) = self.restore_scroll.take() {
            tx.scroll_to_instant(format!("keys-{}-{}", self.server_id, self.db), 0., tree);
            tx.scroll_to_instant(format!("table-{}-{}", self.server_id, self.db), 0., table);
            changed = true;
        }
        if self.page == Page::Browser && self.show_detail {
            changed |= self.inspector.tick(tx)
        }
        if self.page != Page::Overview {
            self.tools.clear_cursor()
        }
        if self.page == Page::Overview {
            if now >= self.next_refresh && !self.busy {
                self.queue(Job::Run(Request::Overview, None));
                self.next_refresh = now + 3.;
                changed = true
            }
            tx.wake_after(std::time::Duration::from_secs_f64(
                (self.next_refresh - now).max(0.2),
            ));
        }
        if !self.busy {
            self.started = None
        }
        let slow = self.started.is_some_and(|t| t.elapsed().as_millis() > 250);
        if slow != self.slow {
            self.slow = slow;
            changed = true
        }
        if self.busy && !slow {
            tx.wake_after(std::time::Duration::from_millis(260));
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opening_previews_only_the_requested_key_until_its_reply() {
        let (jobs, requests) = mpsc::channel();
        let (replies, rx) = mpsc::channel();
        let state = State {
            current: Session {
                worker: Some(Worker {
                    wake: Arc::new(|| {}),
                    jobs,
                    replies: rx,
                    tunnel: Default::default(),
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut rt =
            rune::Runtime::new(state, browser::view, (920., 650.), rune::Env::new(true, 1.));
        let reply = |key: &str| {
            replies
                .send(Ok(Event::Reply(Response::Detail(Detail {
                    key: key.into(),
                    kind: "string".into(),
                    rows: vec![(String::new(), "value".into())],
                    ttl: -1,
                    ..Default::default()
                }))))
                .unwrap();
        };
        let poll = |rt: &mut rune::Runtime<State>| {
            rt.update(|s, tx| {
                s.poll(0., tx);
            });
            rt.frame(0.016);
        };
        rt.update(|s, _| s.inspect("first".into()));
        rt.frame(0.);
        assert!(rt.find("opening-key").is_some());
        assert!(rt.find("delete-key").is_none());
        assert!(rt.state.recent.is_empty());
        reply("first");
        poll(&mut rt);
        assert!(rt.find("opening-key").is_none());
        assert!(rt.find("delete-key").is_some());

        rt.update(|s, _| s.inspect("large".into()));
        rt.frame(0.016);
        assert!(rt.find("opening-key").is_some());
        assert!(rt.find("delete-key").is_none());
        rt.update(|s, _| s.inspect("latest".into()));
        assert_eq!(rt.state.opening_key().map(String::as_str), Some("latest"));
        reply("large");
        poll(&mut rt);
        assert_eq!(rt.state.opening_key().map(String::as_str), Some("latest"));
        assert_eq!(rt.state.recent, ["first"]);
        replies.send(Err("read failed".into())).unwrap();
        poll(&mut rt);
        assert!(rt.find("opening-key").is_none());
        assert_eq!(rt.state.inspector.key(), Some("first"));
        assert_eq!(rt.state.error.as_deref(), Some("read failed"));

        rt.update(|s, _| s.inspect("first".into()));
        rt.frame(0.016);
        assert!(
            rt.find("opening-key").is_none(),
            "reload keeps the current value"
        );
        assert_eq!(requests.try_iter().count(), 4);
    }

    #[test]
    fn discarded_reload_does_not_report_the_previous_key_as_opened() {
        let detail = |key: &str| {
            Event::Reply(Response::Detail(Detail {
                key: key.into(),
                kind: "string".into(),
                rows: vec![(String::new(), "value".into())],
                ..Default::default()
            }))
        };
        let mut s = State::default();
        assert_eq!(s.receive(detail("a")), Some("a"));
        s.navigation = Some(Navigation::Key("b".into()));
        assert_eq!(s.receive(detail("a")), None);
        assert_eq!(s.inspector.key(), Some("a"));
        s.navigation = None;
        assert_eq!(s.receive(detail("b")), Some("b"));
        s.ignore_detail = true;
        assert_eq!(s.receive(detail("b")), None);
    }

    #[test]
    fn raw_export_preserves_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("value");
        for (encoded, bytes) in [
            ("hex:00ff", &[0, 255][..]),
            ("text:hex:00", "hex:00".as_bytes()),
            ("猫", "猫".as_bytes()),
        ] {
            export(path.clone(), encoded.to_owned()).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        assert!(export(path.clone(), "hex:xyz".into()).is_err());
        assert_eq!(std::fs::read(path).unwrap(), "猫".as_bytes());
    }
}

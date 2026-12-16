//! Key inspector. Editors hold drafts until explicit submission, including formatted JSON.
use super::*;
use rune::{Span, TextStyle};

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Mode {
    #[default]
    Browse,
    Create,
    Add,
    Entry(usize),
    Remove(usize),
    Rename,
    Expire,
    Delete,
}

#[derive(Default)]
pub struct Inspector {
    detail: Detail,
    expires: Option<web_time::Instant>,
    mode: Mode,
    name: TextEdit,
    prefix: String,
    field: TextEdit,
    value: TextEdit,
    filter: TextEdit,
    find: TextEdit,
    jump: TextEdit,
    copied: Option<&'static str>,
    cursors: Vec<String>,
    requested: String,
    chunk: Option<Chunk>,
}

const EDIT_LIMIT: usize = 32 * 1024;
// Each mounted Rune row shapes only a small portion of the value. The row
// boundaries are derived from offsets, not a document-wide line index.
const BLOCK: usize = 768;
struct Chunk {
    editing: bool,
    select_all: bool,

    hit: Option<std::ops::Range<usize>>,
    message: String,
    json: bool,
    formatted: Option<String>,
    formatting: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    pretty: bool,
    id: u64,
}

fn prefix(source: &str) -> usize {
    if source.starts_with("hex:") {
        4
    } else if source.starts_with("text:") {
        5
    } else {
        0
    }
}
fn block_boundary(source: &str, index: usize) -> usize {
    let start = prefix(source);
    let at = source.floor_char_boundary((start + index * BLOCK).min(source.len()));
    if at == source.len() || index == 0 {
        return at;
    }
    // Avoid breaking lines in structured text, but keep long lines bounded.
    let lookback = source.ceil_char_boundary(at - 192);
    let window = &source[lookback..at];
    if let Some(n) = window.rfind('\n') {
        return lookback + n + 1;
    }
    // Prefer a complete field boundary in minified JSON. This is purely a
    // display hint: adjoining ranges still partition the original bytes.
    if source.starts_with(['[', '{']) {
        if let Some(n) = window.rfind("},{") {
            return lookback + n + 2;
        }
        if let Some(n) = window.rfind(",\"") {
            return lookback + n + 1;
        }
    }
    at
}
fn block_range(source: &str, index: usize) -> std::ops::Range<usize> {
    block_boundary(source, index)..block_boundary(source, index + 1)
}
fn block_at(source: &str, position: usize) -> usize {
    let index = position.saturating_sub(prefix(source)) / BLOCK;
    if position >= block_boundary(source, index + 1) {
        index + 1
    } else {
        index
    }
}

impl Chunk {
    fn new(source: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self {
            editing: false,
            select_all: false,

            hit: None,
            message: String::new(),
            json: source.trim_start().starts_with(['{', '[']),
            formatted: None,
            formatting: None,
            pretty: false,
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        }
    }
    fn displayed<'a>(&'a self, raw: &'a str) -> &'a str {
        if self.pretty {
            self.formatted.as_deref().unwrap_or(raw)
        } else {
            raw
        }
    }
    fn set_pretty(&mut self, pretty: bool) {
        self.pretty = pretty;
        self.select_all = false;
        self.hit = None;
        self.message.clear();
    }
    fn poll(&mut self, tx: &mut rune::Tx) -> bool {
        let Some(rx) = &self.formatting else {
            return false;
        };
        match rx.try_recv() {
            Ok(Ok(out)) => {
                self.formatted = Some(out);
                self.set_pretty(true);
            }
            Ok(Err(message)) => self.message = message,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.message = "Formatting stopped.".into()
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                tx.wake_after(std::time::Duration::from_millis(32));
                return false;
            }
        }
        self.formatting = None;
        true
    }
    fn replace(&self, source: &str, draft: &str) -> Result<String, String> {
        if !self.editing {
            return Err("Only fully loaded values can be edited.".into());
        }
        let binary = source.starts_with("hex:");
        if binary
            && (!draft.len().is_multiple_of(2) || !draft.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("Enter complete hexadecimal byte pairs.".into());
        }
        let mut result = format!("{}{draft}", &source[..prefix(source)]);
        if !binary
            && !source.starts_with("text:")
            && (result.starts_with("hex:") || result.starts_with("text:"))
        {
            result.insert_str(0, "text:");
        }
        Ok(result)
    }
}

impl Inspector {
    pub fn tick(&mut self, tx: &mut rune::Tx) -> bool {
        let formatted = self.chunk.as_mut().is_some_and(|c| c.poll(tx));
        let Some(deadline) = self.expires else {
            return formatted;
        };
        let now = web_time::Instant::now();
        let ttl = if now >= deadline {
            -2
        } else {
            tx.wake_after(std::time::Duration::from_secs(1));
            deadline.duration_since(now).as_secs() as i64
        };
        let changed = self.detail.ttl != ttl;
        self.detail.ttl = ttl;
        changed || formatted
    }

    pub fn expected(&self, req: &Request) -> Option<String> {
        let (key, kind, field) = match req {
            Request::Write {
                key,
                kind,
                field,
                create: false,
                ..
            }
            | Request::Remove { key, kind, field } => (key, kind, field),
            _ => return None,
        };
        if &self.detail.key != key || &self.detail.kind != kind {
            return None;
        }
        let row = match (self.mode, kind.as_str()) {
            (Mode::Browse, "string") => self.detail.rows.first(),
            (Mode::Entry(n) | Mode::Remove(n), "hash" | "list" | "zset") => {
                self.detail.rows.get(n).filter(|(k, _)| k == field)
            }
            (Mode::Add, "hash" | "zset") => self.detail.rows.iter().find(|(k, _)| k == field),
            _ => None,
        };
        row.map(|(_, v)| v.clone())
    }

    pub fn request_cursor(&mut self, cursor: &str) {
        self.requested = cursor.to_owned()
    }
    pub fn reload_cursor(&self) -> String {
        // A single final row disappearing would otherwise leave an empty page.
        if matches!(self.mode, Mode::Remove(_))
            && self.detail.rows.len() == 1
            && self.detail.next.is_none()
        {
            self.previous_cursor()
        } else {
            self.cursors.last().cloned().unwrap_or_default()
        }
    }
    fn previous_cursor(&self) -> String {
        self.cursors
            .iter()
            .rev()
            .nth(1)
            .cloned()
            .unwrap_or_default()
    }

    pub fn load(&mut self, detail: Detail) {
        let mut cursors = Vec::new();
        if self.detail.key == detail.key
            && self.detail.kind == detail.kind
            && !self.requested.is_empty()
        {
            cursors = std::mem::take(&mut self.cursors);
            if let Some(position) = cursors.iter().position(|v| v == &self.requested) {
                cursors.truncate(position + 1)
            } else {
                cursors.push(std::mem::take(&mut self.requested))
            }
        }
        let expires = u64::try_from(detail.ttl).ok().and_then(|seconds| {
            web_time::Instant::now().checked_add(std::time::Duration::from_secs(seconds + 1))
        });
        *self = Self {
            expires,
            detail,
            cursors,
            ..Default::default()
        };
        self.begin(Mode::Browse);
    }

    pub fn create(&mut self) {
        *self = Self {
            mode: Mode::Create,
            detail: Detail {
                kind: "string".into(),
                ..Default::default()
            },
            ..Default::default()
        };
    }

    pub fn create_in(&mut self, prefix: &str) {
        self.create();
        self.prefix = prefix.into();
        self.name = TextEdit::new(prefix);
    }

    pub fn key(&self) -> Option<&str> {
        (self.mode != Mode::Create && !self.detail.kind.is_empty()).then_some(&self.detail.key)
    }

    fn draft_changed(&mut self) {
        self.copied = None;
        if let Some(c) = &mut self.chunk {
            c.hit = None;
            c.message.clear();
        }
    }
    pub fn original(&self) -> &str {
        let index = match self.mode {
            Mode::Entry(n) => n,
            _ => 0,
        };
        self.detail.rows.get(index).map_or("", |(field, v)| {
            if self.detail.kind == "set" {
                field.as_str()
            } else {
                v.as_str()
            }
        })
    }
    pub fn dirty(&self) -> bool {
        if let Some(chunk) = &self.chunk {
            let source = chunk.displayed(self.original());
            return chunk.editing && source[prefix(source)..] != self.value.text;
        }
        match self.mode {
            Mode::Create => {
                self.name.text != self.prefix
                    || !self.value.text.is_empty()
                    || !self.field.text.is_empty()
            }
            Mode::Add => !self.field.text.is_empty() || !self.value.text.is_empty(),
            Mode::Entry(n) => self.detail.rows[n].1 != self.value.text,
            Mode::Rename => self.name.text != self.detail.key,
            Mode::Expire => !self.name.text.is_empty(),
            Mode::Browse if self.detail.kind == "string" => self
                .detail
                .rows
                .first()
                .is_some_and(|row| row.1 != self.value.text),
            _ => false,
        }
    }

    fn begin(&mut self, mode: Mode) {
        self.mode = mode;
        self.copied = None;
        self.name = TextEdit::default();
        self.field = TextEdit::default();
        self.value = TextEdit::default();
        self.chunk = None;
        self.find = TextEdit::default();
        self.jump = TextEdit::default();
        match mode {
            Mode::Rename => self.name = TextEdit::new(&self.detail.key),
            Mode::Entry(n) => {
                self.field = TextEdit::new(&self.detail.rows[n].0);
            }
            _ => {}
        }
        if matches!(mode, Mode::Entry(_)) || (mode == Mode::Browse && self.detail.kind == "string")
        {
            let source = self.original();
            if source.len() > EDIT_LIMIT {
                self.chunk = Some(Chunk::new(source));
            } else if self.detail.kind != "set" {
                self.value = TextEdit::new(source);
            }
        }
    }
}

fn cancel(s: &mut State) {
    s.error = None;
    if s.inspector.mode == Mode::Create {
        s.close_inspector();
    } else {
        s.inspector.begin(Mode::Browse);
    }
}

pub fn save(s: &mut State) {
    if s.busy || s.read_only {
        return;
    }
    let i = &s.inspector;
    let key = i.detail.key.clone();
    let kind = i.detail.kind.clone();
    let req = match i.mode {
        Mode::Rename => {
            if i.name.text.is_empty() || i.name.text == key {
                s.error = Some("Enter a different key name.".into());
                return;
            }
            Request::Rename {
                key,
                to: i.name.text.clone(),
            }
        }
        Mode::Expire => {
            let Some(seconds) = i.name.text.trim().parse::<i64>().ok().filter(|n| *n > 0) else {
                s.error = Some("Enter a positive number of seconds.".into());
                return;
            };
            Request::Expire { key, seconds }
        }
        Mode::Browse if kind != "string" || !i.dirty() => return,
        Mode::Entry(_) if kind == "stream" || kind == "set" || !i.dirty() => return,
        Mode::Create | Mode::Add | Mode::Entry(_) | Mode::Browse => {
            let create = i.mode == Mode::Create;
            if create && (i.name.text.is_empty() || i.name.text == i.prefix) {
                s.error = Some("Enter a key name.".into());
                return;
            }
            if kind == "zset"
                && !i
                    .value
                    .text
                    .trim()
                    .parse::<f64>()
                    .is_ok_and(|v| v.is_finite())
            {
                s.error = Some("Enter a numeric score.".into());
                return;
            }
            Request::Write {
                key: if create { i.name.text.clone() } else { key },
                field: if create && kind == "list" {
                    String::new()
                } else {
                    i.field.text.clone()
                },
                value: if let Some(chunk) = &i.chunk {
                    match chunk.replace(i.original(), &i.value.text) {
                        Ok(full) => full,
                        Err(err) => {
                            s.error = Some(err);
                            return;
                        }
                    }
                } else if kind == "zset" {
                    i.value.text.trim().to_owned()
                } else {
                    i.value.text.clone()
                },
                kind,
                create,
            }
        }
        // Destructive commands require pressing the confirmation button.
        Mode::Delete | Mode::Remove(_) => return,
    };
    s.send(req);
}

fn open(mode: Mode) -> impl Fn(&mut State) {
    move |s| {
        if s.busy {
            return;
        }
        if s.inspector.dirty() {
            s.error = Some("Save or discard your edits first.".into());
            return;
        }
        s.error = None;
        s.inspector.begin(mode);
    }
}

enum Navigation {
    First,
    Previous,
    Next,
    Reload,
}
fn page(s: &mut State, direction: Navigation) {
    if s.busy {
        return;
    }
    let i = &s.inspector;
    let cursor = match direction {
        Navigation::First => String::new(),
        Navigation::Previous => i.previous_cursor(),
        Navigation::Next => i.detail.next.clone().unwrap_or_default(),
        Navigation::Reload => i.reload_cursor(),
    };
    s.send(Request::Inspect {
        key: i.detail.key.clone(),
        cursor,
    });
}

fn action(title: &str, color: Color, f: impl Fn(&mut State) + 'static) -> El {
    interactive(
        row()
            .role("button")
            .label(title)
            .h(26.)
            .px(8.)
            .radius(4.)
            .center()
            .on_press(f),
    )
    .child(label(title, 12., color))
}

fn copy(i: &Inspector, title: &'static str) -> El {
    action(
        if i.copied == Some(title) {
            "Copied"
        } else {
            title
        },
        MUTED,
        |_| {},
    )
    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
        let i = &mut s.current.inspector;
        copy_text(
            tx,
            match title {
                "Copy key" => &i.detail.key,
                "Copy field" | "Copy member" | "Copy ID" | "Copy index" => &i.field.text,
                "Copy full value" => i.original().strip_prefix("text:").unwrap_or(i.original()),
                _ => &i.value.text,
            },
        );
        i.copied = Some(title);
    })
}

fn ttl(seconds: i64) -> String {
    match seconds {
        -1 => "No expiry".into(),
        -3 => "TTL unavailable".into(),
        ..=-2 => "Expired".into(),
        0..=3599 => format!("{:02}m {:02}s left", seconds / 60, seconds % 60),
        3600..=86399 => format!("{:02}h {:02}m left", seconds / 3600, seconds / 60 % 60),
        _ => format!("{:02}d {:02}h left", seconds / 86400, seconds / 3600 % 24),
    }
}

fn ttl_label(seconds: i64) -> El {
    if seconds < 0 {
        return label(ttl(seconds), 12., MUTED);
    }
    // Reserve room for the widest unit pair so Set TTL stays put at rollovers.
    label(ttl(seconds), 12., FG)
        .font_features([(*b"tnum", 1)])
        .min_w(80.)
}

fn separator() -> El {
    el().w(1.).h(13.).fill(LINE)
}

fn key_line(key: &str, kind: &str) -> El {
    row()
        .w_full()
        .h(32.)
        .items_center()
        .gap(4.)
        .child(type_icon(kind))
        .child(
            mono(key, 15., FG)
                .ml(4.)
                .min_w(0.)
                .grow(1.)
                .selectable(true)
                .truncate_middle(),
        )
}

fn heading() -> El {
    col().w_full().px(18.).pt(11.).pb(10.).gap(2.)
}

pub fn opening(key: &str, kind: &str, slow: bool) -> El {
    let mut meta = row().w_full().items_center().h(26.).gap(10.);
    if !kind.is_empty() {
        meta = meta.child(bold(kind, 12., tint(kind)));
    }
    if slow {
        meta = meta.child(label("Loading value…", 12., MUTED));
    }
    col()
        .key("opening-key")
        .grow(1.)
        .min_w(0.)
        .h_full()
        .fill(BG)
        .child(heading().child(key_line(key, kind)).child(meta))
}

fn si_bytes(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["kB", "MB", "GB", "TB", "PB", "EB"] {
        // Promote a rounded 1000 to the next unit.
        if value < 999.995 {
            break;
        }
        value /= 1000.;
        unit = next;
    }
    format!("{} {unit}", (value * 100.).round() / 100.)
}

fn value_size(d: &Detail, raw: bool) -> El {
    let n = d.len;
    if d.kind != "string" {
        let unit = match (d.kind.as_str(), n) {
            ("hash", 1) => "field",
            ("hash", _) => "fields",
            (_, 1) => "entry",
            _ => "entries",
        };
        return label(format!("{n} {unit}"), 12., MUTED);
    }
    let (size, hint) = if raw {
        let unit = if n == 1 { "byte" } else { "bytes" };
        (format!("{n} {unit}"), "Show size in SI units")
    } else {
        (si_bytes(n), "Show exact byte count")
    };
    interactive(
        row()
            .key("value-size")
            .role("button")
            .label(&size)
            .help(hint)
            .h(26.)
            .px(5.)
            .mx(-5.)
            .radius(4.)
            .center()
            .on_press(|s: &mut State| s.show_raw_bytes = !s.show_raw_bytes),
    )
    .child(label(size, 12., MUTED))
}

fn header(s: &State) -> El {
    let i = &s.inspector;
    let d = &i.detail;
    let browse = i.mode == Mode::Browse && !i.dirty();
    let editable = browse && !s.read_only;
    let mut line = key_line(&d.key, &d.kind).child(copy(i, "Copy key"));
    let mut actions = row().w_full().items_center().h(36.).gap(8.);
    if editable && compact() {
        actions = actions
            .child(action("Rename", MUTED, open(Mode::Rename)))
            .child(separator())
            .child(action("Delete", RED, open(Mode::Delete)).key("delete-key"));
    } else if editable {
        line = line
            .child(action("Rename", MUTED, open(Mode::Rename)))
            .child(separator())
            .child(action("Delete", RED, open(Mode::Delete)).key("delete-key"));
    }
    let mut meta = row()
        .items_center()
        .w_full()
        .h(26.)
        .gap(if compact() { 5. } else { 10. })
        .child(bold(&d.kind, 12., tint(&d.kind)))
        .child(separator())
        .child(value_size(d, s.show_raw_bytes))
        .child(separator())
        .child(ttl_label(d.ttl));
    if editable && compact() {
        actions = actions
            .child(spacer())
            .child(action("Set TTL", ACCENT, open(Mode::Expire)));
    } else if editable {
        meta = meta.child(action("Set TTL", ACCENT, open(Mode::Expire)));
    }
    if browse {
        meta = meta
            .child(spacer())
            .child(icon_btn(&RELOAD, "Reload key", |s| {
                page(s, Navigation::Reload)
            }));
    }
    let head = heading().child(line).child(meta);
    if editable && compact() {
        head.child(actions)
    } else {
        head
    }
}

fn confirm(i: &Inspector) -> El {
    let (heading, target, action) = match i.mode {
        Mode::Remove(n) => ("Remove this entry?", &i.detail.rows[n].0, "Remove entry"),
        _ => (
            "Delete this key and all its data?",
            &i.detail.key,
            "Delete key",
        ),
    };
    col()
        .gap(14.)
        .w_full()
        .fill(RED.alpha(0.055))
        .border(1., RED.alpha(0.3))
        .radius(9.)
        .padding(18.)
        .child(bold(heading, 15., FG).role("alert"))
        .child(mono(target, 13., RED).w_full().truncate_middle())
        .child(label("This cannot be undone.", 13., MUTED))
        .child(
            row().gap(8.).child(button("Cancel", cancel)).child(
                danger(action, |s| {
                    if s.busy {
                        return;
                    }
                    let i = &s.inspector;
                    let key = i.detail.key.clone();
                    let req = match i.mode {
                        Mode::Remove(n) => Request::Remove {
                            key,
                            kind: i.detail.kind.clone(),
                            field: i.detail.rows[n].0.clone(),
                        },
                        Mode::Delete => Request::Delete { key },
                        _ => return,
                    };
                    s.send(req);
                })
                .key("confirm-delete"),
            ),
        )
}

fn metadata_form(i: &Inspector) -> El {
    let exp = i.mode == Mode::Expire;
    let mut actions = row().center_y().gap(8.);
    if exp && i.detail.ttl >= 0 {
        actions = actions.child(button("Remove expiry", |s| {
            if !s.busy {
                s.send(Request::Expire {
                    key: s.inspector.detail.key.clone(),
                    seconds: -1,
                });
            }
        }));
    }
    actions = actions
        .child(spacer())
        .child(button("Cancel", cancel))
        .child(primary(if exp { "Set TTL" } else { "Rename" }, save));
    let mut form = col()
        .w_full()
        .gap(14.)
        .child(bold(
            if exp { "Expire after" } else { "New key name" },
            14.,
            FG,
        ))
        .child(
            input(
                "inspector-metadata",
                &i.name,
                if exp { "Seconds" } else { "Key" },
                |s| &mut s.inspector.name,
            )
            .label(if exp {
                "Expire after, seconds"
            } else {
                "New key name"
            })
            .on_submit(|s: &mut State, _| save(s)),
        );
    if exp {
        let mut presets = row().gap(6.);
        for (title, seconds) in [
            ("5 min", 300),
            ("1 hour", 3600),
            ("1 day", 86400),
            ("1 week", 604800),
        ] {
            presets = presets.child(button(title, move |s| {
                s.inspector.name = TextEdit::new(seconds.to_string())
            }));
        }
        form = form.child(presets);
    }
    form.child(actions)
}

fn form_row(title: &str, field: El) -> El {
    row()
        .w_full()
        .items_center()
        .gap(12.)
        .px(18.)
        .child(label(title, 13., MUTED).w(66.))
        .child(field.w(0.).min_w(0.).grow(1.))
}
fn create_form(i: &Inspector) -> El {
    let mut first = None;
    let mut kinds = row()
        .role("radiogroup")
        .focus_group()
        .label("Data type")
        .h(32.)
        .padding(2.)
        .gap(1.)
        .radius(6.)
        .fill(BG)
        .border(1., LINE);
    for (kind, title) in [
        ("string", "String"),
        ("hash", "Hash"),
        ("list", "List"),
        ("set", "Set"),
        ("zset", "Sorted set"),
        ("stream", "Stream"),
    ] {
        if compact() && kind == "set" {
            first = Some(kinds);
            kinds = row()
                .w_full()
                .h(40.)
                .gap(1.)
                .padding(2.)
                .radius(6.)
                .fill(BG)
                .border(1., LINE);
        }
        let selected = i.detail.kind == kind;
        let segment = interactive(
            row()
                .key(format!("kind-{kind}"))
                .label(title)
                .role("radio")
                .checked(selected)
                .focus_selected(selected)
                .h_full()
                .center()
                .gap(6.)
                .px(6.)
                .grow(1.)
                .radius(4.)
                .fill(if selected {
                    SURFACE
                } else {
                    Color::TRANSPARENT
                })
                .on_press(move |s: &mut State| {
                    s.inspector.detail.kind = kind.into();
                    s.inspector.copied = None;
                }),
        )
        .child(type_icon(kind))
        .child(label(title, 12., if selected { FG } else { MUTED }));
        kinds = kinds.child(segment);
    }
    let name = input("new-key-name", &i.name, "namespace:key", |s| {
        &mut s.inspector.name
    })
    .label("Key name")
    .required(true)
    .font(TextStyle::new(13., 440.).mono())
    .on_submit(|s: &mut State, tx| {
        tx.focus(
            if matches!(
                s.inspector.detail.kind.as_str(),
                "hash" | "set" | "zset" | "stream"
            ) {
                "entry-field"
            } else {
                "value-editor"
            },
            false,
        )
    });
    col()
        .w_full()
        .gap(12.)
        .pt(17.)
        .pb(12.)
        .fill(PANEL)
        .child(bold("New key", 16., FG).mx(18.).mb(3.))
        .child(form_row("Key name", name))
        .child(if let Some(first) = first {
            col()
                .w_full()
                .px(18.)
                .gap(4.)
                .child(first.h(40.).w_full())
                .child(kinds)
        } else {
            form_row("Type", kinds)
        })
}

const LEADING: f32 = 21.;

fn code(i: &Inspector, source: &str, readonly: bool, json: bool, cx: &Cx<State>) -> El {
    let style = TextStyle::new(13., 430.).mono().lh(LEADING);
    let mut field = if readonly {
        text(source)
            .font(style)
            .color(FG)
            .wrap_anywhere()
            .selectable(true)
    } else {
        text_input(&i.value, style)
            .label("Value")
            .wrap_anywhere()
            .color(FG)
            .caret(ACCENT, ACCENT.alpha(0.25))
            .placeholder("Enter a value", MUTED)
            .on_edit(|s: &mut State| &mut s.inspector.value)
            .on_input_change(|s: &mut State, _| s.inspector.draft_changed())
            .on_submit(|s: &mut State, _| {
                s.inspector.value.insert("\n");
                s.inspector.draft_changed();
            })
    };
    if json && source.len() <= 65536 {
        field = field.spans(highlight(source));
    }

    // A soft-wrapped editor has more visual rows than logical lines. Keep the
    // gutter width stable and suppress numbers rather than mislabeling lines.
    let count = source.split('\n').take(2001).count();
    let numbered = count <= 2000
        && cx
            .layout_with("value-editor", move |rect| {
                rect[3] <= count as f32 * LEADING + 1.
            })
            .unwrap_or(true);
    let gutter = if numbered {
        let numbers = (1..=count)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        text(numbers)
            .font(TextStyle::new(12., 420.).mono().lh(LEADING))
            .align(rune::Align::End)
            .color(MUTED.alpha(0.66))
    } else {
        el()
    };
    col()
        .key("value-scroll")
        .grow(1.)
        .min_h(0.)
        .w_full()
        .fill(BG)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .on_background_press(move |_: &mut State, tx: &mut rune::Tx| {
            if !readonly {
                tx.focus("value-editor", false)
            }
        })
        .child(
            row()
                .w_full()
                .items_start()
                .py(12.)
                .pr(18.)
                .gap(14.)
                .child(
                    gutter
                        .a11y_hidden()
                        .w(44.)
                        .pr(10.)
                        .border_sides([0., 1., 0., 0.], LINE),
                )
                .child(
                    field
                        .key("value-editor")
                        .focus_ring(2., 2., ACCENT)
                        .w(0.)
                        .min_w(0.)
                        .grow(1.),
                ),
        )
}

fn export_button() -> El {
    action("Export…", MUTED, |_| {})
        .key("export-value")
        .on_press(|s: &mut State, tx: &mut rune::Tx| s.export_value(tx))
}

fn toggle_json(s: &mut State, tx: &mut rune::Tx) {
    let i = &mut s.current.inspector;
    let Some(c) = &i.chunk else { return };
    if c.formatting.is_some() {
        return;
    }
    if c.formatted.is_some() {
        let c = i.chunk.as_mut().unwrap();
        c.set_pretty(!c.pretty);
        return;
    }
    // Never synchronously parse/indent a large Redis JSON snapshot during paint.
    let source = i.original().to_owned();
    let (sender, receiver) = std::sync::mpsc::channel();
    i.chunk.as_mut().unwrap().formatting = Some(receiver);
    let format = move || {
        let _ = sender.send(format_document(&source, 256 * 1024 * 1024));
    };
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(format);
    #[cfg(target_arch = "wasm32")]
    format();
    tx.wake_after(std::time::Duration::from_millis(32));
}

fn edit_document(s: &mut State, tx: &mut rune::Tx) {
    let i = &mut s.current.inspector;
    let Some(c) = &i.chunk else { return };
    if s.current.read_only
        || c.formatting.is_some()
        || c.editing
        || matches!(i.detail.kind.as_str(), "set" | "stream")
    {
        return;
    }
    let source = c.displayed(i.original());
    let skip = prefix(source);
    let mut draft = TextEdit::new(&source[skip..]);
    let hit = c.hit.clone().unwrap_or(skip..skip);
    draft.set_selection(hit.start - skip, hit.end - skip);
    i.value = draft;
    let c = i.chunk.as_mut().unwrap();
    c.select_all = false;
    c.editing = true;
    c.hit = None;
    c.message.clear();
    i.copied = None;
    tx.focus("value-editor", false);
}

fn cancel_document(s: &mut State) {
    let i = &mut s.current.inspector;
    if let Some(c) = &mut i.chunk {
        c.editing = false;
        c.hit = None;
        c.message.clear();
        i.value = TextEdit::default();
        s.error = None;
    }
}

#[derive(Clone, Copy)]
enum Seek {
    Next,
    Previous,
    Byte,
}
fn seek(s: &mut State, tx: &mut rune::Tx, direction: Seek) {
    let i = &mut s.current.inspector;
    let Some(c) = &i.chunk else { return };
    let text = if c.editing {
        &i.value.text
    } else {
        c.displayed(i.original())
    };
    let skip = if c.editing { 0 } else { prefix(text) };
    let query = &i.find.text;
    let hit = match direction {
        Seek::Byte => {
            let unit = if skip == 4 { 2 } else { 1 };
            i.jump
                .text
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|n| *n < (text.len() - skip) / unit)
                .map(|n| {
                    let at = text.floor_char_boundary(skip + n * unit);
                    at..text.ceil_char_boundary(at + unit)
                })
        }
        _ if query.is_empty() => None,
        Seek::Next => {
            let at = c.hit.as_ref().map_or(skip, |h| h.end);
            text[at..]
                .find(query)
                .map(|p| at + p)
                .or_else(|| text[skip..].find(query).map(|p| skip + p))
                .map(|p| p..p + query.len())
        }
        Seek::Previous => {
            let at = c.hit.as_ref().map_or(text.len(), |h| h.start);
            text[skip..at]
                .rfind(query)
                .or_else(|| text[skip..].rfind(query))
                .map(|p| skip + p..skip + p + query.len())
        }
    };
    let message = match &hit {
        Some(h) => {
            if !c.editing {
                let idx = block_at(text, h.start);
                tx.scroll_center_in_instant("large-view", format!("block-{idx}/needle"));
            }
            format!("Byte {}", (h.start - skip) / if skip == 4 { 2 } else { 1 })
        }
        None if matches!(direction, Seek::Byte) => "Offset out of range".into(),
        None if query.is_empty() => String::new(),
        None => "No matches".into(),
    };
    let c = i.chunk.as_mut().unwrap();
    if c.editing
        && let Some(h) = &hit
    {
        i.value.set_selection(h.start, h.end);
        tx.focus("value-editor", false);
    }
    c.hit = hit;
    c.message = message;
}

// Rune caps virtual-list clipboard collection at 4 MiB. Let it handle
// selection and painting, but use the actual document for Select All → Copy.
pub fn document_shortcut(i: &mut Inspector, e: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    let Some(c) = &mut i.chunk else { return false };
    if e.is_command('f') && !e.mods.shift {
        i.find.set_selection(0, i.find.text.len());
        tx.focus("value-find", false);
        return true;
    }
    if c.editing || tx.focused().is_some() {
        return false;
    }
    if e.is_command('a') {
        c.select_all = true;
        return false;
    }
    if !e.is_command('c') || !c.select_all {
        return false;
    }
    let Some(selection) = tx.text_selection() else {
        return false;
    };
    let Some(first) = selection.texts().first() else {
        return false;
    };
    // Shorter selections use selection_copy, including a new range starting
    // at byte zero. Rune may round its cap down to a UTF-8 boundary.
    if selection.text().len() < 4 * 1024 * 1024 - 3
        || first.key() != Some("value-block-0")
        || !selection.texts().iter().all(|t| t.is_whole())
    {
        return false;
    }
    let doc = i.chunk.as_ref().unwrap().displayed(i.original());
    copy_text(tx, &doc[prefix(doc)..]);
    true
}

#[cfg(debug_assertions)]
pub fn preview_json(s: &mut State) {
    let regions = [
        ("Oceania", "Sydney", "AUD"),
        ("Europe", "Rīga", "EUR"),
        ("Asia", "Tokyo", "JPY"),
    ];
    let entries: Vec<_> = (0..640).map(|id| {
        let (region, city, currency) = regions[id % regions.len()];
        serde_json::json!({"id": id + 1, "region": region, "city": city, "currency": currency, "enabled": id % 4 != 0})
    }).collect();
    let data = serde_json::to_string(&entries).unwrap();
    let formatted = serde_json::to_string_pretty(&entries).unwrap();
    let start = formatted.find("Rīga").unwrap();
    s.recent.insert(0, "account:0020".into());
    s.inspector.load(Detail {
        key: "account:0020".into(),
        kind: "string".into(),
        ttl: -1,
        len: data.len() as u64,
        rows: vec![(String::new(), data)],
        ..Default::default()
    });
    let c = s.inspector.chunk.as_mut().unwrap();
    c.formatted = Some(formatted);
    c.set_pretty(true);
    c.hit = Some(start..start + "Rīga".len());
    c.message = format!("Byte {start}");
    s.inspector.find = TextEdit::new("Rīga");
}

fn document_row(s: &State, index: usize) -> El {
    let i = &s.inspector;
    let Some(c) = &i.chunk else { return el() };
    let source = c.displayed(i.original());
    let range = block_range(source, index);
    let value = &source[range.clone()];
    let mut body = text(value)
        .key(format!("value-block-{index}"))
        .font(TextStyle::new(13., 430.).mono().lh(LEADING))
        .color(FG)
        .w(0.)
        .min_w(0.)
        .grow(1.)
        .wrap_anywhere()
        .selectable(true);
    // A final newline lays out an empty line whose contents are in the next
    // block. Keep the newline selectable, but let that block occupy the line.
    if range.end < source.len() && value.ends_with('\n') {
        body = body.mb(-LEADING);
    }
    if c.json {
        body = body.spans(highlight(value))
    }
    if let Some(hit) = &c.hit
        && hit.start < range.end
        && hit.end > range.start
    {
        let start = hit.start.saturating_sub(range.start);
        let end = hit.end.min(range.end) - range.start;
        let mut mark = rune::TextHighlight::new(start..end, FOLDER_COLOR).color(BG);
        if range.contains(&hit.start) {
            mark = mark.key("needle")
        }
        body = body.text_highlight(mark);
    }
    let byte = (range.start - prefix(source)) / if source.starts_with("hex:") { 2 } else { 1 };
    let gutter = col()
        .w(84.)
        .items_end()
        .gap(4.)
        .pr(10.)
        .child(mono(byte.to_string(), 11., MUTED).mt(3.));
    row()
        .w_full()
        .items_start()
        .pr(16.)
        .gap(12.)
        .child(gutter.self_stretch().border_sides([0., 1., 0., 0.], LINE))
        .child(body)
}

fn chunk_editor(i: &Inspector, c: &Chunk, cx: &Cx<State>, readonly: bool) -> El {
    let source = i.original();
    let mut tools = row()
        .w_full()
        .h(46.)
        .px(14.)
        .items_center()
        .gap(6.)
        .border_sides([1., 0., 1., 0.], LINE);
    let mut bottom = row()
        .w_full()
        .h(42.)
        .px(14.)
        .items_center()
        .gap(8.)
        .border_sides([1., 0., 0., 0.], LINE);
    let frame = col().w_full().grow(1.).min_h(0.);
    tools = tools
        .child(
            input("value-find", &i.find, "Find in value", |s| {
                &mut s.inspector.find
            })
            .w(0.)
            .grow(1.)
            .on_input_change(|s: &mut State, _| {
                if let Some(c) = &mut s.inspector.chunk {
                    c.hit = None;
                    c.message.clear()
                }
            })
            .on_submit(|s: &mut State, tx| seek(s, tx, Seek::Next)),
        )
        .child(
            button("↑", |_| {})
                .label("Previous match")
                .on_press(|s: &mut State, tx: &mut rune::Tx| seek(s, tx, Seek::Previous)),
        )
        .child(
            button("↓", |_| {})
                .key("next-match")
                .label("Next match")
                .on_press(|s: &mut State, tx: &mut rune::Tx| seek(s, tx, Seek::Next)),
        );
    if c.editing {
        tools = tools.child(copy(i, "Copy draft"));
        bottom = bottom
            .child(label(
                if c.pretty {
                    "Saving writes formatted JSON"
                } else {
                    "Editing value"
                },
                12.,
                MUTED,
            ))
            .child(
                label(&c.message, 12., MUTED)
                    .role("status")
                    .truncate()
                    .grow(1.)
                    .min_w(0.),
            )
            .child(button("Cancel", cancel_document).key("cancel-value"))
            .child(primary("Save", save).key("save-value").disabled(!i.dirty()));
        return frame
            .child(tools)
            .child(code(i, &i.value.text, false, c.json, cx))
            .child(bottom);
    }
    let mut search = None;
    if compact() {
        search = Some(tools);
        tools = row().w_full().h(42.).px(10.).items_center().gap(6.);
    }
    if !readonly {
        tools = tools.child(
            button("Edit", |_| {})
                .key("edit-value")
                .on_press(edit_document)
                .disabled(c.formatting.is_some()),
        );
    }
    if c.json {
        tools = tools.child(
            action(
                if c.formatting.is_some() {
                    "Formatting…"
                } else if c.pretty {
                    "Raw view"
                } else {
                    "Format JSON"
                },
                ACCENT,
                |_| {},
            )
            .key("format-view")
            .on_press(toggle_json),
        );
    }
    tools = tools.child(copy(i, "Copy full value"));
    if i.detail.kind == "string" {
        tools = tools.child(export_button());
    }
    if matches!(i.mode, Mode::Entry(_)) {
        bottom = bottom.child(button("Back", cancel))
    }
    bottom = bottom
        .child(label(
            if c.pretty {
                "Formatted JSON"
            } else if c.json {
                "Raw JSON"
            } else if source.starts_with("hex:") {
                "Hex"
            } else {
                "UTF-8"
            },
            12.,
            FG,
        ))
        .child(
            label(&c.message, 12., MUTED)
                .role("status")
                .truncate()
                .grow(1.)
                .min_w(0.)
                .help(&c.message),
        )
        .child(
            input("value-offset", &i.jump, "Byte offset", |s| {
                &mut s.inspector.jump
            })
            .w(104.)
            .on_submit(|s: &mut State, tx| seek(s, tx, Seek::Byte)),
        )
        .child(
            button("Go", |_| {})
                .key("go-byte")
                .on_press(|s: &mut State, tx: &mut rune::Tx| seek(s, tx, Seek::Byte)),
        );
    let doc = c.displayed(source);
    let count = (doc.len() - prefix(doc)).div_ceil(BLOCK);
    #[cfg(target_arch = "wasm32")]
    if compact() && doc.len() <= 2 * 1024 * 1024 {
        let viewport = mobile::cached(
            "document",
            format!("{}:{}", c.id, c.pretty),
            format!("{:?}", c.hit),
            || {
                let start = prefix(doc);
                let hit = c.hit.as_ref().map(|h| {
                    (
                        doc[start..h.start].encode_utf16().count(),
                        doc[h.clone()].encode_utf16().count(),
                    )
                });
                (&doc[start..], c.json, hit)
            },
        );
        let frame = if let Some(search) = search {
            frame.child(search)
        } else {
            frame
        };
        return frame.child(tools).child(viewport).child(bottom);
    }
    let viewport = col()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .fill(BG)
        .key("large-view")
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .key(format!("document-{}-{}", c.id, c.pretty))
                .w_full()
                .growth(rune::GrowthSpec::default())
                // Blocks are contiguous slices, not paragraphs. Rune's default
                // newline between selected rows would corrupt split JSON strings.
                .selection_group(true)
                .on_selection_change(|s: &mut State, change, tx| {
                    if (change.cleared() || change.dragging())
                        && let Some(c) = &mut s.inspector.chunk
                    {
                        c.select_all = false;
                    }
                    tx.live_only();
                })
                .selection_copy(|sel| Some(sel.texts().iter().map(|t| t.text()).collect()))
                .virtual_rows(
                    count,
                    if c.pretty { 560. } else { 175. },
                    |_: &State, n| format!("block-{n}").into(),
                    document_row,
                )
                .virtual_rows_version((c.id, c.pretty)),
        );
    let frame = if let Some(search) = search {
        frame.child(search)
    } else {
        frame
    };
    frame.child(tools).child(viewport).child(bottom)
}

fn editor(i: &Inspector, cx: &Cx<State>, read_only: bool) -> El {
    let kind = i.detail.kind.as_str();
    let existing = matches!(i.mode, Mode::Entry(_));
    let readonly = read_only || (existing && matches!(kind, "stream" | "set"));
    let mut body = col().w_full().grow(1.).min_h(0.).fill(PANEL);
    if existing {
        body = body.child(
            row()
                .px(18.)
                .pb(12.)
                .pt(8.)
                .gap(8.)
                .center_y()
                .child(
                    mono(preview(&i.field.text), 14., FG)
                        .selectable(true)
                        .grow(1.)
                        .min_w(0.)
                        .truncate_middle(),
                )
                .child(copy(
                    i,
                    match kind {
                        "set" | "zset" => "Copy member",
                        "stream" => "Copy ID",
                        "list" => "Copy index",
                        _ => "Copy field",
                    },
                )),
        );
    } else if matches!(kind, "hash" | "set" | "zset" | "stream") {
        let hint = if matches!(kind, "set" | "zset") {
            "Member"
        } else {
            "Field name"
        };
        body = body.child(
            form_row(
                hint,
                input("entry-field", &i.field, hint, |s| &mut s.inspector.field),
            )
            .pb(12.)
            .pt(if i.mode == Mode::Create { 0. } else { 12. }),
        );
    }
    if let Some(c) = &i.chunk {
        return body.child(chunk_editor(i, c, cx, readonly));
    }
    if kind == "zset" && !readonly {
        body = body
            .child(
                form_row(
                    "Score",
                    input("entry-score", &i.value, "Score", |s| &mut s.inspector.value)
                        .on_submit(|s: &mut State, _| save(s)),
                )
                .pb(12.),
            )
            .child(spacer());
    } else if kind != "set" || existing {
        let source = if kind == "set" {
            &i.field.text
        } else {
            &i.value.text
        };
        let json = source.trim_start().starts_with(['{', '[']);
        let format = if json {
            "JSON"
        } else if source.starts_with("hex:") {
            "Hexadecimal"
        } else {
            "Plain text"
        };
        let mut tools = row()
            .w_full()
            .h(37.)
            .px(18.)
            .items_center()
            .gap(10.)
            .border_sides([1., 0., 1., 0.], LINE)
            .child(bold(
                match kind {
                    "set" => "Member",
                    "zset" => "Score",
                    _ => "Value",
                },
                12.,
                FG,
            ))
            .child(separator())
            .child(label(format, 12., MUTED))
            .child(spacer());
        if compact() && json && !readonly {
            tools = row()
                .w_full()
                .h(42.)
                .px(12.)
                .items_center()
                .gap(8.)
                .border_sides([1., 0., 1., 0.], LINE);
        }
        if json && !readonly {
            tools = tools.child(action("Format JSON", ACCENT, format_json).key("format-value"));
        }
        if kind != "set" && !source.is_empty() {
            tools = tools.child(copy(i, "Copy value"))
        }
        if kind == "string" && i.mode == Mode::Browse && !i.dirty() {
            tools = tools.child(export_button());
        }
        body = body.child(tools).child(code(i, source, readonly, json, cx));
    } else {
        body = body.child(spacer())
    }
    if readonly && !existing {
        return body;
    }
    let mut actions = row()
        .w_full()
        .h(48.)
        .px(18.)
        .center_y()
        .gap(8.)
        .border_sides([1., 0., 0., 0.], LINE);
    if compact() {
        if i.dirty() {
            actions = actions.child(el().size(6., 6.).radius(3.).fill(ACCENT));
        }
    } else if i.dirty() && i.mode != Mode::Create {
        actions = actions
            .child(el().size(6., 6.).radius(3.).fill(ACCENT))
            .child(label("Unsaved changes", 12., MUTED));
    } else if !readonly && !matches!(kind, "set" | "zset") {
        let before = &i.value.text[..i.value.focus];
        let line = before.bytes().filter(|b| *b == b'\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        actions = actions.child(mono(format!("Ln {line}, Col {column}"), 11., MUTED));
    }
    actions = actions.child(spacer());
    if i.mode != Mode::Browse || i.dirty() {
        actions = actions.child(button(
            if i.mode == Mode::Browse {
                "Discard"
            } else if readonly {
                "Back"
            } else {
                "Cancel"
            },
            cancel,
        ));
    }
    if !readonly {
        let title = match i.mode {
            Mode::Create => "Create key",
            Mode::Add if matches!(kind, "hash" | "zset") => "Add or update",
            Mode::Add => "Add entry",
            _ => "Save changes",
        };
        let disabled = match i.mode {
            Mode::Create => i.name.text.is_empty() || i.name.text == i.prefix,
            Mode::Browse | Mode::Entry(_) => !i.dirty(),
            _ => false,
        };
        let submit = if disabled {
            button(title, |_| {}).disabled(true).opacity(0.65)
        } else {
            primary(title, save)
        };
        actions = actions.child(submit.key("save-value"));
    }
    body.child(actions)
}

fn preview(value: &str) -> String {
    let mut short = value
        .chars()
        .take(180)
        .collect::<String>()
        .replace(['\r', '\n', '\t'], " ");
    if short.len() < value.len() {
        short.push('…');
    }
    if short.is_empty() {
        short.push_str("(empty)");
    }
    short
}

static REMOVE_ENTRY: rune::Icon = rune::Icon {
    name: "redwood-remove-entry",
    view: 24.,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" d="M4 6H20 M9 6V3H15V6 M6 6L7 21H17L18 6 M10 10V17 M14 10V17"/>"#,
};
#[cfg(target_arch = "wasm32")]
pub fn mobile_action(s: &mut State, op: &str, n: usize) {
    let i = &s.inspector;
    if i.mode != Mode::Browse || n >= i.detail.rows.len() {
        return;
    }
    match op {
        "entry" => open(Mode::Entry(n))(s),
        "remove" if !s.read_only => open(Mode::Remove(n))(s),
        _ => {}
    }
}
fn table(i: &Inspector, read_only: bool) -> El {
    let d = &i.detail;
    let (left, right) = match d.kind.as_str() {
        "hash" => ("Field", "Value"),
        "list" => ("Index", "Value"),
        "set" => ("Member", ""),
        "zset" => ("Member", "Score"),
        "stream" => ("Entry ID", "Fields"),
        _ => return label("This key type is available in the console.", 13., MUTED),
    };
    let mut tools = row()
        .gap(10.)
        .px(18.)
        .h(48.)
        .fill(PANEL)
        .border_sides([1., 0., 1., 0.], LINE)
        .w_full()
        .center_y()
        .child(
            input("filter-page", &i.filter, "Filter this page", |s| {
                &mut s.inspector.filter
            })
            .w(0.)
            .grow(1.),
        );
    if !read_only {
        tools = tools.child(button("+ Add entry", open(Mode::Add)));
    }
    let fields = |a: El, b: El| {
        let mut line = row().center_y().gap(12.).min_w(0.).grow(1.);
        if right.is_empty() {
            line = line.child(a.grow(1.).min_w(0.));
        } else {
            let frac = match d.kind.as_str() {
                "zset" => 0.63,
                "list" => 0.16,
                _ => 0.38,
            };
            line = line.child(a.w_frac(frac)).child(b.grow(1.).min_w(0.));
        }
        line
    };
    let heading = row()
        .h(30.)
        .w_full()
        .center_y()
        .px(18.)
        .fill(PANEL)
        .border_sides([0., 0., 1., 0.], LINE)
        .child(fields(bold(left, 12., MUTED), bold(right, 12., MUTED)))
        .child(el().w(if read_only { 0. } else { 32. }));
    let mut rows = col()
        .key("collection-rows")
        .role("list")
        .label("Collection entries")
        .focus_group()
        .no_focus_follows()
        .w_full()
        .min_h(0.)
        .grow(1.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let mut count = 0;
    #[cfg(target_arch = "wasm32")]
    let mut visible = Vec::new();
    for (n, (a, b)) in d.rows.iter().enumerate() {
        if !a.contains(&i.filter.text) && !b.contains(&i.filter.text) {
            continue;
        }
        count += 1;
        #[cfg(target_arch = "wasm32")]
        if compact() {
            visible.push((n, preview(a), preview(b)));
            continue;
        }
        let target = format!("{left} {}", preview(a));
        let mut entry = row()
            .key(format!("entry-{n}"))
            .role("listitem")
            .w_full()
            .h(32.)
            .center_y()
            .px(18.)
            .fill(if count % 2 == 0 {
                SURFACE.alpha(0.35)
            } else {
                Color::TRANSPARENT
            })
            .hover(ACCENT.alpha(0.09))
            .child(
                fields(
                    mono(preview(a), 12., FG).truncate(),
                    mono(preview(b), 12., FG).truncate(),
                )
                .h_full()
                .role("button")
                .focusable(true)
                .focus_ring(2., -2., ACCENT)
                .key(format!("open-entry-{n}"))
                .label(format!("Open {target}"))
                .description(if right.is_empty() {
                    String::new()
                } else {
                    format!("{right} {}", preview(b))
                })
                .on_press(open(Mode::Entry(n))),
            );
        if !read_only {
            entry = entry.child(
                row().w(32.).justify_end().child(
                    interactive(
                        row()
                            .role("button")
                            .size(26., 26.)
                            .center()
                            .radius(4.)
                            .key(format!("remove-entry-{n}"))
                            .label(format!("Remove {target}"))
                            .on_press(open(Mode::Remove(n))),
                    )
                    .hover(RED.alpha(0.12))
                    .child(rune::icon(&REMOVE_ENTRY, 14.).color(MUTED)),
                ),
            );
        }
        rows = rows.child(entry);
    }
    if count == 0 {
        rows = rows.child(label("No matches on this page", 13., MUTED).padding(18.));
    }
    #[cfg(target_arch = "wasm32")]
    if compact() && count > 0 {
        rows = mobile::panel(
            "collection",
            serde_json::to_string(&(&d.key, &i.filter.text, i.cursors.len())).unwrap(),
            (read_only, &d.kind, visible),
        );
    }
    let mut pages = row()
        .w_full()
        .h(42.)
        .px(18.)
        .fill(PANEL)
        .border_sides([1., 0., 0., 0.], LINE)
        .center_y()
        .gap(8.)
        .child(label(
            format!("{count} shown  ·  {} total", d.len),
            12.,
            MUTED,
        ))
        .child(spacer());
    if !i.cursors.is_empty() || d.next.is_some() {
        pages = pages.child(label(format!("Page {}", i.cursors.len() + 1), 12., MUTED));
    }
    if i.cursors.len() > 1 {
        pages = pages.child(button("First", |s| page(s, Navigation::First)));
    }
    if !i.cursors.is_empty() {
        pages =
            pages.child(button("Previous", |s| page(s, Navigation::Previous)).key("previous-page"));
    }
    if d.next.is_some() {
        pages = pages.child(button("Next", |s| page(s, Navigation::Next)).key("next-page"));
    }
    col()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .child(tools)
        .child(col().w_full().grow(1.).min_h(0.).child(heading).child(rows))
        .child(pages)
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let i = &s.inspector;
    let mut pane = col().grow(1.).min_w(0.).h_full().fill(BG);
    if i.mode == Mode::Create {
        return pane.child(create_form(i)).child(editor(i, cx, s.read_only));
    }
    if i.detail.kind.is_empty() {
        return pane.center().child(label(
            if s.busy {
                "Loading key…"
            } else {
                "Select a key to inspect its value"
            },
            14.,
            MUTED,
        ));
    }
    pane = pane.child(header(s));
    pane.child(match i.mode {
        Mode::Rename | Mode::Expire => metadata_form(i)
            .padding(18.)
            .border_sides([1., 0., 0., 0.], LINE),
        Mode::Delete | Mode::Remove(_) => confirm(i).mx(18.),
        Mode::Browse if i.detail.kind != "string" => table(i, s.read_only),
        Mode::Browse if i.detail.rows.is_empty() => {
            label("Value unavailable", 14., MUTED).padding(18.)
        }
        _ => editor(i, cx, s.read_only),
    })
}

// Work with original token slices. Re-serializing a JSON map could silently
// reorder keys, drop duplicate fields, or round numbers beyond 64 bits.
fn tokens(source: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    let bytes = source.as_bytes();
    std::iter::from_fn(move || {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let start = at;
        let first = *bytes.get(at)?;
        at += 1;
        match first {
            b'"' => {
                while at < bytes.len() {
                    let b = bytes[at];
                    at += 1;
                    if b == b'"' {
                        break;
                    }
                    if b == b'\\' && at < bytes.len() {
                        at += 1;
                    }
                }
            }
            b'{' | b'}' | b'[' | b']' | b',' | b':' => (),
            _ => {
                while at < bytes.len()
                    && !bytes[at].is_ascii_whitespace()
                    && !b"{}[],:\"".contains(&bytes[at])
                {
                    at += 1;
                }
            }
        }
        Some((start, &source[start..at]))
    })
}

fn highlight(source: &str) -> Vec<Span> {
    let mut tokens = tokens(source).peekable();
    let mut spans = Vec::new();
    while let Some((at, token)) = tokens.next() {
        let color = match token.as_bytes()[0] {
            b'"' if tokens.peek().is_some_and(|(_, next)| *next == ":") => tint("string"),
            b'"' => GREEN,
            b'0'..=b'9' | b'-' => ACCENT,
            b't' | b'f' | b'n' => RED,
            _ => continue,
        };
        spans.push(Span::new(at, at + token.len()).color(color));
    }
    spans
}

fn pretty(source: &str) -> Result<String, String> {
    format_document(source, EDIT_LIMIT)
}
fn format_document(source: &str, limit: usize) -> Result<String, String> {
    serde_json::from_str::<serde::de::IgnoredAny>(source).map_err(|e| e.to_string())?;
    let mut out = String::new();
    let mut depth = 0;
    let mut prev = "";
    for (_, token) in tokens(source) {
        let close = matches!(token, "]" | "}");
        if close {
            depth -= 1;
        }
        let opened = matches!(prev, "[" | "{");
        if (opened && !close) || prev == "," || (close && !opened) {
            out.push('\n');
            for _ in 0..depth {
                out.push_str("  ");
            }
        }
        if prev == ":" {
            out.push(' ');
        }
        out.push_str(token);
        if out.len() > limit {
            return Err(
                "Indented JSON exceeds the display budget. The original value is unchanged.".into(),
            );
        }
        if matches!(token, "[" | "{") {
            depth += 1;
        }
        prev = token;
    }
    Ok(out)
}

fn format_json(s: &mut State) {
    match pretty(&s.inspector.value.text) {
        Ok(out) => {
            s.error = None;
            s.inspector.copied = None;
            s.inspector.value.replace_text(out);
        }
        Err(e) => s.error = Some(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn format_preserves_exact_tokens() {
        let source = r#"{"é":"a\",🙃","z":123456789012345678901234,"é":[{},true]}"#;
        let formatted = pretty(source).unwrap();
        let lexemes = |src: &str| {
            tokens(src)
                .map(|(_, token)| token.to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(lexemes(source), lexemes(&formatted));
        assert_eq!(pretty(&formatted).unwrap(), formatted);
        assert!(pretty("{broken").is_err());
    }
    #[test]
    fn prefilled_namespace_is_not_a_draft_until_edited() {
        let mut i = Inspector::default();
        i.create_in("geo:snapshot:");
        assert_eq!(i.name.text, "geo:snapshot:");
        assert!(!i.dirty());
        i.name.insert("regions");
        assert_eq!(i.name.text, "geo:snapshot:regions");
        assert!(i.dirty());
    }

    #[test]
    fn paged_values_round_trip_without_splitting_unicode_or_hex() {
        let mut i = Inspector::default();
        for source in ["aé🌲".repeat(9000), format!("hex:{}", "a0".repeat(25000))] {
            i.load(Detail {
                kind: "string".into(),
                rows: vec![(String::new(), source.clone())],
                ..Default::default()
            });
            assert!(!i.dirty());
            assert!(i.value.text.is_empty());
            let c = i.chunk.as_mut().unwrap();
            let n = (source.len() - prefix(&source)).div_ceil(BLOCK);
            for idx in 0..n {
                let range = block_range(&source, idx);
                assert_eq!(block_at(&source, range.start), idx);
                assert!(source.get(range).is_some());
            }
            c.editing = true;
            let draft = &source[prefix(&source)..];
            assert_eq!(c.replace(&source, draft).unwrap(), source);
            if source.starts_with("hex:") {
                assert!(c.replace(&source, "ff0").is_err());
                assert!(c.replace(&source, "zz").is_err());
            }
        }
    }

    #[test]
    fn large_document_shortcuts_spacing_and_editing() {
        let line =
            "  {\"Title\": \"Oceania\", \"TitleES\": \"Oceanía\", \"TitleDE\": \"Ozeanien\"},\n";
        let data = format!("[\n{}  {{}}\n]", line.repeat(500));
        let mut state = State {
            current: Session {
                page: Page::Browser,
                url: "redis://localhost".into(),
                show_detail: true,
                ..Default::default()
            },
            ..Default::default()
        };
        state.inspector.load(Detail {
            key: "json".into(),
            kind: "string".into(),
            len: data.len() as u64,
            rows: vec![(String::new(), data.clone())],
            ..Default::default()
        });
        let mut rt = rune::Runtime::new(
            state,
            crate::view,
            (1280., 760.),
            rune::Env {
                system_dark: true,
                scale: 1.,
            },
        );
        rt.on_key = Some(crate::shortcut);
        rt.frame(0.);
        let command = |rt: &mut rune::Runtime<State>, ch, shift| {
            rt.key(rune::KeyEvent {
                key: rune::Key::Command(ch),
                mods: rune::Mods {
                    cmd: true,
                    shift,
                    ..Default::default()
                },
            });
            rt.frame(0.016);
        };
        let click = |rt: &mut rune::Runtime<State>, key| {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.016);
        };
        let boundary = block_boundary(&data, 1);
        let height = rt.presented("block-1").unwrap().0[1] - rt.presented("block-0").unwrap().0[1];
        assert_eq!(height, data[..boundary].lines().count() as f32 * LEADING);
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        let [x, y, _, _] = rt.presented("value-block-0").unwrap().0;
        rt.pointer_down(x + 4., y + 9.);
        rt.pointer_up(x + 4., y + 9.);
        rt.frame(0.016);
        command(&mut rt, 'a', false);
        command(&mut rt, 'c', false);
        assert!(clipboard.text().unwrap().as_str() == data);
        command(&mut rt, 'f', false);
        rt.paste("Oceanía");
        rt.frame(0.016);
        assert_eq!(rt.state.inspector.find.text, "Oceanía");
        click(&mut rt, "next-match");
        click(&mut rt, "edit-value");
        assert_eq!(rt.state.inspector.value.selected(), "Oceanía");
        assert!(rt.state.inspector.value.text == data);
        rt.state
            .inspector
            .value
            .set_selection(boundary - 2, boundary + 2);
        rt.paste("changed");
        rt.frame(0.016);
        let mut expected = data.clone();
        expected.replace_range(boundary - 2..boundary + 2, "changed");
        assert!(rt.state.inspector.value.text == expected);
        assert!(rt.state.inspector.dirty());
        command(&mut rt, 'f', false);
        assert!(rt.state.inspector.find.focused);
        rt.paste("changed");
        rt.frame(0.016);
        click(&mut rt, "next-match");
        assert_eq!(rt.state.inspector.value.selected(), "changed");
        click(&mut rt, "cancel-value");
        assert!(!rt.state.inspector.dirty());
        assert!(rt.state.inspector.original() == data);
        command(&mut rt, 'f', true);
        assert!(rt.state.browser.search.focused);
        rt.update(|s, _| s.read_only = true);
        rt.frame(0.016);
        assert!(rt.find("edit-value").is_none());
        rt.update(|s, _| s.close_inspector());
        rt.frame(0.016);
        command(&mut rt, 'f', false);
        assert!(rt.state.browser.search.focused);
    }

    #[test]
    fn select_all_copies_the_displayed_json_across_unmounted_blocks() {
        for pretty in [false, true] {
            let repeats = if pretty { 9000 } else { 500_000 };
            let raw = format!(r#"{{"rules":["{}","end"]}}"#, "Rīga🦀".repeat(repeats));
            let mut state = State {
                current: Session {
                    url: "redis://localhost".into(),
                    page: Page::Browser,
                    show_detail: true,
                    ..Default::default()
                },
                ..Default::default()
            };
            state.inspector.load(Detail {
                kind: "string".into(),
                len: raw.len() as u64,
                rows: vec![(String::new(), raw.clone())],
                ..Default::default()
            });
            let expected = if pretty {
                let formatted = format_document(&raw, raw.len() * 2).unwrap();
                let c = state.inspector.chunk.as_mut().unwrap();
                c.formatted = Some(formatted.clone());
                c.set_pretty(true);
                formatted
            } else {
                raw.clone()
            };
            let mut rt = rune::Runtime::new(
                state,
                |s, cx| row().w_full().h_full().child(view(s, cx)),
                (840., 630.),
                rune::Env {
                    system_dark: true,
                    scale: 1.,
                },
            );
            rt.on_key = Some(crate::shortcut);
            let clipboard = rune::clipboard::memory();
            rt.use_clipboard(&clipboard);
            rt.frame(0.);
            let [x, y, _, _] = rt.presented("block-0").unwrap().0;
            rt.pointer_down(x + 135., y + 9.);
            rt.pointer_up(x + 135., y + 9.);
            rt.frame(0.016);
            for command in ['a', 'c'] {
                rt.key(rune::KeyEvent {
                    key: rune::Key::Command(command),
                    mods: rune::Mods {
                        cmd: true,
                        ..Default::default()
                    },
                });
                rt.frame(0.016);
                assert!(rt.find("block-50").is_none());
            }
            let copied = clipboard.text().expect("selected JSON on clipboard");
            assert_eq!(copied.len(), expected.len());
            assert!(copied.as_str() == expected);
            rt.update(|_, tx| tx.select_text("value-block-0", 0..1));
            rt.frame(0.016);
            rt.key(rune::KeyEvent {
                key: rune::Key::Command('c'),
                mods: rune::Mods {
                    cmd: true,
                    ..Default::default()
                },
            });
            rt.frame(0.016);
            assert!(clipboard.text().unwrap().as_str() == "{");
        }
    }

    #[test]
    fn large_value_is_virtualized_and_searchable_to_the_last_byte() {
        let mut state = State::default();
        let data = format!(
            "[{}{}]",
            r#"{"id":123,"name":"Paris"},"#.repeat(820000),
            r#"{"id":999,"name":"Rīga"}"#
        );
        assert!(data.len() > 20 * 1024 * 1024);
        let offset = data.find("Rīga").unwrap();
        let index = block_at(&data, offset);
        state.inspector.load(Detail {
            kind: "string".into(),
            len: data.len() as u64,
            rows: vec![(String::new(), data)],
            ..Default::default()
        });
        state.inspector.find = TextEdit::new("Rīga");
        let mut rt = rune::Runtime::new(
            state,
            |s, cx| row().w_full().h_full().child(view(s, cx)),
            (840., 630.),
            rune::Env {
                system_dark: true,
                scale: 1.,
            },
        );
        rt.frame(0.);
        assert!(rt.find("block-0").is_some());
        assert!(rt.find(&format!("block-{index}")).is_none());
        let (x, y) = rt.find("next-match").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..4 {
            rt.frame(0.016);
        }
        assert_eq!(
            rt.state
                .inspector
                .chunk
                .as_ref()
                .unwrap()
                .hit
                .as_ref()
                .unwrap()
                .start,
            offset
        );
        let (_, pos) = rt.find("needle").expect("match is mounted");
        assert!(
            (0. ..630.).contains(&pos),
            "match should be on screen ({pos})"
        );
    }
    #[test]
    fn formatting_preserves_the_original_until_an_edited_draft_is_saved() {
        let mut s = State::default();
        let data = format!(
            "[{}{}]",
            r#"{"id":123,"name":"Paris"},"#.repeat(5000),
            r#"{"id":2}"#
        );
        s.inspector.load(Detail {
            kind: "string".into(),
            rows: vec![(String::new(), data.clone())],
            ..Default::default()
        });
        let mut tx = rune::Tx::default();
        toggle_json(&mut s, &mut tx);
        for _ in 0..500 {
            if s.inspector.tick(&mut tx) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let c = s.inspector.chunk.as_ref().unwrap();
        assert!(c.pretty);
        assert!(c.displayed(&data).contains("\n    \"id\": 123"));
        assert!(!s.inspector.dirty());
        edit_document(&mut s, &mut tx);
        assert!(s.inspector.value.text.contains("\n    \"id\": 123"));
        assert!(!s.inspector.dirty());
        s.inspector.value.insert(" ");
        assert!(s.inspector.dirty());
        cancel_document(&mut s);
        assert!(!s.inspector.dirty());
        toggle_json(&mut s, &mut tx);
        assert_eq!(s.inspector.original(), data);
        assert!(!s.inspector.chunk.as_ref().unwrap().pretty);
    }
    #[test]
    fn cursor_history_commits_on_successful_navigation() {
        let mut i = Inspector::default();
        let d = Detail {
            kind: "hash".into(),
            key: "test".into(),
            rows: vec![("field".into(), "before".into())],
            ..Default::default()
        };
        i.load(d.clone());
        for cursor in ["31", "92", "92", "31", ""] {
            i.request_cursor(cursor);
            i.load(d.clone());
            assert_eq!(i.reload_cursor(), cursor);
        }
        assert!(i.cursors.is_empty());
        i.begin(Mode::Remove(0));
        assert_eq!(
            i.expected(&Request::Remove {
                key: "test".into(),
                kind: "hash".into(),
                field: "field".into()
            })
            .as_deref(),
            Some("before")
        );
    }

    #[test]
    fn drafts_never_mutate_loaded_values() {
        let mut i = Inspector::default();
        i.load(Detail {
            kind: "string".into(),
            rows: vec![(String::new(), "before".into())],
            ..Default::default()
        });
        assert!(!i.dirty());
        i.value.replace_text("after");
        assert!(i.dirty());
        i.begin(Mode::Browse);
        assert!(!i.dirty());
        assert_eq!(i.value.text, "before");
    }

    #[test]
    fn string_sizes_use_decimal_units() {
        assert_eq!(si_bytes(0), "0 B");
        assert_eq!(si_bytes(999), "999 B");
        assert_eq!(si_bytes(1_000), "1 kB");
        assert_eq!(si_bytes(1_536), "1.54 kB");
        assert_eq!(si_bytes(999_999), "1 MB");
        assert_eq!(si_bytes(1_250_000), "1.25 MB");
    }

    #[test]
    fn byte_toggle_works_read_only_and_survives_key_changes() {
        let mut state = State {
            current: Session {
                read_only: true,
                ..Default::default()
            },
            ..Default::default()
        };
        state.inspector.load(Detail {
            kind: "string".into(),
            len: 1_536,
            ..Default::default()
        });
        let mut rt = rune::Runtime::new(
            state,
            |s, _| header(s),
            (420., 100.),
            rune::Env {
                system_dark: true,
                scale: 1.,
            },
        );
        let size = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("value-size"))
                .and_then(|e| e.label)
                .unwrap()
        };
        rt.frame(0.);
        assert_eq!(size(&rt), "1.54 kB");
        rt.click("value-size");
        assert_eq!(size(&rt), "1536 bytes");
        rt.state.inspector.load(Detail {
            key: "next".into(),
            kind: "string".into(),
            len: 1,
            ..Default::default()
        });
        rt.invalidate();
        rt.frame(0.);
        assert_eq!(size(&rt), "1 byte");
        rt.click("value-size");
        assert_eq!(size(&rt), "1 B");
        rt.state.inspector.detail.kind = "hash".into();
        rt.invalidate();
        rt.frame(0.);
        assert!(rt.find("value-size").is_none());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("1 field"))
        );
    }

    #[test]
    fn countdown_digits_and_set_ttl_stay_aligned() {
        let mut rt = rune::Runtime::new(
            State::default(),
            |s, _| {
                col()
                    .child(header(s))
                    // Measure the text separately from the space reserved for unit changes.
                    .child(row().child(ttl_label(s.inspector.detail.ttl).min_w(0.).key("digits")))
            },
            (690., 180.),
            rune::Env {
                system_dark: true,
                scale: 1.,
            },
        );
        let mut positions = |seconds| {
            rt.state.inspector.detail.ttl = seconds;
            rt.invalidate();
            rt.frame(0.);
            let button = rt
                .elements()
                .into_iter()
                .find(|e| e.label.as_deref() == Some("Set TTL"))
                .unwrap();
            (rt.find("digits").unwrap().0, button.rect[0])
        };
        let initial = positions(3599);
        for seconds in [3591, 3590, 3589, 600, 599, 60, 59, 10, 9, 0] {
            assert_eq!(positions(seconds), initial, "{}", ttl(seconds));
        }
        for seconds in [3600, 86399, 86400] {
            assert_eq!(positions(seconds).1, initial.1, "{}", ttl(seconds));
        }
    }

    #[test]
    fn read_only_shows_values_without_write_controls() {
        let mut state = State {
            current: Session {
                read_only: true,
                ..Default::default()
            },
            ..Default::default()
        };
        state.inspector.load(Detail {
            key: "cache:items".into(),
            kind: "string".into(),
            rows: vec![(String::new(), r#"{"key":1}"#.into())],
            ..Default::default()
        });
        let mut rt = rune::Runtime::new(
            state,
            |s, cx| row().w_full().h_full().child(view(s, cx)),
            (690., 530.),
            rune::Env {
                system_dark: true,
                scale: 1.,
            },
        );
        rt.frame(0.);
        assert!(rt.find("value-editor").is_some());
        for hidden in ["delete-key", "save-value", "format-value"] {
            assert!(rt.find(hidden).is_none());
        }
        assert_eq!(ttl(-3), "TTL unavailable");
    }

    #[test]
    fn typing_a_json_draft_hides_destructive_actions() {
        let mut state = State::default();
        state.inspector.load(Detail {
            kind: "string".into(),
            key: "cache:profile".into(),
            rows: vec![(String::new(), String::new())],
            ..Default::default()
        });
        let mut rt = rune::Runtime::new(
            state,
            |s, cx| row().w_full().h_full().child(view(s, cx)),
            (565., 560.),
            rune::Env {
                system_dark: true,
                scale: 1.,
            },
        );
        rt.frame(0.);
        assert!(rt.find("delete-key").is_some());
        let (x, y) = rt.find("value-editor").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.paste(r#"{"flag":true}"#);
        rt.frame(0.016);
        assert!(rt.state.inspector.dirty());
        assert!(rt.find("delete-key").is_none());
        let (x, y) = rt.find("format-value").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        assert!(rt.state.inspector.value.text.contains('\n'));
        assert!(rt.state.inspector.detail.rows[0].1.is_empty());
    }
}

//! Diagnostics for the current connection. Commands and replies stay in memory.
use super::*;
use rune::{Key as InputKey, Shape, Tx, canvas};
use std::collections::{HashMap, VecDeque};
use std::time::Duration;
use web_time::Instant;

const RUNNING_DELAY: Duration = Duration::from_millis(150);

const MAX_HISTORY: usize = 60;
const MAX_SAMPLES: usize = 60;

#[derive(Clone, Copy, PartialEq, Debug)]
enum HistorySource {
    Chart(usize),
    Keyboard,
}

#[derive(Default)]
pub struct Tools {
    command: TextEdit,
    filter: TextEdit,
    log: VecDeque<Entry>,
    pending_entry: Option<Entry>,
    history: VecDeque<String>,
    position: Option<usize>,
    draft: String,
    samples: VecDeque<Sample>,
    node: Option<String>,
    node_samples: HashMap<String, VecDeque<Sample>>,
    cursor: Option<(HistorySource, usize)>,
    confirm: Option<String>,
}

struct Sample {
    values: [u64; 4],
    time: chrono::DateTime<chrono::Local>,
    memory: String,
}

struct Entry {
    command: String,
    hidden: bool,
    started: Instant,
    reply: Option<String>,
    error: bool,
    elapsed_ms: u128,
}

impl Tools {
    pub fn output(&mut self, text: String) {
        self.finish(text, false);
    }

    pub fn failed(&mut self, message: String) {
        self.finish(message, true);
    }

    fn finish(&mut self, text: String, error: bool) {
        self.publish_pending();
        if let Some(entry) = self.log.back_mut().filter(|e| e.reply.is_none()) {
            entry.elapsed_ms = entry.started.elapsed().as_millis();
            entry.error = error;
            entry.reply = Some(text);
        }
    }

    pub fn sample(&mut self, stats: &Stats) {
        let now = chrono::Local::now();
        let record = |history: &mut VecDeque<Sample>, stats: &Stats| {
            history.push_back(Sample {
                values: [stats.size, stats.memory_bytes(), stats.ops, stats.clients],
                time: now,
                memory: stats.memory.clone(),
            });
            if history.len() > MAX_SAMPLES {
                history.pop_front();
            }
        };
        // Track the endpoint, not its position in the slot map. A failover can
        // reorder nodes or remove the one being inspected.
        self.node_samples
            .retain(|address, _| stats.nodes().any(|(a, _)| a == address));
        if self.node.as_ref().is_some_and(|a| {
            !stats
                .nodes()
                .any(|(address, stats)| address == a && stats.is_some())
        }) {
            self.select_node(None);
        }
        if self.history_samples().len() == MAX_SAMPLES
            && let Some((_, i)) = &mut self.cursor
        {
            *i = i.saturating_sub(1);
        }
        record(&mut self.samples, stats);
        for (address, sample) in stats.nodes() {
            let Some(node) = sample else { continue };
            record(
                self.node_samples.entry(address.to_owned()).or_default(),
                node,
            );
        }
    }

    fn history_samples(&self) -> &VecDeque<Sample> {
        self.node
            .as_ref()
            .and_then(|a| self.node_samples.get(a))
            .unwrap_or(&self.samples)
    }

    fn select_node(&mut self, address: Option<String>) {
        self.node = address;
        self.filter.clear();
        self.clear_cursor();
    }

    pub fn clear_cursor(&mut self) {
        self.cursor = None;
    }
    pub fn cancel_confirmation(&mut self) {
        self.confirm = None;
    }

    fn set_command(&mut self, text: &str) {
        self.cancel_confirmation();
        self.position = None;
        self.command.replace_text(text);
    }

    fn complete(&mut self) -> bool {
        let text = self.command.text.trim_start();
        if self.command.focus != self.command.text.len()
            || self.command.focus != self.command.anchor
            || text.contains(char::is_whitespace)
        {
            return false;
        }
        let Some(syntax) = suggestions(text).next() else {
            return false;
        };
        let name = verb(syntax);
        self.set_command(&format!("{name} "));
        true
    }

    fn recall(&mut self, previous: bool) -> bool {
        self.cancel_confirmation();
        let len = self.history.len();
        if len == 0 || (!previous && self.position.is_none()) {
            return false;
        }
        if self.position.is_none() {
            self.draft.clone_from(&self.command.text);
        }
        let current = self.position.unwrap_or(len);
        let index = if previous {
            current.saturating_sub(1)
        } else {
            current + 1
        };
        self.position = (index < len).then_some(index);
        self.command
            .replace_text(self.history.get(index).unwrap_or(&self.draft));
        true
    }

    fn record(&mut self, command: &str) {
        // Keep credentials out of visible scrollback and history navigation.
        let secret = shell_words::split(command)
            .map(|parts| {
                let name = parts
                    .first()
                    .map(|p| p.to_ascii_uppercase())
                    .unwrap_or_default();
                let subcommand = parts.get(1).map(|p| p.to_ascii_uppercase());
                match name.as_str() {
                    "AUTH" | "MIGRATE" => true,
                    "HELLO" => parts.iter().any(|arg| arg.eq_ignore_ascii_case("auth")),
                    "CONFIG" => subcommand.as_deref() == Some("SET"),
                    "ACL" => subcommand.as_deref() == Some("SETUSER"),
                    _ => false,
                }
            })
            .unwrap_or(true);
        if !secret && self.history.back().is_none_or(|last| last != command) {
            self.history.push_back(command.to_owned());
            if self.history.len() > MAX_HISTORY {
                self.history.pop_front();
            }
        }
        self.position = None;
        self.draft.clear();
        self.command.clear();
        self.cancel_confirmation();
        self.pending_entry = Some(Entry {
            hidden: secret,
            command: if secret {
                "(command hidden)".into()
            } else {
                command.into()
            },
            started: Instant::now(),
            reply: None,
            error: false,
            elapsed_ms: 0,
        });
    }

    // Keep the entire row out of both transcripts until it has a reply or
    // crosses the threshold. This also avoids evicting a history row early.
    fn publish_pending(&mut self) -> bool {
        let Some(entry) = self.pending_entry.take() else {
            return false;
        };
        self.log.push_back(entry);
        if self.log.len() > MAX_HISTORY {
            self.log.pop_front();
        }
        true
    }

    pub fn poll_command(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let Some(entry) = &self.pending_entry else {
            return false;
        };
        let elapsed = now.saturating_duration_since(entry.started);
        if elapsed < RUNNING_DELAY {
            tx.wake_after(RUNNING_DELAY - elapsed);
            return false;
        }
        self.publish_pending()
    }
}

fn focus_command(tx: &mut Tx) {
    // On touch, only a deliberate tap in the prompt should open the keyboard.
    if !compact() {
        tx.focus("command", false);
    }
}

fn run(s: &mut State, tx: &mut Tx) {
    let line = s.tools.command.text.trim().to_owned();
    focus_command(tx);
    if s.busy || line.is_empty() {
        return;
    }
    if !s.read_only && warning(&line).is_some() {
        s.tools.confirm = Some(line);
        return;
    }
    execute(s, tx, line)
}

fn confirm(s: &mut State, tx: &mut Tx) {
    if s.busy {
        return;
    }
    if let Some(line) = s.tools.confirm.take()
        && line == s.tools.command.text.trim()
    {
        execute(s, tx, line)
    }
}

fn execute(s: &mut State, tx: &mut Tx, line: String) {
    focus_command(tx);
    s.tools.record(&line);
    tx.scroll_to_bottom_instant("transcript");
    s.send(Request::Console(line));
    if s.busy {
        tx.wake_after(RUNNING_DELAY);
    }
}

// Keep layout fast for large replies. Copy always takes the full backend result.
fn preview(text: &str) -> String {
    let end = text
        .match_indices('\n')
        .nth(100)
        .map_or(text.len(), |(i, _)| i);
    let end = text.floor_char_boundary(end.min(8192));
    if end == text.len() {
        text.to_owned()
    } else {
        format!(
            "{}\n… Use Copy to get the rest of the response.",
            &text[..end]
        )
    }
}

// Local hints require no COMMAND permission. Unknown commands still go to Redis.
const COMMANDS: &[&str] = &[
    "GET key",
    "SET key value [NX|XX] [EX seconds|PX ms|KEEPTTL]",
    "SCAN cursor [MATCH pattern] [COUNT count] [TYPE type]",
    "HGET key field",
    "HGETALL key",
    "HSET key field value [field value …]",
    "HDEL key field [field …]",
    "HEXISTS key field",
    "HINCRBY key field increment",
    "HKEYS key",
    "HLEN key",
    "HMGET key field [field …]",
    "HSCAN key cursor [MATCH pattern] [COUNT count]",
    "HVALS key",
    "INCR key",
    "INCRBY key increment",
    "INFO [section]",
    "APPEND key value",
    "DBSIZE",
    "DECR key",
    "DECRBY key decrement",
    "DEL key [key …]",
    "DUMP key",
    "ECHO message",
    "EXISTS key [key …]",
    "EXPIRE key seconds [NX|XX|GT|LT]",
    "EXPIREAT key timestamp",
    "GETDEL key",
    "GETEX key [EX seconds|PX ms|PERSIST]",
    "GETRANGE key start end",
    "LLEN key",
    "LINDEX key index",
    "LPUSH key element [element …]",
    "LPOP key [count]",
    "LRANGE key start stop",
    "LREM key count element",
    "LSET key index element",
    "LTRIM key start stop",
    "MEMORY USAGE key [SAMPLES count]",
    "MGET key [key …]",
    "MSET key value [key value …]",
    "PERSIST key",
    "PEXPIRE key milliseconds",
    "PING [message]",
    "PTTL key",
    "PUBLISH channel message",
    "RANDOMKEY",
    "RENAME key newkey",
    "RENAMENX key newkey",
    "RPOP key [count]",
    "RPUSH key element [element …]",
    "SADD key member [member …]",
    "SCARD key",
    "SISMEMBER key member",
    "SLOWLOG GET [count]",
    "SMEMBERS key",
    "SREM key member [member …]",
    "SSCAN key cursor [MATCH pattern] [COUNT count]",
    "STRLEN key",
    "TIME",
    "TTL key",
    "TYPE key",
    "UNLINK key [key …]",
    "XADD key * field value [field value …]",
    "XINFO STREAM key",
    "XLEN key",
    "XRANGE key start end [COUNT count]",
    "XREVRANGE key end start [COUNT count]",
    "ZADD key score member [score member …]",
    "ZCARD key",
    "ZCOUNT key min max",
    "ZINCRBY key increment member",
    "ZRANGE key start stop [REV] [WITHSCORES]",
    "ZRANK key member",
    "ZREM key member [member …]",
    "ZSCAN key cursor [MATCH pattern] [COUNT count]",
    "ZSCORE key member",
];

fn verb(syntax: &str) -> &str {
    syntax.split_once(' ').map_or(syntax, |(v, _)| v)
}

fn suggestions(text: &str) -> impl Iterator<Item = &'static str> {
    let text = text.trim_start();
    let prefix = text
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    let args = text.len() > prefix.len();
    let exact = COMMANDS.iter().copied().find(|s| verb(s) == prefix);
    exact
        .into_iter()
        .chain(COMMANDS.iter().copied().filter(move |s| {
            !args && !prefix.is_empty() && verb(s) != prefix && verb(s).starts_with(&prefix)
        }))
}

fn warning(line: &str) -> Option<&'static str> {
    // Parse exactly like the backend, including quoted verbs and escaped characters.
    let args = shell_words::split(line).ok()?;
    let op = args.first()?.to_ascii_uppercase();
    let sub = args.get(1).map(|s| s.to_ascii_uppercase());
    match op.as_str() {
        "FLUSHALL" => Some("Delete every key in every database on this server?"),
        "FLUSHDB" => Some("Delete every key in this database?"),
        "SHUTDOWN" => Some("Shut down this Redis server?"),
        "SWAPDB" => Some("Swap the contents of these two databases?"),
        "REPLICAOF" | "SLAVEOF" => Some("Change replication and potentially replace local data?"),
        "DEL" | "UNLINK" | "GETDEL" => Some("Delete the specified keys?"),
        "SCRIPT" | "FUNCTION" if sub.as_deref() == Some("FLUSH") => {
            Some("Remove all stored scripts or functions?")
        }
        "CONFIG" if sub.as_deref() == Some("SET") => Some("Change the server configuration?"),
        _ => None,
    }
}

fn action(title: &str, f: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    interactive(
        row()
            .px(7.)
            .h(24.)
            .center()
            .role("button")
            .label(title)
            .radius(4.)
            .on_press(f),
    )
    .child(label(title, 12., MUTED))
}
fn reuse(text: &str) -> El {
    let command = text.to_owned();
    action("Reuse", move |s, tx| {
        s.tools.set_command(&command);
        focus_command(tx);
    })
    .help("Load the command for editing without running it")
}

fn entry_view(i: usize, entry: &Entry) -> El {
    let mut line = row()
        .w_full()
        .h(28.)
        .items_center()
        .gap(4.)
        .child(mono("›", 17., ACCENT))
        .child(
            mono(&entry.command, 13., FG)
                .ml(5.)
                .grow(1.)
                .min_w(0.)
                .truncate()
                .selectable(true),
        );
    if !entry.hidden {
        line = line
            .child(
                reuse(&entry.command)
                    .label(format!("Reuse command {}", i + 1))
                    .key(format!("reuse-command-{i}")),
            )
            .child(
                action("Copy command", move |s, tx| {
                    if let Some(item) = s.tools.log.get(i).filter(|e| !e.hidden) {
                        copy_text(tx, &item.command);
                    }
                })
                .label(format!("Copy command {}", i + 1)),
            );
    }
    if entry.reply.is_some() {
        line = line
            .child(
                action("Copy reply", move |s, tx| {
                    if let Some(reply) = s.tools.log.get(i).and_then(|item| item.reply.as_ref()) {
                        copy_text(tx, reply);
                    }
                })
                .key(format!("copy-reply-{i}"))
                .label(format!("Copy reply {}", i + 1)),
            )
            .child(mono(format!("{} ms", entry.elapsed_ms), 11., MUTED).ml(8.));
    }
    let output = entry
        .reply
        .as_deref()
        .map(preview)
        .unwrap_or_else(|| "Running…".into());
    col()
        .w_full()
        .gap(4.)
        .py(8.)
        .px(18.)
        .border_sides([0., 0., 1., 0.], LINE)
        .child(line)
        .child(
            mono(output, 13., if entry.error { RED } else { GREEN })
                .w_full()
                .pl(15.)
                .wrap_anywhere()
                .selectable(true),
        )
}

// Key hints are local and never trigger a Redis scan while the user is typing.
// Complete a simple first argument only. Existing quoted arguments are left intact.
fn key_hint(s: &State) -> Option<String> {
    let edit = &s.tools.command;
    if edit.focus != edit.text.len() || edit.focus != edit.anchor {
        return None;
    }
    let text = edit.text.trim_start();
    let (cmd, prefix) = text.split_once(char::is_whitespace)?;
    if prefix.contains(char::is_whitespace) || prefix.contains(['\\', '"', '\'']) {
        return None;
    }
    let syntax = suggestions(text).next()?;
    if !matches!(syntax.split_whitespace().nth(1), Some("key")) {
        return None;
    }
    let name = s
        .browser
        .names(prefix)
        .find(|key| key.len() <= 1024 && !key.contains(char::is_control))?;
    Some(format!(
        "{} {} ",
        cmd.to_ascii_uppercase(),
        shell_words::quote(name)
    ))
}
fn command_help(s: &State) -> El {
    let text = s.tools.command.text.trim_start();
    if let Some(line) = key_hint(s) {
        return row()
            .w_full()
            .h(24.)
            .gap(8.)
            .items_center()
            .child(
                mono(line.trim_end(), 12., ACCENT)
                    .truncate_middle()
                    .min_w(0.)
                    .grow(1.),
            )
            .child(label("Tab to complete", 11.5, MUTED));
    }
    let mut hints = row().h(24.).w_full().gap(5.).items_center();
    let mut suggestions = suggestions(text);
    if let Some(first) = suggestions.next() {
        hints = hints.child(mono(first, 12., ACCENT).truncate().min_w(0.).shrink());
        if !text.contains(char::is_whitespace) {
            for syntax in suggestions.take(3) {
                hints = hints.child(action(verb(syntax), move |s, tx| {
                    s.tools.set_command(&format!("{} ", verb(syntax)));
                    focus_command(tx);
                }));
            }
            hints = hints
                .child(spacer())
                .child(label("Tab to complete", 11.5, MUTED));
        }
    } else {
        hints = hints.child(label(
            "↑ ↓  History        Tab  Complete        Return  Run",
            12.,
            MUTED,
        ));
    }
    hints
}

fn starters() -> El {
    let mut list = col()
        .w_full()
        .px(18.)
        .pt(16.)
        .gap(3.)
        .child(bold("Try a command", 13., MUTED).mb(6.));
    for (cmd, description) in [
        ("PING", "Check the connection"),
        ("DBSIZE", "Count keys in this database"),
        ("SCAN 0 COUNT 20", "Browse the first batch of keys"),
        ("INFO memory", "Inspect memory usage"),
        ("SLOWLOG GET 5", "See the five latest slow commands"),
    ] {
        list = list.child(
            interactive(
                row()
                    .h(if compact() { 44. } else { 31. })
                    .items_center()
                    .w_full()
                    .px(8.)
                    .label(cmd)
                    .radius(4.)
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        s.tools.set_command(cmd);
                        focus_command(tx);
                    }),
            )
            .child(mono(cmd, 13., ACCENT).w(if compact() { 130. } else { 176. }))
            .child(label(description, 12.5, MUTED).min_w(0.).grow(1.).wrap()),
        );
    }
    list
}

#[cfg(target_arch = "wasm32")]
pub fn sync_prompt(s: &State, cx: &Cx<State>) {
    #[wasm_bindgen::prelude::wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name=redwoodPrompt)]
        fn prompt(rect: &[f32], text: &str, blocked: bool);
    }
    if compact()
        && s.page == Page::Console
        && !s.mobile_picker
        && !s.url.is_empty()
        && let Some(rect) = cx.window_layout("mobile-prompt")
    {
        if mobile::prompt_pending() {
            return;
        }
        prompt(
            &rect,
            &s.tools.command.text,
            s.busy || s.tools.confirm.is_some(),
        );
    } else {
        prompt(&[], "", true);
    }
}

#[cfg(target_arch = "wasm32")]
pub fn mobile_action(s: &mut State, op: &str, n: usize, value: &str, tx: &mut Tx) {
    if op == "input" || op == "submit" || op == "shortcut" {
        if s.tools.command.text != value {
            s.tools.set_command(value);
        }
        match op {
            "submit" if s.tools.confirm.is_none() => run(s, tx),
            "shortcut" => match n {
                1 | 2 => {
                    s.tools.recall(n == 1);
                }
                3 => {
                    if let Some(hint) = key_hint(s) {
                        s.tools.set_command(&hint)
                    } else {
                        s.tools.complete();
                    }
                }
                4 => s.tools.cancel_confirmation(),
                _ => {}
            },
            _ => {}
        }
        return;
    }
    let Some(entry) = s.tools.log.get(n) else {
        return;
    };
    match op {
        "reuse" if !entry.hidden => {
            let cmd = entry.command.clone();
            s.tools.set_command(&cmd);
            focus_command(tx);
        }
        "command" if !entry.hidden => copy_text(tx, &entry.command),
        "reply" => {
            if let Some(reply) = &entry.reply {
                copy_text(tx, reply)
            }
        }
        _ => {}
    }
}
pub fn console(s: &State, _: &mut Cx<State>) -> El {
    let t = &s.tools;
    let mut header = row()
        .w_full()
        .h(45.)
        .px(17.)
        .items_center()
        .gap(12.)
        .fill(PANEL)
        .border_sides([0., 0., 1., 0.], LINE)
        .child(bold("Console", 15., FG).role("heading").level(1))
        .child(mono(format!("db{}", s.db), 12., MUTED))
        .child(spacer());
    if !compact() {
        header = header.child(label("Each command uses a new connection", 12., MUTED));
    }
    if !t.log.is_empty() {
        header = header.child(
            action("Clear history", |s, _| {
                if s.busy {
                    return;
                }
                s.tools.log.clear();
                s.tools.history.clear();
                s.tools.position = None;
                s.tools.draft.clear();
                s.tools.cancel_confirmation();
            })
            .disabled(s.busy),
        );
    }
    let mut transcript = col()
        .key("transcript")
        .grow(1.)
        .min_h(0.)
        .w_full()
        .scroll(ScrollSpec { stick_bottom: true });
    if t.log.is_empty() {
        transcript = transcript.child(starters())
    }
    for (i, entry) in t.log.iter().enumerate() {
        // A log entry changes only once, when its reply lands. Typing in the prompt
        // should not reshape or rebuild up to sixty previous replies on every key.
        transcript = transcript.child(rune::memo(
            format!("reply-{i}"),
            (entry.started, entry.reply.is_some()),
            || entry_view(i, entry),
        ));
    }
    #[cfg(target_arch = "wasm32")]
    if compact() && !t.log.is_empty() {
        let last = t.log.back().unwrap();
        transcript = mobile::cached(
            "console",
            format!("{}:{}", s.server_id, s.db),
            format!("{:?}:{}", last.started, last.reply.is_some()),
            || {
                t.log
                    .iter()
                    .map(|e| {
                        (
                            &e.command,
                            e.hidden,
                            e.reply.as_deref().map(preview),
                            e.error,
                            e.elapsed_ms,
                        )
                    })
                    .collect::<Vec<_>>()
            },
        );
    }
    let prompt = input("command", &t.command, "Enter a Redis command", |s| {
        &mut s.tools.command
    })
    .label("Redis command")
    .landmark_entry()
    .font(tok::TextStyle::new(13., 450.).mono())
    .on_input_key(|s: &mut State, e, _| match e.key {
        InputKey::Up => s.tools.recall(true),
        InputKey::Down => s.tools.recall(false),
        InputKey::Tab if e.mods == Default::default() => {
            if let Some(text) = key_hint(s) {
                s.tools.set_command(&text);
                true
            } else {
                s.tools.complete()
            }
        }
        InputKey::Escape if s.tools.confirm.is_some() => {
            s.tools.cancel_confirmation();
            true
        }
        _ => false,
    })
    .on_input_change(|s: &mut State, _| {
        s.tools.position = None;
        s.tools.cancel_confirmation()
    })
    .on_submit(run);
    let mut footer = col()
        .w_full()
        .px(16.)
        .pt(10.)
        .pb(6.)
        .gap(4.)
        .fill(PANEL)
        .border_sides([1., 0., 0., 0.], LINE);
    if let Some(message) = t.confirm.as_deref().and_then(warning) {
        footer = footer.child(
            row()
                .w_full()
                .items_center()
                .gap(8.)
                .pb(7.)
                .child(
                    bold(message, 13., RED)
                        .role("alert")
                        .grow(1.)
                        .min_w(0.)
                        .wrap(),
                )
                .child(button("Cancel", |s| s.tools.cancel_confirmation()).key("cancel-command"))
                .child(
                    danger("Confirm", |_| {})
                        .key("confirm-command")
                        .on_press(confirm),
                ),
        );
    }
    let inactive = s.busy || t.command.text.trim().is_empty() || t.confirm.is_some();
    footer = footer
        .child(if compact() {
            el().key("mobile-prompt").w_full().h(42.)
        } else {
            row()
                .w_full()
                .gap(10.)
                .items_center()
                .child(mono("›", 20., ACCENT).a11y_hidden())
                .child(col().grow(1.).min_w(0.).child(prompt))
                .child(
                    primary("Run", |_| {})
                        .on_press(run)
                        .disabled(inactive)
                        .opacity(if inactive { 0.5 } else { 1. }),
                )
        })
        .child(if compact() && t.command.text.is_empty() {
            el().h(24.)
        } else {
            command_help(s)
        });
    col()
        .w_full()
        .h_full()
        .fill(BG)
        .child(header)
        .child(transcript)
        .child(footer)
}

fn nearest_sample(x: f32, width: f32, count: usize) -> Option<usize> {
    if count == 0 || width <= 0. {
        return None;
    }
    let fraction = ((x / width * 160. - 2.) / 156.).clamp(0., 1.);
    Some((fraction * (count - 1) as f32).round() as usize)
}
fn sparkline(tools: &Tools, index: usize, color: Color, cx: &Cx<State>) -> El {
    let samples = tools.history_samples();
    let key = format!("chart-{index}");
    let width = cx.layout_with(&key, |rect| rect[2]).unwrap_or_default();
    let mut shape = Shape::new().view_box(160.0, 36.0);
    for y in [4.0, 18.0, 32.0] {
        shape = shape.stroke([[0.0, y], [160.0, y]], 0.6, LINE);
    }
    let values = samples.iter().map(|sample| sample.values[index]);
    let low = values.clone().min().unwrap_or_default();
    let high = values.clone().max().unwrap_or_default();
    let points: Vec<_> = values
        .enumerate()
        .map(|(i, value)| {
            let x =
                158.0 - (samples.len() - 1 - i) as f32 * 156.0 / (samples.len() - 1).max(1) as f32;
            let y = if high == low {
                18.0
            } else {
                32.0 - 28.0 * (value - low) as f32 / (high - low) as f32
            };
            [x, y]
        })
        .collect();
    if let (Some(first), Some(last)) = (points.first(), points.last()) {
        let mut area = points.clone();
        area.extend([[last[0], 36.0], [first[0], 36.0]]);
        shape = shape
            .fill(area, color.alpha(0.10))
            .stroke(points.clone(), 1.65, color)
            .stroke([[last[0] - 0.5, last[1]], *last], 4.25, color);
    }
    if let Some((_, i)) = tools.cursor
        && let Some(&[x, y]) = points.get(i)
    {
        shape = shape
            .stroke([[x, 0.], [x, 36.]], 1., color.alpha(0.8))
            .stroke([[x - 0.1, y], [x + 0.1, y]], 8., BG)
            .stroke([[x - 0.1, y], [x + 0.1, y]], 5.5, color);
    }
    canvas(shape)
        .a11y_hidden()
        .key(key)
        .w_full()
        .h(36.0)
        .on_pointer_move_local(move |s: &mut State, p, tx| {
            if matches!(s.tools.cursor, Some((HistorySource::Keyboard, _))) {
                tx.live_only();
                return;
            }
            let next = nearest_sample(p.x, width, s.tools.history_samples().len())
                .map(|i| (HistorySource::Chart(index), i));
            if s.tools.cursor == next {
                tx.live_only()
            } else {
                s.tools.cursor = next
            }
        })
        .on_hover_change(move |s: &mut State, inside, _| {
            if !inside
                && s.tools
                    .cursor
                    .is_some_and(|(chart, _)| chart == HistorySource::Chart(index))
            {
                s.tools.clear_cursor()
            }
        })
}

fn overview_stats(s: &State) -> &Stats {
    s.tools
        .node
        .as_ref()
        .and_then(|address| s.stats.nodes().find(|(a, _)| a == address)?.1)
        .unwrap_or(&s.stats)
}

fn metrics(s: &State, cx: &Cx<State>) -> El {
    let stats = overview_stats(s);
    let mut rows = col().w_full();
    let mut strip = row().w_full().border_sides([0., 0., 1., 0.], LINE);
    for (index, (name, value, color)) in [
        ("Keys", stats.size.to_string(), ACCENT),
        ("Used memory", stats.memory.clone(), tint("string")),
        ("Commands / sec", stats.ops.to_string(), GREEN),
        ("Clients", stats.clients.to_string(), tint("zset")),
    ]
    .into_iter()
    .enumerate()
    {
        if index > 0 && !stats.has_info() {
            break;
        }
        let mut title = label(name, 12., MUTED);
        let mut value = value;
        let mut ink = FG;
        if let Some((chart, i)) = s.tools.cursor
            && let Some(sample) = s.tools.history_samples().get(i)
        {
            ink = color;
            value = if index == 1 {
                sample.memory.clone()
            } else {
                sample.values[index].to_string()
            };
            if chart == HistorySource::Chart(index) {
                title = bold(name, 12., color);
            }
        }
        let metric = col()
            .w(0.)
            .grow(1.)
            .gap(5.)
            .px(17.)
            .py(12.)
            .border_sides([0., 1., 0., 0.], LINE)
            .child(title)
            .child(mono(value, 18., ink).truncate())
            .child(sparkline(&s.tools, index, color, cx));
        strip = strip.child(metric);
        if compact() && index == 1 {
            rows = rows.child(strip);
            strip = row().w_full().border_sides([0., 0., 1., 0.], LINE);
        }
    }
    let strip = if compact() { rows.child(strip) } else { strip };
    // The four plots share a cursor. Expose one time axis to keyboard and
    // assistive technology users, with all readings for the same instant.
    let Some(last) = s.tools.history_samples().len().checked_sub(1) else {
        return strip;
    };
    let current = s.tools.cursor.map_or(last, |(_, i)| i.min(last));
    let sample = &s.tools.history_samples()[current];
    let [keys, bytes, ops, clients] = sample.values;
    let mut reading = format!("{}, {keys} keys", sample.time.format("%H:%M:%S"));
    if stats.has_info() {
        reading.push_str(&format!(
            ", {bytes} bytes, {ops} commands per second, {clients} clients"
        ));
    }
    strip
        .key("activity-history")
        .role("slider")
        .label("Server activity history")
        .description(
            "Use the arrow keys to review samples. Leave the chart to resume live updates.",
        )
        .focusable(true)
        .keyboard_focus_only()
        .focus_ring(2., -2., ACCENT)
        .range_value(current as f64, 0., last as f64)
        .range_step(1.)
        .a11y_value(reading)
        .on_step(move |s: &mut State, delta, _| {
            s.tools.cursor = Some((
                HistorySource::Keyboard,
                current.saturating_add_signed(delta as isize).min(last),
            ))
        })
        .on_step_limit(move |s: &mut State, end, _| {
            s.tools.cursor = Some((HistorySource::Keyboard, if end { last } else { 0 }))
        })
        .on_focus_change(|s: &mut State, focused, _| {
            if !focused && matches!(s.tools.cursor, Some((HistorySource::Keyboard, _))) {
                s.tools.clear_cursor()
            }
        })
}

fn info_rows<'a>(
    info: &'a str,
    query: &'a str,
) -> impl Iterator<Item = (&'a str, &'a str, &'a str)> {
    let mut section = "";
    info.lines().filter_map(move |line| {
        if let Some(name) = line.strip_prefix("# ") {
            section = name;
            return None;
        }
        let (field, value) = line.split_once(':')?;
        if !query.is_empty()
            && !line.to_lowercase().contains(query)
            && !section.to_lowercase().contains(query)
        {
            return None;
        }
        Some((section, field, value))
    })
}

// Keep touch scrolling on the browser compositor. Rune still owns the
// surrounding controls and measures the available space after each resize.
#[cfg(target_arch = "wasm32")]
pub fn sync_info(s: &State, cx: &Cx<State>) {
    #[wasm_bindgen::prelude::wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_name=redwoodInfo)]
        fn render(x: f32, y: f32, w: f32, h: f32, scope: &str, rows: &str);
    }
    if s.page == Page::Overview
        && !(compact() && s.mobile_picker)
        && !s.url.is_empty()
        && !overview_stats(s).info.is_empty()
        && let Some([x, y, w, h]) = cx.window_layout("server-info")
    {
        let q = s.tools.filter.text.trim().to_lowercase();
        let rows: Vec<_> = info_rows(&overview_stats(s).info, &q).collect();
        render(
            x,
            y,
            w,
            h,
            &format!("{}:{}:{:?}:{q}", s.server_id, s.db, s.tools.node),
            &serde_json::to_string(&rows).unwrap(),
        );
    } else {
        render(0., 0., 0., 0., "", "");
    }
}

#[cfg(target_arch = "wasm32")]
fn info_table(_: &State) -> El {
    col().key("server-info").grow(1.).min_h(0.).w_full()
}

#[cfg(not(target_arch = "wasm32"))]
fn info_table(s: &State) -> El {
    let query = s.tools.filter.text.trim().to_lowercase();
    let mut list = col()
        .key("server-info")
        .selection_group(true)
        .grow(1.0)
        .w_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    let mut previous = "";
    let mut count = 0;
    for (section, field, value) in info_rows(&overview_stats(s).info, &query) {
        let heading = section != previous;
        previous = section;
        if heading && !section.is_empty() {
            list = list.child(
                row()
                    .w_full()
                    .h(29.)
                    .px(16.)
                    .center_y()
                    .fill(SURFACE)
                    .sticky_top(0.)
                    .child(bold(section, 12.0, FG)),
            );
        }
        list = list.child(
            row()
                .w_full()
                .px(16.)
                .py(5.)
                .gap(12.0)
                .child(
                    mono(field, 12.0, MUTED)
                        .w_frac(0.4)
                        .wrap_anywhere()
                        .selectable(true),
                )
                .child(
                    mono(value, 12.0, FG)
                        .grow(1.0)
                        .min_w(0.)
                        .wrap_anywhere()
                        .selectable(true),
                ),
        );
        count += 1;
    }
    if count == 0 {
        list = list.child(label("No matching fields.", 13., MUTED).padding(16.));
    }
    list
}

fn replica_link(stats: Option<&Stats>) -> (&'static str, Color) {
    let Some(stats) = stats else {
        return ("Unavailable", MUTED);
    };
    if stats.info_field("master_sync_in_progress") == Some("1") {
        return ("Syncing", FOLDER_COLOR);
    }
    match stats.info_field("master_link_status") {
        Some("up") => ("Link up", GREEN),
        Some("down") => ("Link down", RED),
        _ => ("Unknown", MUTED),
    }
}

const NODE_HEIGHT: f32 = 84.;
const NODE_GAP: f32 = 12.;

fn node_card(address: &str, stats: Option<&Stats>, slots: Option<usize>, narrow: bool) -> El {
    let (role, color, detail, detail_color) = match slots {
        Some(slots) => ("Primary", ACCENT, format!("{slots} slots"), MUTED),
        None => {
            let (link, ink) = replica_link(stats);
            ("Replica", GREEN, link.to_owned(), ink)
        }
    };
    let address = address.to_owned();
    let metrics = match stats {
        None => "No metrics".into(),
        Some(s) if s.info.is_empty() => format!("{} keys", s.size),
        Some(s) if narrow => format!("{} keys · {}", s.size, s.memory),
        Some(s) => format!(
            "{} keys   ·   {}   ·   {} ops/s   ·   {} clients",
            s.size, s.memory, s.ops, s.clients
        ),
    };
    interactive(
        col()
            .key(format!("node-{address}"))
            .role("button")
            .label(format!("Inspect {role} {address}"))
            .description(format!("{detail}, {metrics}"))
            .w_full()
            .h(NODE_HEIGHT)
            .px(if narrow { 9. } else { 14. })
            .justify_center()
            .gap(6.)
            .fill(PANEL)
            .border(1., color.alpha(0.35))
            .radius(8.)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(4.)
                    .child(bold(role, 12., color))
                    .child(spacer())
                    .child(label(detail, 11., detail_color)),
            )
            .child(
                mono(&address, if narrow { 12. } else { 14. }, FG)
                    .w_full()
                    .truncate_middle(),
            )
            .child(
                label(metrics, if narrow { 11. } else { 12. }, MUTED)
                    .w_full()
                    .truncate(),
            )
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.tools.select_node(Some(address.clone()));
                tx.focus("cluster-back", tx.focus_visible());
                tx.scroll_to_y("server-info", 0.);
            }),
    )
    .disabled(stats.is_none())
}

// Draw one directed branch per replica. Slot ranges can repeat the same
// primary, and a single primary may have any number of replicas.
fn replication_links(replicas: &[ReplicaStats], width: f32, height: f32) -> El {
    let mid = width / 2.;
    let y = height / 2.;
    let mut shape = Shape::new()
        .view_box(width, height)
        .stroke([[0., y], [mid, y]], 1.6, ACCENT);
    if replicas.len() > 1 {
        shape = shape.stroke(
            [[mid, NODE_HEIGHT / 2.], [mid, height - NODE_HEIGHT / 2.]],
            1.6,
            ACCENT,
        );
    }
    for (i, replica) in replicas.iter().enumerate() {
        let y = NODE_HEIGHT / 2. + i as f32 * (NODE_HEIGHT + NODE_GAP);
        let (_, color) = replica_link(replica.stats.as_ref());
        shape = shape
            .stroke([[mid, y], [width - 2., y]], 1.6, color)
            .stroke(
                [[width - 7., y - 4.], [width - 2., y], [width - 7., y + 4.]],
                1.6,
                color,
            );
    }
    canvas(shape).a11y_hidden().size(width, height)
}

fn cluster_graph(s: &State, narrow: bool) -> El {
    let nodes = &s.stats.primaries;
    let count = nodes.iter().map(|p| p.replicas.len()).sum::<usize>();
    let padding = if narrow { 10. } else { 18. };
    let bridge = if narrow { 28. } else { 88. };
    let heading = row()
        .w_full()
        .h(40.)
        .px(padding)
        .items_center()
        .child(bold("Replication", 13., FG))
        .child(spacer())
        .child(label(
            format!(
                "{} {} · {count} {}",
                nodes.len(),
                if nodes.len() == 1 {
                    "primary"
                } else {
                    "primaries"
                },
                if count == 1 { "replica" } else { "replicas" }
            ),
            12.,
            MUTED,
        ));
    let mut graph = col()
        .key("cluster-graph")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .px(padding)
        .pb(12.)
        .gap(NODE_GAP)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for primary in nodes {
        let height = primary.replicas.len().max(1) as f32 * (NODE_HEIGHT + NODE_GAP) - NODE_GAP;
        let mut branch =
            row()
                .w_full()
                .h(height)
                .items_center()
                .child(col().w(0.).grow(1.).min_w(0.).child(node_card(
                    &primary.address,
                    Some(&primary.stats),
                    Some(primary.slots),
                    narrow,
                )));
        let mut followers = col().w(0.).min_w(0.).grow(1.).gap(NODE_GAP);
        if primary.replicas.is_empty() {
            branch = branch.child(el().w(bridge));
            followers = followers.child(label("No replicas reported", 12., MUTED).wrap());
        } else {
            branch = branch.child(replication_links(&primary.replicas, bridge, height));
            for replica in &primary.replicas {
                followers = followers.child(node_card(
                    &replica.address,
                    replica.stats.as_ref(),
                    None,
                    narrow,
                ));
            }
        }
        graph = graph.child(branch.child(followers));
    }
    col()
        .w_full()
        .grow(1.)
        .min_h(0.)
        .child(heading)
        .child(graph)
}

pub fn overview(s: &State, cx: &mut Cx<State>) -> El {
    let stats = overview_stats(s);
    let narrow = compact() || cx.window_width() - s.width() < 660.;
    let filter = input("info-filter", &s.tools.filter, "Filter server info", |s| {
        &mut s.tools.filter
    })
    .label("Filter server info")
    .on_input_change(|_: &mut State, tx| tx.scroll_to_y("server-info", 0.0));
    let mut header = row()
        .w_full()
        .h(45.)
        .px(17.)
        .items_center()
        .gap(12.)
        .fill(PANEL)
        .border_sides([0., 0., 1., 0.], LINE);
    if let Some(address) = &s.tools.node {
        let key = format!("node-{address}");
        header = header
            .child(
                interactive(
                    row()
                        .key("cluster-back")
                        .role("button")
                        .label("Back to cluster")
                        .h(36.)
                        .items_center()
                        .gap(4.)
                        .radius(4.)
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            s.tools.select_node(None);
                            tx.focus(key.clone(), tx.focus_visible());
                            tx.scroll_into_view(key.clone());
                        }),
                )
                .child(glyph(&LEFT, ACCENT))
                .child(bold("Cluster", 13., ACCENT)),
            )
            .child(
                mono(address, 13., FG)
                    .role("heading")
                    .level(1)
                    .truncate_middle()
                    .min_w(0.),
            );
    } else if !stats.primaries.is_empty() {
        header = header.child(bold("Primary totals", 15., FG).role("heading").level(1));
    } else {
        header = header
            .child(bold("Overview", 15., FG).role("heading").level(1))
            .child(mono(format!("db{}", s.db), 12., MUTED));
    }
    if !stats.version.is_empty() && !narrow {
        header = header.child(label(format!("Redis {}", stats.version), 12., MUTED))
    }
    header = header.child(spacer());
    if let Some((_, i)) = s.tools.cursor
        && let Some(sample) = s.tools.history_samples().get(i)
    {
        let memory = if narrow || sample.memory.is_empty() {
            String::new()
        } else {
            format!("   ·   {} bytes", sample.values[1])
        };
        header = header.child(
            mono(
                format!(
                    "{}{}",
                    sample.time.format(if narrow {
                        "%H:%M:%S"
                    } else {
                        "%b %d  %H:%M:%S"
                    }),
                    memory
                ),
                12.,
                ACCENT,
            )
            .key("sample-time"),
        );
    } else {
        header = header
            .child(el().size(6., 6.).radius(3.).fill(GREEN))
            .child(label(
                if narrow {
                    "Live · 3s"
                } else {
                    "Updates every 3 seconds"
                },
                12.,
                MUTED,
            ));
    }
    let body = col()
        .w_full()
        .h_full()
        .fill(BG)
        .child(header)
        .child(metrics(s, cx));
    if !stats.primaries.is_empty() {
        return body.child(cluster_graph(s, narrow));
    }
    if stats.info.is_empty() {
        let mut fallback = col().w_full().padding(18.).items_start().gap(12.)
            .child(bold("Database activity",14.,FG))
            .child(label("The server did not return INFO. Key counts use DBSIZE and continue to update while this view is open.",13.,MUTED).wrap());
        if s.tools.node.is_none() {
            fallback = fallback.child(label(
                format!("{} keys loaded in the browser", s.browser.len()),
                13.,
                FG,
            ));
        }
        return body.child(fallback);
    }
    body.child(
        row()
            .h(49.)
            .w_full()
            .px(17.)
            .items_center()
            .gap(12.)
            .fill(PANEL)
            .child(bold(
                if let Some(address) = &s.tools.node {
                    if s.stats.primaries.iter().any(|p| &p.address == address) {
                        "Primary info"
                    } else {
                        "Replica info"
                    }
                } else {
                    "Server info"
                },
                13.,
                FG,
            ))
            .child(if compact() {
                col().w(0.).grow(1.).child(filter)
            } else {
                row()
                    .grow(1.)
                    .child(spacer())
                    .child(col().w(220.).child(filter))
            })
            .child(
                action("Copy INFO", |s, tx| copy_text(tx, &overview_stats(s).info))
                    .key("copy-info"),
            ),
    )
    .child(info_table(s))
}

#[cfg(debug_assertions)]
pub fn preview_metrics(s: &mut State, hover: bool) {
    s.page = Page::Overview;
    s.tools.samples.clear();
    for i in 0..24 {
        let activity = [
            9, 12, 14, 11, 12, 18, 19, 17, 15, 25, 30, 21, 17, 16, 20, 19, 15, 13, 14, 20, 23, 21,
            21, 24,
        ][i];
        let bytes = 5_000_000 + i * 9400 + activity * 8000;
        s.stats.size = 5359 + i as u64 * 3;
        s.stats.clients = 6 + activity as u64 / 4;
        s.stats.ops = activity as u64 * 45;
        s.stats.memory = format!("{:.2}M", bytes as f64 / 1048576.);
        s.stats.info = format!(
            "# Server\r\nredis_version:8.0.2\r\nredis_mode:standalone\r\ntcp_port:6379\r\nuptime_in_days:14\r\n\
             # Clients\r\nconnected_clients:{}\r\nblocked_clients:0\r\n\
             # Memory\r\nused_memory:{bytes}\r\nused_memory_human:{}\r\nmaxmemory_policy:allkeys-lru\r\n\
             # Stats\r\ninstantaneous_ops_per_sec:{}\r\n",
            s.stats.clients, s.stats.memory, s.stats.ops
        );
        s.current.tools.sample(&s.current.stats);
        s.tools.samples.back_mut().unwrap().time -= chrono::Duration::seconds((23 - i as i64) * 3);
    }
    if hover {
        s.tools.cursor = Some((HistorySource::Chart(1), 9))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cluster_stats() -> Stats {
        Stats {
            cluster: true,
            size: 30,
            memory: "300B".into(),
            primaries: [("a:7000", 10), ("b:7001", 20)]
                .into_iter()
                .map(|(address, size)| PrimaryStats {
                    address: address.into(),
                    slots: 8192,
                    replicas: vec![ReplicaStats {
                        address: format!("replica-{address}"),
                        stats: Some(Stats {
                            size: size - 1,
                            info: format!("# Replication\r\nmaster_link_status:up\r\nmaster_port:{}\r\nused_memory:99\r\n",address.split_once(':').unwrap().1),
                            ..Default::default()
                        }),
                    }],
                    stats: Stats {
                        size,
                        memory: format!("{}B", size * 10),
                        info: format!(
                            "# Server\r\nnode:{address}\r\n# Memory\r\nused_memory:{}\r\n",
                            size * 10
                        ),
                        ..Default::default()
                    },
                })
                .collect(),
            ..Default::default()
        }
    }

    fn cluster_overview() -> State {
        let mut current = Session {
            page: Page::Overview,
            url: "redis://cluster".into(),
            cluster: true,
            stats: cluster_stats(),
            ..Default::default()
        };
        current.tools.sample(&current.stats);
        State {
            current,
            ..Default::default()
        }
    }

    #[test]
    fn cluster_overview_scopes_charts_and_copy_to_each_primary_and_replica() {
        let state = cluster_overview();
        let mut rt =
            rune::Runtime::new(state, crate::view, (1170., 740.), rune::Env::new(true, 1.));
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.frame(0.);
        rt.frame(0.016);
        let click = |rt: &mut rune::Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.016);
            rt.frame(0.016);
        };
        assert!(rt.find("server-info").is_none());
        assert_eq!(rt.state.tools.history_samples()[0].values, [30, 300, 0, 0]);
        for (address, stats) in cluster_stats().nodes() {
            let stats = stats.unwrap();
            click(&mut rt, &format!("node-{address}"));
            assert!(rt.find("server-info").is_some());
            assert_eq!(rt.state.tools.history_samples()[0].values[0], stats.size);
            rt.state.tools.filter.replace_text("used_memory");
            rt.frame(0.016);
            click(&mut rt, "copy-info");
            assert_eq!(clipboard.text().unwrap().as_str(), stats.info);
            click(&mut rt, "cluster-back");
            assert!(rt.state.tools.filter.text.is_empty());
            assert!(rt.find("server-info").is_none());
            assert_eq!(overview_stats(&rt.state).size, 30);
        }
    }

    #[test]
    fn unavailable_replica_does_not_replace_primary_totals_or_show_stale_info() {
        let mut state = cluster_overview();
        state.tools.select_node(Some("replica-a:7000".into()));
        assert_eq!(overview_stats(&state).size, 9);
        let replica = &mut state.stats.primaries[0].replicas[0];
        assert_eq!(replica_link(replica.stats.as_ref()).0, "Link up");
        let stats = replica.stats.as_mut().unwrap();
        stats.info = "master_link_status:down\r\n".into();
        assert_eq!(replica_link(Some(stats)).0, "Link down");
        stats.info.push_str("master_sync_in_progress:1\r\n");
        assert_eq!(replica_link(Some(stats)).0, "Syncing");
        replica.stats = None;
        assert_eq!(replica_link(None).0, "Unavailable");
        state.current.tools.sample(&state.current.stats);
        assert!(state.tools.node.is_none());
        assert_eq!(overview_stats(&state).size, 30);
        assert_eq!(state.tools.history_samples()[1].values[1], 300);
    }

    #[test]
    fn primary_history_follows_the_endpoint_and_resets_on_removal() {
        let mut state = cluster_overview();
        state.tools.select_node(Some("a:7000".into()));
        state.stats.primaries.reverse();
        state.stats.primaries[1].stats.size += 1;
        state.current.tools.sample(&state.current.stats);
        assert_eq!(overview_stats(&state).size, 11);
        assert_eq!(state.tools.history_samples()[0].values[0], 10);
        assert_eq!(state.tools.history_samples()[1].values[0], 11);
        state.tools.cursor = Some((HistorySource::Keyboard, 1));
        state.stats.primaries.pop();
        state.current.tools.sample(&state.current.stats);
        assert!(state.tools.node.is_none());
        assert!(state.tools.cursor.is_none());
        assert!(!state.tools.node_samples.contains_key("a:7000"));
        assert_eq!(state.tools.history_samples().len(), 3);
    }

    #[test]
    fn info_drag_copies_cells_in_table_order() {
        let wrapped = "x".repeat(65);
        for (field, dx, dy, expected) in [
            ("redis_version", 110., 0., "redis_version".to_owned()),
            ("redis_version", 500., 0., "redis_version\t8.8.0".to_owned()),
            (
                "redis_version",
                500.,
                26.,
                "redis_version\t8.8.0\noperating_system\tmacOS".to_owned(),
            ),
            (
                wrapped.as_str(),
                500.,
                42.,
                format!("{wrapped}\t8.8.0\noperating_system\tmacOS"),
            ),
        ] {
            let mut s = State {
                current: Session {
                    page: Page::Overview,
                    url: "redis://localhost".into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            s.stats.info = format!("# Server\r\n{field}:8.8.0\r\noperating_system:macOS\r\n");
            let mut rt =
                rune::Runtime::new(s, crate::view, (1170., 740.), rune::Env::new(true, 1.));
            let cb = rune::clipboard::memory();
            rt.use_clipboard(&cb);
            rt.frame(0.);
            rt.frame(0.016);
            let [x, y, _, _] = rt.presented("server-info").unwrap().0;
            let start = x + 16.;
            let first = y + 41.;
            rt.pointer_down(start, first);
            rt.pointer_move(x + dx, first + dy);
            rt.frame(0.016);
            rt.pointer_up(x + dx, first + dy);
            rt.frame(0.016);
            rt.key(rune::KeyEvent {
                key: rune::Key::Command('c'),
                mods: rune::Mods {
                    cmd: true,
                    ..Default::default()
                },
            });
            rt.frame(0.016);
            assert_eq!(cb.text().unwrap().as_str(), expected);
        }
    }

    #[test]
    fn info_rows_keep_sections_and_literal_values() {
        let raw = "# Server\r\nlistener0:name=tcp,bind=::1\r\nconfig_file:\r\n# Clients\r\nconnected_clients:2\r\n";
        assert_eq!(
            info_rows(raw, "server").collect::<Vec<_>>(),
            [
                ("Server", "listener0", "name=tcp,bind=::1"),
                ("Server", "config_file", "")
            ]
        );
        assert_eq!(info_rows(raw, "tcp").count(), 1);
        assert_eq!(
            info_rows(raw, "clients").next(),
            Some(("Clients", "connected_clients", "2"))
        );
        assert_eq!(info_rows(raw, "missing").count(), 0);
    }

    #[test]
    fn overview_scrubs_all_metrics_and_restores_live_values() {
        let mut s = State {
            current: Session {
                page: Page::Overview,
                url: "redis://localhost".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        for i in 0..5 {
            s.stats = Stats {
                size: 10 + i,
                ops: i,
                clients: i + 1,
                info: format!("used_memory:{}\r\n", 100 + i),
                memory: format!("{}B", 100 + i),
                ..Default::default()
            };
            s.current.tools.sample(&s.current.stats);
        }
        let mut rt = rune::Runtime::new(
            s,
            crate::view,
            (1170., 740.),
            rune::Env {
                scale: 1.,
                system_dark: true,
            },
        );
        rt.frame(0.);
        rt.frame(0.016);
        for id in 0..4 {
            let [x, y, w, h] = rt.presented(&format!("chart-{id}")).unwrap().0;
            for (f, n) in [(0.01, 0), (0.5, 2), (0.99, 4)] {
                rt.pointer_move(x + w * f, y + h / 2.);
                rt.frame(0.016);
                assert_eq!(rt.state.tools.cursor, Some((HistorySource::Chart(id), n)));
                assert!(rt.find("sample-time").is_some());
                let i = rt.state.tools.cursor.unwrap().1;
                assert_eq!(
                    rt.state.tools.samples[i].values,
                    [10 + i as u64, 100 + i as u64, i as u64, 1 + i as u64]
                );
            }
        }
        rt.pointer_move(10., 10.);
        rt.frame(0.016);
        assert!(rt.state.tools.cursor.is_none());
        assert!(rt.find("sample-time").is_none());
        assert_eq!(nearest_sample(20., 100., 1), Some(0));
        assert_eq!(nearest_sample(20., 100., 0), None);
    }
    #[test]
    fn fast_commands_publish_only_the_finished_row() {
        let mut t = Tools::default();
        let mut tx = Tx::default();
        t.record("PING");
        let start = t.pending_entry.as_ref().unwrap().started;
        assert!(!t.poll_command(start + Duration::from_millis(149), &mut tx));
        assert!(t.log.is_empty());
        t.output("PONG".into());
        assert_eq!(t.log[0].reply.as_deref(), Some("PONG"));
        assert!(!t.poll_command(start + RUNNING_DELAY, &mut tx));
        assert_eq!(t.log.len(), 1);
    }

    #[test]
    fn slow_commands_reveal_once_then_update_in_place() {
        let mut t = Tools::default();
        let mut tx = Tx::default();
        t.record("DBSIZE");
        let start = t.pending_entry.as_ref().unwrap().started;
        assert!(t.poll_command(start + Duration::from_millis(150), &mut tx));
        assert!(t.log[0].reply.is_none());
        assert!(!t.poll_command(start + Duration::from_secs(1), &mut tx));
        t.output("18".into());
        assert_eq!(t.log.len(), 1);
        assert_eq!(t.log[0].reply.as_deref(), Some("18"));
    }

    #[test]
    fn unavailable_worker_reports_an_error_without_a_running_row() {
        let mut s = State::default();
        execute(&mut s, &mut Tx::default(), "PING".into());
        assert!(s.tools.pending_entry.is_none());
        assert!(s.tools.log[0].error);
        assert!(s.tools.log[0].reply.is_some());
    }

    #[test]
    fn history_preserves_draft_and_skips_sensitive_commands() {
        let mut t = Tools::default();
        for cmd in ["PING", "PING", "AUTH password", "DBSIZE"] {
            t.record(cmd);
            t.output("ok".into());
        }
        t.command.replace_text("GET user:");
        for (up, expected) in [
            (true, "DBSIZE"),
            (true, "PING"),
            (false, "DBSIZE"),
            (false, "GET user:"),
        ] {
            assert!(t.recall(up));
            assert_eq!(t.command.text, expected);
        }
        assert_eq!(t.history.len(), 2);
        assert!(t.log.iter().all(|e| !e.command.contains("password")));
    }

    #[test]
    fn console_keyboard_navigation_restores_partial_command() {
        let mut state = State::default();
        for cmd in ["PING", "DBSIZE"] {
            state.tools.record(cmd);
            state.tools.output("ok".into());
        }
        let mut rt = rune::Runtime::new(state, console, (900.0, 650.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("command").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for (key, expected) in [
            (InputKey::Text("GET ".into()), "GET "),
            (InputKey::Up, "DBSIZE"),
            (InputKey::Up, "PING"),
            (InputKey::Down, "DBSIZE"),
            (InputKey::Down, "GET "),
        ] {
            rt.key(rune::KeyEvent {
                key,
                mods: Default::default(),
            });
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.state.tools.command.text, expected);
        }
    }

    #[test]
    fn preview_truncates_at_a_character_boundary() {
        let value = "a".repeat(8191) + "é";
        assert!(preview(&value).ends_with("response."));
        assert_eq!(preview("hello"), "hello");
    }

    #[test]
    fn syntax_prefers_exact_match_and_keeps_arguments() {
        assert_eq!(suggestions("get").next(), Some("GET key"));
        assert_eq!(suggestions("GET a").count(), 1);
        assert_eq!(
            suggestions("xra").next(),
            Some("XRANGE key start end [COUNT count]")
        );
        let mut tools = Tools::default();
        tools.set_command("GET user:1");
        assert!(!tools.complete());
        assert_eq!(tools.command.text, "GET user:1");
    }

    #[test]
    fn confirmation_matches_redis_argv() {
        assert!(warning(r#""FLUSHDB" async"#).is_some());
        assert!(warning("fLuShAll").is_some());
        assert!(warning(r#"flus\hdb"#).is_some());
        assert!(warning("DEL key").is_some());
        assert!(warning("GET flushall").is_none());
        assert!(warning("SCRIPT EXISTS sha").is_none());
    }

    #[test]
    fn tab_completes_and_return_cannot_confirm_flush() {
        let mut rt = rune::Runtime::new(
            State::default(),
            console,
            (690., 530.),
            rune::Env::new(true, 1.),
        );
        rt.frame(0.);
        let (x, y) = rt.find("command").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        let key = |rt: &mut rune::Runtime<State>, key| {
            rt.key(rune::KeyEvent {
                key,
                mods: Default::default(),
            });
            rt.frame(0.1);
        };
        key(&mut rt, InputKey::Text("hgeta".into()));
        key(&mut rt, InputKey::Tab);
        assert_eq!(rt.state.tools.command.text, "HGETALL ");
        rt.state.tools.set_command("FLUSHDB");
        rt.frame(0.1);
        key(&mut rt, InputKey::Enter);
        assert!(rt.find("confirm-command").is_some());
        key(&mut rt, InputKey::Enter);
        assert!(rt.state.tools.log.is_empty());
        key(&mut rt, InputKey::Escape);
        assert!(rt.state.tools.confirm.is_none());
        assert!(rt.state.tools.log.is_empty());
    }

    #[test]
    fn first_argument_completion_round_trips_quoted_names() {
        let mut s = State::default();
        let name = "local:test's value";
        s.browser.merge(
            vec![Key {
                name: name.into(),
                kind: "string".into(),
                ..Default::default()
            }],
            0,
        );
        s.tools.set_command("hget local:");
        assert_eq!(
            shell_words::split(&key_hint(&s).unwrap()).unwrap(),
            ["HGET", name]
        );
        s.tools.set_command("GET local: ");
        assert_eq!(key_hint(&s), None);
        s.tools.set_command("INFO ");
        assert_eq!(key_hint(&s), None);
        s.tools.set_command("SET local: ");
        assert_eq!(key_hint(&s), None);
        s.tools.set_command("GET local:other");
        assert_eq!(key_hint(&s), None);
    }

    #[test]
    fn reuse_loads_without_executing_and_read_only_rejects_mutations() {
        let mut state = State {
            current: Session {
                read_only: true,
                ..Default::default()
            },
            ..Default::default()
        };
        state.tools.record("GET sample");
        state.tools.output("original".into());
        state.tools.record("AUTH password");
        state.tools.output("ok".into());
        let mut rt = rune::Runtime::new(state, console, (690., 530.), rune::Env::new(true, 1.));
        rt.frame(0.);
        assert!(rt.find("reuse-command-1").is_none());
        let (x, y) = rt.find("reuse-command-0").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.1);
        assert_eq!(rt.state.tools.command.text, "GET sample");
        assert_eq!(rt.state.tools.log.len(), 2);
        rt.state.tools.set_command("FLUSHDB");
        rt.frame(0.1);
        rt.key(rune::KeyEvent {
            key: InputKey::Enter,
            mods: Default::default(),
        });
        rt.frame(0.1);
        assert!(rt.state.tools.log.back().unwrap().error);
        assert!(
            rt.state
                .error
                .as_deref()
                .is_some_and(|e| e.contains("read-only"))
        );
        assert!(rt.find("confirm-command").is_none());
        assert!(!rt.state.busy);
    }
}

use super::*;
use crate::bulk::{Action, Report};

#[derive(Default, Clone, Copy, PartialEq)]
enum Source {
    Tree,
    #[default]
    Table,
}

#[derive(Default)]
pub(super) struct Selection {
    names: HashSet<String>,
    anchor: Option<String>,
    current: Option<String>,
    source: Source,
    review: Option<Action>,
    seconds: TextEdit,
    message: Option<String>,
}

impl Browser {
    fn visible(&self, source: Source) -> Vec<&str> {
        match source {
            Source::Table => self.order.iter().map(String::as_str).collect(),
            Source::Tree => self
                .rows
                .iter()
                .filter_map(|r| match r {
                    Item::Entry(k, _) => Some(k.as_str()),
                    _ => None,
                })
                .collect(),
        }
    }
    fn pick(&mut self, key: &str, source: Source, mods: rune::Mods) {
        let range = if mods.shift {
            let rows = self.visible(source);
            let anchor = self
                .selection
                .anchor
                .as_deref()
                .and_then(|a| rows.iter().position(|k| *k == a));
            let end = rows.iter().position(|k| *k == key);
            anchor.zip(end).map(|(a, b)| {
                rows[a.min(b)..=a.max(b)]
                    .iter()
                    .map(|k| k.to_string())
                    .collect::<Vec<_>>()
            })
        } else {
            None
        };
        let sel = &mut self.selection;
        sel.current = Some(key.to_owned());
        sel.source = source;
        sel.review = None;
        sel.message = None;
        if !mods.cmd {
            sel.names.clear()
        }
        if let Some(keys) = range {
            sel.names.extend(keys);
        } else {
            sel.anchor = Some(key.to_owned());
            if !mods.cmd || !sel.names.remove(key) {
                sel.names.insert(key.to_owned());
            }
        }
    }
    pub fn clear_selection(&mut self) {
        self.selection = Selection::default()
    }
    pub fn finish_batch(&mut self, report: Report) {
        let n = report.done.len();
        let sel = &mut self.selection;
        sel.review = None;
        for key in &report.done {
            sel.names.remove(key);
            match report.action {
                Action::Delete => {
                    self.keys.remove(key);
                }
                Action::Expire(seconds) => {
                    if let Some(meta) = self.keys.get_mut(key) {
                        meta.ttl = Some(seconds)
                    }
                }
            }
        }
        sel.anchor = None;
        sel.current = None;
        let mut summary = format!("{} of {} keys updated", n, report.total);
        if matches!(report.action, Action::Delete) {
            summary = format!("{} of {} keys deleted", n, report.total)
        }
        if let Some(error) = report.error {
            summary.push_str(&format!(" · {error}"))
        }
        sel.message = Some(summary);
        self.sort();
        self.rebuild();
    }
}

fn click(s: &mut State, key: &str, source: Source, tx: &mut rune::Tx) {
    if s.selecting || s.batch.is_some() || !s.browser.keys.contains_key(key) {
        return;
    }
    let mods = tx.mods();
    let opening = source == Source::Tree && !mods.shift && !mods.cmd;
    if s.inspector.dirty() {
        s.error = Some("Save or discard your draft before changing selection.".into());
        return;
    }
    if s.busy && s.loading_key.is_none() {
        return;
    }
    s.page = Page::Browser;
    if !tx
        .focused()
        .is_some_and(|id| id.starts_with("k:") || id.starts_with("table:"))
    {
        tx.blur();
    }
    if s.show_detail
        && s.browser.selection.names.is_empty()
        && (mods.shift || mods.cmd)
        && let Some(previous) = s.current.inspector.key()
        && s.browser.keys.contains_key(previous)
    {
        s.current.browser.pick(previous, source, Default::default())
    }
    s.browser.pick(key, source, mods);
    if opening {
        s.inspect(key.into())
    } else {
        s.navigation = None;
        if s.loading_key.is_some() {
            s.ignore_detail = true
        }
        s.close_inspector();
        if source == Source::Tree {
            tx.scroll_into_view(format!("table:{key}"))
        }
    }
}
pub(super) fn tree_click(s: &mut State, key: &str, tx: &mut rune::Tx) {
    click(s, key, Source::Tree, tx)
}
pub(super) fn table_click(s: &mut State, key: &str, tx: &mut rune::Tx) {
    click(s, key, Source::Table, tx)
}
pub(super) fn folder(s: &mut State, prefix: &str, tx: &mut rune::Tx) {
    if !tx.mods().cmd {
        s.browser.fold(prefix);
        return;
    }
    if s.busy || !s.can_leave() {
        return;
    }
    let b = &mut s.browser;
    let group: Vec<_> = b
        .order
        .iter()
        .filter(|k| !k.starts_with("hex:") && display_key(k).starts_with(prefix))
        .cloned()
        .collect();
    let sel = &mut b.selection;
    sel.review = None;
    sel.message = None;
    if group.iter().all(|k| sel.names.contains(k)) {
        for k in group {
            sel.names.remove(&k);
        }
    } else {
        sel.names.extend(group)
    }
    sel.current = None;
    sel.anchor = None;
    sel.source = Source::Tree;
    if !tx.focused().is_some_and(|id| id.starts_with("g:")) {
        tx.blur();
    }
    s.close_inspector();
    s.page = Page::Browser;
}
fn copy(s: &State, tx: &mut rune::Tx) {
    let b = &s.browser;
    tx.copy(
        b.order
            .iter()
            .filter(|k| b.selection.names.contains(*k))
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
    );
}
fn select_all(s: &mut State) {
    if s.busy || !s.can_leave() {
        return;
    }
    s.close_inspector();
    let b = &mut s.browser;
    b.clear_selection();
    b.selection.names.extend(b.order.iter().cloned());
}
fn review(s: &mut State, action: Action) {
    if s.busy || s.read_only || s.browser.selection.names.is_empty() || !s.can_leave() {
        return;
    }
    s.close_inspector();
    let sel = &mut s.browser.selection;
    sel.review = Some(action);
    sel.message = None;
    if sel.seconds.text.is_empty() {
        sel.seconds = TextEdit::new("3600")
    }
}
fn execute(s: &mut State) {
    if s.busy || s.read_only || !s.can_leave() {
        return;
    }
    let sel = &s.browser.selection;
    let Some(mut action) = sel.review else { return };
    if matches!(action, Action::Expire(0)) {
        let Some(seconds) = sel
            .seconds
            .text
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
        else {
            s.error = Some("Enter a positive TTL in seconds.".into());
            return;
        };
        action = Action::Expire(seconds)
    }
    let keys = s
        .browser
        .order
        .iter()
        .filter(|k| sel.names.contains(*k))
        .cloned()
        .collect::<Vec<_>>();
    if keys.len() != sel.names.len() || keys.is_empty() {
        return;
    }
    s.start_batch(keys, action)
}
pub(super) fn header(s: &State) -> Option<El> {
    let sel = &s.browser.selection;
    let n = sel.names.len();
    let base = row()
        .key("selection-header")
        .h(47.)
        .w_full()
        .px(14.)
        .items_center()
        .gap(7.);
    if let Some(progress) = &s.batch {
        return Some(
            base.child(label(progress.description(), 13., FG))
                .child(spacer())
                .child(button("Stop", |s| {
                    if let Some(p) = &s.batch {
                        p.cancel()
                    }
                })),
        );
    }
    if let Some(msg) = &sel.message {
        return Some(
            base.child(
                label(msg, 12., FG)
                    .role("status")
                    .help(msg)
                    .grow(1.)
                    .min_w(0.)
                    .truncate(),
            )
            .child(button("Dismiss", |s| s.browser.selection.message = None)),
        );
    }
    if n == 0 {
        return None;
    }
    if let Some(action) = sel.review {
        let mut confirm = base
            .fill(PANEL)
            .child(bold(format!("db{}  ·  {n} selected", s.db), 12., FG))
            .child(spacer());
        let title = match action {
            Action::Delete => {
                confirm = confirm.child(label("Permanent deletion", 12., RED).role("alert"));
                "Delete keys"
            }
            Action::Expire(-1) => "Remove expiry",
            Action::Expire(_) => {
                confirm = confirm
                    .child(
                        input("batch-ttl", &sel.seconds, "Seconds", |s| {
                            &mut s.browser.selection.seconds
                        })
                        .w(94.),
                    )
                    .child(label("seconds", 12., MUTED));
                "Set TTL"
            }
        };
        return Some(
            confirm
                .child(button("Cancel", |s| s.browser.selection.review = None))
                .child(
                    if action == Action::Delete {
                        danger(title, execute)
                    } else {
                        primary(title, execute)
                    }
                    .key("batch-apply"),
                ),
        );
    }
    let mut bar = base
        .child(bold(format!("{n} selected"), 12.5, ACCENT).role("status"))
        .child(button("Clear", |s| s.browser.clear_selection()).key("clear-selection"))
        .child(spacer());
    if n == 1 {
        bar = bar.child(button("Open", |s| {
            if let Some(k) = s.browser.selection.names.iter().next().cloned() {
                s.inspect(k)
            }
        }))
    }
    bar = bar.child(
        button("Copy names", |_| {}).on_press(|s: &mut State, tx: &mut rune::Tx| copy(s, tx)),
    );
    if !s.read_only {
        bar = bar
            .child(button("Set TTL…", |s| review(s, Action::Expire(0))).key("batch-expire"))
            .child(button("Persist…", |s| review(s, Action::Expire(-1))).key("batch-persist"))
            .child(danger("Delete…", |s| review(s, Action::Delete)).key("batch-delete"))
    }
    Some(bar)
}
// Shift extends from the row with keyboard focus, which can differ from the
// last clicked row. Plain arrows stay with Rune's virtual list navigation.
pub(super) fn row_key(s: &mut State, e: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    let Some(id) = tx.focused() else {
        return false;
    };
    let (source, key, prefix) = if let Some(key) = id.strip_prefix("table:") {
        (Source::Table, key, "table:")
    } else if let Some(key) = id.strip_prefix("k:") {
        (Source::Tree, key, "k:")
    } else {
        return false;
    };
    if source == Source::Table && matches!(e.key, rune::Key::Enter) && !e.mods.shift && !e.mods.cmd
    {
        s.inspect(key.to_owned());
        return true;
    }
    if !e.mods.shift || !matches!(e.key, rune::Key::Down | rune::Key::Up) {
        return false;
    }
    if s.batch.is_some() || s.selecting || !s.can_leave() {
        return true;
    }
    let rows = s.browser.visible(source);
    let Some(index) = rows.iter().position(|k| *k == key) else {
        return false;
    };
    let next = if matches!(e.key, rune::Key::Up) {
        index.saturating_sub(1)
    } else {
        (index + 1).min(rows.len() - 1)
    };
    let target = rows[next].to_owned();
    if s.browser.selection.current.as_deref() != Some(key) || s.browser.selection.source != source {
        s.browser.pick(key, source, Default::default());
    }
    s.close_inspector();
    s.browser.pick(&target, source, e.mods);
    let row = format!("{prefix}{target}");
    tx.focus(&row, true);
    tx.scroll_into_view(row);
    true
}

pub fn shortcut(s: &mut State, e: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if s.page != Page::Browser || s.batch.is_some() {
        return false;
    }
    if matches!(e.key, rune::Key::Escape) && s.browser.selection.review.is_some() {
        s.browser.selection.review = None;
        return true;
    }
    if let Some(id) = tx.focused() {
        // Leave arrow navigation and activation to the focused row.
        if !(id.starts_with("k:") || id.starts_with("table:"))
            || !matches!(
                e.key,
                rune::Key::Command('a' | 'c')
                    | rune::Key::Escape
                    | rune::Key::Backspace
                    | rune::Key::Delete
            )
        {
            return false;
        }
    }
    if s.show_detail
        && e.mods.shift
        && matches!(e.key, rune::Key::Up | rune::Key::Down)
        && !s.busy
        && !s.inspector.dirty()
        && let Some(key) = s.current.inspector.key()
        && s.browser.keys.contains_key(key)
    {
        s.current
            .browser
            .pick(key, Source::Tree, Default::default());
        s.close_inspector();
    }
    if s.detail_visible() {
        return false;
    }
    let sel = &s.browser.selection;
    match e.key {
        rune::Key::Command('a') => select_all(s),
        rune::Key::Command('c') if !sel.names.is_empty() => copy(s, tx),
        rune::Key::Escape if !sel.names.is_empty() => s.browser.clear_selection(),
        rune::Key::Backspace | rune::Key::Delete if !sel.names.is_empty() && !s.read_only => {
            review(s, Action::Delete)
        }
        rune::Key::Enter if sel.names.len() == 1 && sel.review.is_none() => {
            s.inspect(sel.names.iter().next().unwrap().clone())
        }
        rune::Key::Up | rune::Key::Down => {
            let source = sel.source;
            let rows = s.browser.visible(source);
            if rows.is_empty() {
                return true;
            }
            let current = sel
                .current
                .as_deref()
                .and_then(|k| rows.iter().position(|v| *v == k));
            let index = if matches!(e.key, rune::Key::Up) {
                current.map_or(rows.len() - 1, |i| i.saturating_sub(1))
            } else {
                current.map_or(0, |i| (i + 1).min(rows.len() - 1))
            };
            let k = rows[index].to_owned();
            s.browser.pick(&k, source, e.mods);
            tx.scroll_into_view(format!("table:{k}"));
            tx.scroll_into_view(format!("k:{k}"))
        }
        _ => return false,
    }
    true
}
impl Browser {
    pub fn is_selected(&self, key: &str) -> bool {
        self.selection.names.contains(key)
    }
    pub fn cancel_review(&mut self) {
        self.selection.review = None;
    }
}

#[cfg(debug_assertions)]
pub fn preview(s: &mut State) {
    s.close_inspector();
    s.browser
        .pick("account:0020", Source::Table, Default::default());
    s.browser.pick(
        "account:0025",
        Source::Table,
        rune::Mods {
            shift: true,
            ..Default::default()
        },
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Mods, PhysicalInput, Runtime};
    fn sample() -> Runtime<State> {
        let mut s = State {
            current: Session {
                page: Page::Browser,
                url: "redis://localhost".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        s.browser.merge(
            ["a:1", "a:2", "b:1", "b:2", "c:1", "d:1"]
                .map(|k| Key {
                    name: k.into(),
                    kind: "string".into(),
                    ..Default::default()
                })
                .to_vec(),
            0,
        );
        let mut rt = Runtime::new(
            s,
            crate::view,
            (1080., 640.),
            Env {
                scale: 1.,
                system_dark: true,
            },
        );
        rt.on_key = Some(crate::shortcut);
        rt.frame(0.);
        rt
    }
    fn press(rt: &mut Runtime<State>, id: &str, cmd: bool, shift: bool) {
        let (x, y) = rt.find(id).unwrap_or_else(|| panic!("missing {id}"));
        rt.physical_input(PhysicalInput::Modifiers(Mods {
            cmd,
            shift,
            ..Default::default()
        }));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
        rt.frame(0.016);
        assert!(rt.state.error.is_none(), "{:?}", rt.state.error);
    }
    fn check(rt: &Runtime<State>, names: &[&str]) {
        assert_eq!(
            rt.state.browser.selection.names,
            names.iter().map(|n| n.to_string()).collect()
        );
    }
    #[test]
    fn click_toggle_range_and_confirm() {
        let mut rt = sample();
        press(&mut rt, "table:a:1", false, false);
        check(&rt, &["a:1"]);
        press(&mut rt, "table:b:1", true, false);
        check(&rt, &["a:1", "b:1"]);
        press(&mut rt, "table:c:1", true, true);
        check(&rt, &["a:1", "b:1", "b:2", "c:1"]);
        press(&mut rt, "table:a:2", false, true);
        check(&rt, &["a:2", "b:1"]);
        press(&mut rt, "batch-delete", false, false);
        assert!(rt.find("batch-apply").is_some());
        press(&mut rt, "table:b:1", true, false);
        check(&rt, &["a:2"]);
        assert!(rt.find("batch-apply").is_none());
        rt.key(rune::KeyEvent {
            key: rune::Key::Down,
            mods: Mods {
                shift: true,
                ..Default::default()
            },
        });
        rt.frame(0.016);
        check(&rt, &["b:1", "b:2"]);
        rt.key(rune::KeyEvent {
            key: rune::Key::Command('a'),
            mods: Mods {
                cmd: true,
                ..Default::default()
            },
        });
        rt.frame(0.016);
        assert_eq!(rt.state.browser.selection.names.len(), 6);
        rt.state.read_only = true;
        rt.invalidate();
        rt.frame(0.016);
        assert!(rt.find("batch-delete").is_none());
        rt.state.browser.filter_loaded();
        check(&rt, &[]);
    }
    #[test]
    fn tree_range_skips_folded_and_folder_includes_descendants() {
        let mut rt = sample();
        press(&mut rt, "g:b:", false, false);
        press(&mut rt, "k:a:2", true, false);
        press(&mut rt, "k:c:1", false, true);
        check(&rt, &["a:2", "c:1"]);
        press(&mut rt, "g:b:", true, false);
        check(&rt, &["a:2", "b:1", "b:2", "c:1"]);
        press(&mut rt, "g:b:", true, false);
        check(&rt, &["a:2", "c:1"]);
    }
}

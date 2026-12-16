use super::*;
pub mod selection;
use std::collections::{BTreeMap, HashSet};

#[derive(Default)]
pub struct Browser {
    tree_y: std::rc::Rc<std::cell::Cell<f32>>,
    table_y: std::rc::Rc<std::cell::Cell<f32>>,
    pub search: TextEdit,
    selection: selection::Selection,
    pub pattern: String,
    filter: String,
    pub append: bool,
    pub cursor: u64,
    keys: BTreeMap<String, Key>,
    order: Vec<String>,
    sort_by: Sort,
    descending: bool,
    flat: bool,
    folded: HashSet<String>,
    before_filter: Option<HashSet<String>>,
    scanned: Option<web_time::Instant>,
    rows: Vec<Item>,
    version: u64,
}
#[derive(Debug)]
enum Item {
    Group(String, usize, usize),
    Entry(String, usize),
}
fn display_key(key: &str) -> &str {
    key.strip_prefix("text:").unwrap_or(key)
}
fn parts(key: &str) -> impl Iterator<Item = &str> {
    let raw = display_key(key);
    raw.match_indices(':')
        .filter(move |_| !key.starts_with("hex:"))
        .map(|(i, _)| &raw[..=i])
}
impl Browser {
    pub fn offsets(&self) -> [f32; 2] {
        [self.tree_y.get(), self.table_y.get()]
    }
    pub fn names<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a str> {
        self.keys
            .range(prefix.to_owned()..)
            .map(|(k, _)| k.as_str())
            .take_while(move |k| k.starts_with(prefix))
    }
    pub fn scan_pattern(&self) -> String {
        let text = &self.search.text;
        if text.is_empty()
            || text.contains(['*', '?', '[', '\\'])
            || text.starts_with("hex:")
            || text.starts_with("text:")
        {
            text.clone()
        } else {
            // MATCH operates on bytes. Keep multibyte case folding local and
            // use an ASCII glob as a prefilter for the common path.
            let mut glob = String::from("*");
            for c in text.chars() {
                if c.is_ascii_alphabetic() {
                    glob.extend(['[', c.to_ascii_lowercase(), c.to_ascii_uppercase(), ']']);
                } else if c.is_ascii() {
                    glob.push(c)
                } else if !glob.ends_with('*') {
                    glob.push('*')
                }
            }
            if !glob.ends_with('*') {
                glob.push('*')
            }
            glob
        }
    }
    fn matches(&self, key: &str) -> bool {
        if self.filter.is_empty() {
            return true;
        }
        if key.is_ascii() {
            key.as_bytes()
                .windows(self.filter.len())
                .any(|part| part.eq_ignore_ascii_case(self.filter.as_bytes()))
        } else {
            key.to_lowercase().contains(&self.filter)
        }
    }
    fn filter_loaded(&mut self) {
        self.clear_selection();
        let s = &self.search.text;
        self.filter = if s.contains(['*', '?', '[', '\\']) {
            String::new()
        } else {
            s.to_lowercase()
        };
        if self.search.text.is_empty() {
            if let Some(saved) = self.before_filter.take() {
                self.folded = saved;
            }
        } else {
            if self.before_filter.is_none() {
                self.before_filter = Some(std::mem::take(&mut self.folded));
            }
            self.folded.clear()
        }
        self.rebuild();
        self.sort();
    }
    pub fn can_reuse(&self) -> bool {
        // Multi-page cursors and explicit searches are user work; never replace
        // them with an unfiltered first batch on re-entry.
        self.append
            || !self.pattern.is_empty()
            || self.scanned.is_some_and(|t| t.elapsed().as_secs() < 30)
    }
    pub fn len(&self) -> usize {
        self.keys.len()
    }
    pub fn merge(&mut self, keys: Vec<Key>, cursor: u64) {
        let first = self.scanned.is_none();
        self.scanned = Some(web_time::Instant::now());
        if !self.append {
            self.clear_selection();
            self.keys.clear()
        }
        self.keys.extend(
            keys.into_iter()
                .map(|mut k| (std::mem::take(&mut k.name), k)),
        );
        self.sort();
        self.cursor = cursor;
        if first && self.keys.len() > 60 && self.search.text.is_empty() {
            self.folded.extend(
                self.keys
                    .keys()
                    .filter_map(|k| parts(k).next().map(str::to_owned)),
            );
        }
        self.rebuild()
    }
    // A sorted map places descendants in one contiguous range. Track the open
    // path by row index so counts include even the children of collapsed nodes.
    fn rebuild(&mut self) {
        self.version += 1;
        self.rows.clear();
        let mut path: Vec<usize> = vec![];
        for key in self.keys.keys() {
            if !self.matches(key) {
                continue;
            }
            // Avoid quadratic work on arbitrarily long Redis keys made of separators.
            if self.flat || key.len() > 8192 || key.matches(':').count() > 128 {
                self.rows.push(Item::Entry(key.clone(), 0));
                continue;
            }
            let mut hidden = false;
            let mut depth = 0;
            for (level, prefix) in parts(key).enumerate() {
                if let Some(&i) = path.get(level)
                    && let Item::Group(p, count, _) = &mut self.rows[i]
                    && p == prefix
                {
                    *count += 1;
                } else {
                    path.truncate(level);
                    path.push(self.rows.len());
                    self.rows.push(Item::Group(prefix.to_string(), 1, level));
                }
                depth = level + 1;
                if self.folded.contains(prefix) {
                    hidden = true;
                    break;
                }
            }
            path.truncate(depth);
            if !hidden {
                self.rows.push(Item::Entry(key.clone(), depth));
            }
        }
    }
    pub fn reveal(&mut self, key: &str) {
        let mut changed = false;
        if key.len() <= 8192 {
            for prefix in parts(key).take(128) {
                changed |= self.folded.remove(prefix)
            }
        }
        if changed {
            self.rebuild()
        }
    }
    fn fold(&mut self, prefix: &str) {
        if !self.folded.remove(prefix) {
            self.folded.insert(prefix.into());
        }
        self.rebuild()
    }
    fn fold_all(&mut self) {
        if self.folded.is_empty() {
            self.folded.extend(
                self.keys
                    .keys()
                    .filter_map(|k| parts(k).next().map(str::to_owned)),
            );
        } else {
            self.folded.clear()
        }
        self.rebuild()
    }
    fn toggle(&mut self) {
        self.flat = !self.flat;
        self.rebuild()
    }
}
fn key_height() -> f32 {
    if compact() { 40. } else { 26. }
}
fn key_row(s: &State, i: usize) -> El {
    let b = &s.browser;
    let base = row()
        .role("treeitem")
        .focusable(true)
        .keyboard_focus_only()
        .focus_ring(2., -2., ACCENT)
        .h(key_height())
        .w_full()
        .items_center()
        .gap(6.)
        .pr(9.)
        .radius(4.)
        .hover(Color::WHITE.alpha(0.045));
    match &b.rows[i] {
        Item::Group(prefix, count, depth) => {
            let p = prefix.clone();
            let open = !b.folded.contains(prefix);
            let name = prefix[..prefix.len() - 1].rsplit(':').next().unwrap_or("");
            let create = if p.starts_with("text:") || p.starts_with("hex:") {
                format!("text:{p}")
            } else {
                p.clone()
            };
            base.pl(5. + (*depth).min(10) as f32 * 15.)
                .child(rune::icon(if open { &DOWN } else { &RIGHT }, 12.).color(MUTED))
                .child(glyph(if open { &OPEN } else { &FOLDER }, FOLDER_COLOR))
                .child(
                    bold(if name.is_empty() { "(empty)" } else { name }, 13., FG)
                        .truncate_middle()
                        .min_w(0.)
                        .grow(1.),
                )
                .child(mono(count.to_string(), 11., MUTED))
                .child(if s.read_only {
                    el()
                } else {
                    interactive(
                        row()
                            .key(format!("add:{prefix}"))
                            .center()
                            .size(19., 19.)
                            .radius(4.)
                            .label(format!("New key in {prefix}"))
                            .help(format!("New key in {prefix}"))
                            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                                s.new_in(&create);
                                if s.error.is_none() {
                                    tx.focus("new-key-name", false)
                                }
                            }),
                    )
                    .child(rune::icon(&ADD, 13.).color(MUTED))
                })
                .label(format!("{prefix}, {count} keys"))
                .level(*depth as u32 + 1)
                .expanded(open)
                .on_key(|s: &mut State, e, tx| {
                    let Some(prefix) = tx.focused().and_then(|k| k.strip_prefix("g:")) else {
                        return false;
                    };
                    let expand = match e.key {
                        rune::Key::Left => false,
                        rune::Key::Right => true,
                        _ => return false,
                    };
                    if s.browser.folded.contains(prefix) == expand {
                        s.browser.fold(prefix);
                    }
                    true
                })
                .help(prefix)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| selection::folder(s, &p, tx))
        }
        Item::Entry(key, depth) => {
            let kind = &b.keys[key].kind;
            let selected = if let Some(opening) = s.opening_key() {
                opening == key
            } else if s.show_detail {
                s.inspector.key() == Some(key.as_str())
            } else {
                b.is_selected(key)
            };
            let k = key.clone();
            let name = if *depth > 0 {
                display_key(key).rsplit(':').next().unwrap_or("")
            } else {
                key
            };
            base.pl(23. + (*depth).min(10) as f32 * 15.)
                .fill(if selected {
                    SELECTION
                } else {
                    Color::TRANSPARENT
                })
                .child(type_icon(kind))
                .child(
                    mono(
                        if name.is_empty() { "(empty)" } else { name },
                        12.5,
                        if selected { Color::WHITE } else { FG },
                    )
                    .truncate_middle()
                    .min_w(0.)
                    .grow(1.),
                )
                .label(format!("{key}, {kind}"))
                .level(*depth as u32 + 1)
                .a11y_selected(selected)
                .focus_selected(selected)
                .on_key(selection::row_key)
                .help(format!("{key}  ·  {kind}"))
                .on_press(move |s: &mut State, tx: &mut rune::Tx| selection::tree_click(s, &k, tx))
        }
    }
}
pub fn step(s: &mut State, event: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    let direction = match event.key {
        rune::Key::Up => -1,
        rune::Key::Down => 1,
        _ => return false,
    };
    let selected = match &s.navigation {
        Some(session::Navigation::Key(k)) => Some(k.as_str()),
        _ => s.loading_key.as_deref().or_else(|| s.inspector.key()),
    };
    let rows = &s.browser.rows;
    let mut at = rows
        .iter()
        .position(|row| matches!(row,Item::Entry(k,_) if selected==Some(k)))
        .map(|n| n as isize)
        .unwrap_or(if direction > 0 {
            -1
        } else {
            rows.len() as isize
        });
    loop {
        at += direction;
        match rows.get(at as usize) {
            Some(Item::Entry(k, _)) => {
                tx.scroll_into_view(format!("k:{k}"));
                s.inspect(k.clone());
                return true;
            }
            Some(Item::Group(..)) => continue,
            None => return true,
        }
    }
}
fn search(s: &mut State, tx: &mut rune::Tx) {
    if s.busy {
        return;
    }
    if !s.inspector.dirty() {
        s.close_inspector()
    }
    if s.page != Page::Browser {
        s.page = Page::Browser;
    }
    s.error = None;
    if s.browser.pattern.is_empty() && s.browser.search.text.is_empty() {
        s.browser.filter_loaded()
    } else {
        s.scan(false)
    }
    tx.scroll_to_y(format!("keys-{}-{}", s.server_id, s.db), 0.);
    tx.scroll_to_y(format!("table-{}-{}", s.server_id, s.db), 0.);
}
#[cfg(target_arch = "wasm32")]
pub fn mobile_action(s: &mut State, op: &str, n: usize, tx: &mut rune::Tx) {
    match s.browser.rows.get(n) {
        Some(Item::Entry(k, _)) if op == "key" => selection::tree_click(s, &k.clone(), tx),
        Some(Item::Group(p, _, _)) if op == "folder" => selection::folder(s, &p.clone(), tx),
        Some(Item::Group(p, _, _)) if op == "add" && !s.read_only => {
            let name = if p.starts_with("text:") || p.starts_with("hex:") {
                format!("text:{p}")
            } else {
                p.clone()
            };
            s.new_in(&name);
            if s.error.is_none() {
                tx.focus("new-key-name", false)
            }
        }
        _ => {}
    }
}

pub fn list(s: &State) -> El {
    let b = &s.browser;
    let mut keys = col()
        .key(format!("keys-{}-{}", s.server_id, s.db))
        .on_scroll_offset({
            let offset = b.tree_y.clone();
            move |pos| offset.set(pos.offset[1])
        })
        .grow(1.)
        .min_h(0.)
        .w_full()
        .px(7.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if b.rows.is_empty() {
        keys = keys.child(col().w_full().pt(34.).items_center().gap(6.).child(label(
            if s.busy {
                "Scanning…"
            } else if b.cursor != 0 {
                "No matches in this batch"
            } else if !b.pattern.is_empty() || !b.filter.is_empty() {
                "No matching keys"
            } else {
                "This database is empty"
            },
            13.,
            MUTED,
        )));
    } else {
        keys = keys.child(
            col()
                .key("key-rows")
                .role("tree")
                .label("Redis keys")
                .multiselectable(true)
                .focus_group()
                .no_focus_follows()
                .w_full()
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    b.rows.len(),
                    key_height(),
                    |s: &State, i| match &s.browser.rows[i] {
                        Item::Group(p, _, _) => format!("g:{p}").into(),
                        Item::Entry(k, _) => format!("k:{k}").into(),
                    },
                    key_row,
                )
                .virtual_row_labels(|s: &State, i| match &s.browser.rows[i] {
                    Item::Group(name, ..) | Item::Entry(name, ..) => name.as_str().into(),
                })
                .virtual_rows_version((s.server_id, s.db, b.version)),
        );
    }
    #[cfg(target_arch = "wasm32")]
    if compact() && !b.rows.is_empty() {
        keys = mobile::cached(
            "keys",
            format!("{}:{}:{}", s.server_id, s.db, b.search.text),
            format!("{}:{}:{:?}", b.version, s.read_only, b.selection.names),
            || {
                let rows: Vec<_> = b
                    .rows
                    .iter()
                    .map(|item| match item {
                        Item::Group(p, n, d) => (
                            p[..p.len() - 1].rsplit(':').next().unwrap_or(""),
                            *d,
                            "folder",
                            *n,
                            !b.folded.contains(p),
                        ),
                        Item::Entry(k, d) => (
                            if *d > 0 {
                                display_key(k).rsplit(':').next().unwrap_or("")
                            } else {
                                k.as_str()
                            },
                            *d,
                            b.keys[k].kind.as_str(),
                            0,
                            b.is_selected(k),
                        ),
                    })
                    .collect();
                (s.read_only, rows)
            },
        );
    }
    let mut footer = row()
        .w_full()
        .items_center()
        .h(34.)
        .px(12.)
        .border_sides([1., 0., 0., 0.], LINE)
        .child(label(
            if b.order.len() != b.len() {
                format!("{} of {} loaded", b.order.len(), b.len())
            } else {
                format!("{} loaded", b.order.len())
            },
            12.,
            MUTED,
        ))
        .child(spacer());
    if b.scan_pattern() != b.pattern && !b.search.text.is_empty() {
        footer = footer.child(button("Scan", |_| {}).on_press(search))
    } else if b.cursor != 0 {
        footer = footer.child(button("Scan more", |s| {
            if !s.busy {
                s.scan(true)
            }
        }))
    }
    let mut filter = row().w_full().px(12.).pb(10.).gap(6.).items_center().child(
        input("search", &b.search, "Filter keys…  ↵ to scan", |s| {
            &mut s.browser.search
        })
        .w(0.)
        .grow(1.)
        .label("Filter keys").landmark_entry().help("Search ignores case. Return scans Redis. Glob patterns such as user:* are case-sensitive.")
        .on_input_change(|s: &mut State, tx| {
            s.browser.filter_loaded();
            tx.scroll_to_y(format!("keys-{}-{}", s.server_id,s.db), 0.);
            tx.scroll_to_y(format!("table-{}-{}", s.server_id,s.db), 0.);
        })
        .on_submit(search)
        .on_input_key(step),
    );
    if !b.search.text.is_empty() || !b.pattern.is_empty() || !b.filter.is_empty() {
        filter = filter.child(button("Clear", |_| {}).on_press(
            |s: &mut State, tx: &mut rune::Tx| {
                if !s.busy {
                    s.browser.search.clear();
                    s.browser.filter_loaded();
                    search(s, tx)
                }
            },
        ));
    }
    let mut tools = row()
        .w_full()
        .h(39.)
        .items_center()
        .pl(15.)
        .pr(8.)
        .gap(2.)
        .child(bold("Keys", 12., MUTED))
        .child(spacer());
    if !b.flat {
        tools = tools.child(icon_btn(
            &FOLD,
            if b.folded.is_empty() {
                "Collapse namespaces"
            } else {
                "Expand namespaces"
            },
            |s| s.browser.fold_all(),
        ))
    }
    col()
        .key("keys-region")
        .role("region")
        .label("Keys")
        .grow(1.)
        .min_h(0.)
        .w_full()
        .border_sides([1., 0., 0., 0.], LINE)
        .child(
            tools
                .child(icon_btn(
                    if b.flat { &TREE } else { &LIST },
                    if b.flat {
                        "Group by namespace"
                    } else {
                        "Show full key names"
                    },
                    |s| s.browser.toggle(),
                ))
                .child(icon_btn(
                    &RELOAD,
                    &shortcut_hint("Refresh keys", 'R'),
                    State::refresh,
                ))
                .child(if s.read_only {
                    el()
                } else {
                    icon_btn(&ADD, &shortcut_hint("New key", 'K'), State::new_key).key("new-key")
                }),
        )
        .child(filter)
        .child(keys)
        .child(footer)
}
#[derive(Default, Copy, Clone, PartialEq)]
enum Sort {
    #[default]
    Name,
    Kind,
    Memory,
    Ttl,
}

fn bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1048576 {
        format!("{:.1} KiB", n as f64 / 1024.)
    } else {
        format!("{:.1} MiB", n as f64 / 1048576.)
    }
}
fn expiry(ttl: Option<i64>) -> String {
    match ttl {
        Some(-1) => "Persistent".into(),
        Some(n) if n >= 86400 => format!("{}d {}h", n / 86400, (n % 86400) / 3600),
        Some(n) if n >= 3600 => format!("{}h {}m", n / 3600, (n % 3600) / 60),
        Some(n) if n >= 60 => format!("{}m {}s", n / 60, n % 60),
        Some(n) if n >= 0 => format!("{n}s"),
        _ => "—".into(),
    }
}
impl Browser {
    fn sort(&mut self) {
        self.version += 1;
        self.order = self
            .keys
            .keys()
            .filter(|k| self.matches(k))
            .cloned()
            .collect();
        let keys = &self.keys;
        match self.sort_by {
            Sort::Name => {}
            Sort::Kind => self.order.sort_by(|a, b| keys[a].kind.cmp(&keys[b].kind)),
            Sort::Memory => self.order.sort_by_key(|k| keys[k].memory),
            Sort::Ttl => self
                .order
                .sort_by_key(|k| keys[k].ttl.filter(|&t| t >= 0).unwrap_or(i64::MAX)),
        }
        if self.descending {
            self.order.reverse()
        }
    }
    pub fn forget(&mut self, name: &str) {
        self.clear_selection();
        if self.keys.remove(name).is_some() {
            self.rebuild();
            self.sort()
        }
    }
    pub fn update(&mut self, d: &Detail, changed: bool) {
        if let Some(key) = self.keys.get_mut(&d.key) {
            let resort = match self.sort_by {
                Sort::Kind => key.kind != d.kind,
                Sort::Memory => key.memory != d.memory,
                Sort::Ttl => key.ttl != Some(d.ttl),
                Sort::Name => false,
            };
            key.kind.clone_from(&d.kind);
            key.ttl = Some(d.ttl);
            key.memory = d.memory;
            if resort {
                self.sort()
            }
        } else if changed && matches!(self.pattern.as_str(), "" | "*") {
            self.keys.insert(
                d.key.clone(),
                Key {
                    kind: d.kind.clone(),
                    ttl: Some(d.ttl),
                    memory: d.memory,
                    ..Default::default()
                },
            );
            self.rebuild();
            self.sort()
        }
        self.reveal(&d.key);
    }
}
fn grid_row(s: &State, i: usize) -> El {
    let b = &s.browser;
    let key = &b.order[i];
    let meta = &b.keys[key];
    let k = key.clone();
    let open = k.clone();
    row()
        .h(30.)
        .w_full()
        .items_center()
        .px(18.)
        .gap(10.)
        .fill(if b.is_selected(key) {
            SELECTION
        } else if i.is_multiple_of(2) {
            BG
        } else {
            PANEL.alpha(0.58)
        })
        .hover(ACCENT.alpha(0.09))
        .role("option")
        .focusable(true)
        .keyboard_focus_only()
        .focus_ring(2., -2., ACCENT)
        .focus_selected(b.is_selected(key))
        .a11y_selected(b.is_selected(key))
        .label(format!("{key}, {}", meta.kind))
        .description(format!(
            "Memory {}, expiry {}. Space selects, Enter opens.",
            meta.memory.map_or("unknown".into(), bytes),
            expiry(meta.ttl)
        ))
        .on_key(selection::row_key)
        .help(if cfg!(target_os = "macos") {
            "Double-click to open · Shift selects a range · ⌘ toggles a key"
        } else {
            "Double-click to open · Shift selects a range · Ctrl toggles a key"
        })
        .on_press(move |s: &mut State, tx: &mut rune::Tx| selection::table_click(s, &k, tx))
        .on_double_press(move |s: &mut State, tx: &mut rune::Tx| {
            if !tx.mods().shift && !tx.mods().cmd && s.batch.is_none() {
                s.inspect(open.clone())
            }
        })
        .child(type_icon(&meta.kind))
        .child(
            mono(key, 12.5, FG)
                .truncate_middle()
                .help_when_truncated(key)
                .grow(1.)
                .min_w(0.),
        )
        .child(
            label(
                &meta.kind,
                12.,
                if b.is_selected(key) {
                    FG
                } else {
                    tint(&meta.kind)
                },
            )
            .w(86.),
        )
        .child(mono(meta.memory.map_or("—".into(), bytes), 12., FG).w(106.))
        .child(
            label(
                expiry(meta.ttl),
                12.,
                if b.is_selected(key) { FG } else { MUTED },
            )
            .w(94.),
        )
}
fn grid(s: &State) -> El {
    let b = &s.browser;
    let mut head = row()
        .w_full()
        .items_center()
        .h(29.)
        .px(18.)
        .gap(10.)
        .fill(PANEL)
        .border_sides([1., 0., 1., 0.], LINE);
    for (column, title, w) in [
        (Sort::Name, "Key", 0.),
        (Sort::Kind, "Type", 86.),
        (Sort::Memory, "Memory", 106.),
        (Sort::Ttl, "TTL", 94.),
    ] {
        let selected = b.sort_by == column;
        let mut h = row()
            .h_full()
            .items_center()
            .gap(6.)
            .label(format!("Sort by {title}"))
            .key(format!("sort-{title}"))
            .role("columnheader")
            .sorted(selected.then_some(!b.descending))
            .focusable(true)
            .keyboard_focus_only()
            .focus_ring(2., -2., ACCENT)
            .on_press(move |s: &mut State| {
                let b = &mut s.browser;
                b.descending = if b.sort_by == column {
                    !b.descending
                } else {
                    column == Sort::Memory
                };
                b.sort_by = column;
                b.sort()
            })
            .child(bold(title, 11.5, if selected { FG } else { MUTED }));
        if selected {
            // Rune's browser CPU renderer cannot draw rotated layers.
            h = h.child(rune::icon(if b.descending { &DOWN } else { &UP }, 12.).color(MUTED))
        }
        head = head.child(if w == 0. { h.grow(1.) } else { h.w(w) })
    }
    let mut rows = col()
        .key(format!("table-{}-{}", s.server_id, s.db))
        .on_scroll_offset({
            let offset = b.table_y.clone();
            move |pos| offset.set(pos.offset[1])
        })
        .w_full()
        .grow(1.)
        .min_h(0.)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if b.order.is_empty() {
        rows = rows.child(
            col()
                .w_full()
                .items_center()
                .pt(65.)
                .gap(12.)
                .child(bold(
                    if s.busy {
                        "Loading keys…"
                    } else if b.cursor != 0 {
                        "No matches in this batch"
                    } else if !b.pattern.is_empty() || !b.filter.is_empty() {
                        "No matching keys"
                    } else {
                        "No keys in this database"
                    },
                    15.,
                    MUTED,
                ))
                .child(if b.cursor != 0 {
                    button("Scan more", |s| {
                        if !s.busy {
                            s.scan(true)
                        }
                    })
                } else if s.read_only {
                    el()
                } else {
                    button("Create key", State::new_key)
                }),
        )
    } else {
        rows = rows.child(
            col()
                .key("table-rows")
                .role("listbox")
                .label("All keys")
                .multiselectable(true)
                .focus_group()
                .no_focus_follows()
                .w_full()
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    b.order.len(),
                    30.,
                    |s: &State, i| format!("table:{}", s.browser.order[i]).into(),
                    grid_row,
                )
                .virtual_row_labels(|s: &State, i| s.browser.order[i].as_str().into())
                .virtual_rows_version((s.server_id, s.db, b.version)),
        )
    }
    col()
        .grow(1.)
        .min_w(0.)
        .h_full()
        .child(selection::header(s).unwrap_or_else(|| {
            row()
                .w_full()
                .h(47.)
                .items_center()
                .px(18.)
                .gap(10.)
                .child(
                    bold(format!("db{}", s.db), 15., FG)
                        .role("heading")
                        .level(1),
                )
                .child(label(
                    if b.cursor == 0 {
                        format!("{} keys", b.order.len())
                    } else {
                        format!("{} loaded", b.order.len())
                    },
                    12.,
                    MUTED,
                ))
                .child(spacer())
                .child(label("At last scan", 11.5, MUTED).help(shortcut_hint(
                    "Memory usage and time to live when last read. Refresh",
                    'R',
                )))
                .child(icon_btn(
                    &RELOAD,
                    &shortcut_hint("Refresh database", 'R'),
                    State::refresh,
                ))
                .child(if s.read_only {
                    el()
                } else {
                    primary("New key", State::new_key)
                })
        }))
        .child(head)
        .child(rows)
}
fn tabs(s: &State) -> El {
    let tab = |title: &str, active: bool| {
        interactive(
            row()
                .h_full()
                .gap(7.)
                .items_center()
                .px(13.)
                .label(title)
                .role("tab")
                .a11y_selected(active)
                .fill(if active { BG } else { Color::TRANSPARENT })
                .border_sides([if active { 2. } else { 0. }, 0., 0., 0.], ACCENT),
        )
    };
    let mut line = row()
        .role("tablist")
        .label("Open keys")
        .w_full()
        .h(34.)
        .items_center()
        .fill(PANEL)
        .border_sides([0., 0., 1., 0.], LINE)
        .child(
            tab("All keys", !s.detail_visible())
                .key("all-keys")
                .child(glyph(&LIST, MUTED))
                .child(label("All keys", 12., FG))
                .on_press(|s: &mut State| {
                    if s.can_leave() {
                        s.close_inspector()
                    }
                }),
        );
    // Preview the tab in its final position without evicting history on failure.
    let opening = s.opening_key();
    let extra = opening.filter(|key| !s.recent.contains(key));
    let skip = usize::from(extra.is_some() && s.recent.len() == 4);
    for name in s.recent.iter().skip(skip).chain(extra) {
        let key = name.clone();
        let active = opening.map_or_else(|| s.inspector.key() == Some(name), |key| key == name);
        let close = key.clone();
        line = line.child(
            tab(name, active)
                .help(name)
                .max_w(190.)
                .min_w(0.)
                .shrink()
                .child(
                    mono(name, 12., if active { FG } else { MUTED })
                        .truncate_middle()
                        .min_w(0.)
                        .shrink(),
                )
                .child(
                    interactive(
                        row()
                            .center()
                            .size(16., 16.)
                            .radius(4.)
                            .label(format!("Close {name}"))
                            .on_press(move |s: &mut State| {
                                if s.inspector.key() == Some(&close) {
                                    if !s.can_leave() {
                                        return;
                                    }
                                    s.close_inspector()
                                }
                                s.recent.retain(|n| n != &close)
                            }),
                    )
                    .child(label("×", 14., MUTED)),
                )
                .on_press(move |s: &mut State| {
                    if !active {
                        s.browser.clear_selection();
                        s.inspect(key.clone())
                    }
                }),
        )
    }
    line
}
pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let detail = if let Some(key) = s.opening_key() {
        let kind = s.browser.keys.get(key).map_or("", |k| k.kind.as_str());
        inspector::opening(key, kind, s.slow)
    } else if s.show_detail {
        inspector::view(s, cx)
    } else {
        grid(s)
    };
    let body = row()
        .w_full()
        .min_h(0.)
        .grow(1.)
        .child(if s.replacing_detail {
            detail.inert()
        } else {
            detail
        });
    let mut pane = col().w_full().h_full();
    if (!s.recent.is_empty() || s.opening_key().is_some()) && !compact() {
        pane = pane.child(if s.batch.is_some() {
            tabs(s).inert()
        } else {
            tabs(s)
        })
    }
    pane.child(body)
}
#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    #[test]
    fn search_does_not_forget_folders() {
        let mut b = Browser::default();
        b.merge(
            ["users:1:name", "users:2:name", "users:2:id"]
                .into_iter()
                .map(|k| Key {
                    name: k.into(),
                    ..Default::default()
                })
                .collect(),
            0,
        );
        b.fold("users:");
        b.search.replace_text("name");
        b.filter_loaded();
        assert_eq!(b.order.len(), 2);
        assert_eq!(b.rows.len(), 5);
        assert_eq!(b.scan_pattern(), "*[nN][aA][mM][eE]*");
        b.fold("users:2:");
        assert_eq!(b.rows.len(), 4);
        b.search.clear();
        b.filter_loaded();
        assert_eq!(b.rows.len(), 1);
        assert_eq!(b.order.len(), 3);
    }

    #[test]
    fn search_ignores_case_without_changing_key_identity() {
        let mut b = Browser::default();
        b.merge(
            [
                "currency:AED:USD",
                "currency:aed:USD",
                "currency:CAD:USD",
                "MÜNCHEN",
            ]
            .map(|name| Key {
                name: name.into(),
                ..Default::default()
            })
            .to_vec(),
            0,
        );
        for term in ["currency:a", "currency:A", "CURRENCY:a"] {
            b.search.replace_text(term);
            b.filter_loaded();
            assert_eq!(b.order, ["currency:AED:USD", "currency:aed:USD"]);
            assert_eq!(b.scan_pattern(), "*[cC][uU][rR][rR][eE][nN][cC][yY]:[aA]*");
        }
        b.search.replace_text("münchen");
        b.filter_loaded();
        assert_eq!(b.order, ["MÜNCHEN"]);
        b.search.replace_text("currency:A*");
        b.filter_loaded();
        assert_eq!(b.scan_pattern(), "currency:A*");
    }
    #[cfg(debug_assertions)]
    #[test]
    fn long_server_names_keep_actions_inside_the_row() {
        for width in [240., 312., 390.] {
            let mut s = State::default();
            crate::long_servers(&mut s);
            s.sidebar_width = width;
            let active = s.name.clone();
            let saved = s.profiles.saved.clone();
            let mut rt = Runtime::new(
                s,
                crate::view,
                (1080., 640.),
                Env {
                    scale: 1.,
                    system_dark: true,
                },
            );
            rt.frame(0.);
            let [x, _, w, _] = rt.presented("profile-1").unwrap().0;
            let [edit, _, ew, _] = rt.presented("edit-profile-1").unwrap().0;
            let [exit, _, dw, _] = rt.presented("disconnect-1").unwrap().0;
            assert!(edit > x + 120. && edit + ew <= exit && exit + dw <= x + w && x + w <= width);
            click(&mut rt, "edit-profile-1");
            assert_eq!(rt.state.profiles.selected, Some(1));
            assert_eq!(rt.state.name, active);
            click(&mut rt, "close-settings");
            click(&mut rt, "disconnect-1");
            assert!(rt.state.parked.is_empty());
            assert_eq!(rt.state.name, active);
            assert!(rt.state.profiles.saved == saved);
            assert!(rt.find("profile-1").is_some());
            click(&mut rt, "disconnect");
            assert!(rt.state.url.is_empty());
            assert!(rt.state.profiles.saved == saved);
            assert!(rt.find("profile-0").is_some());
        }
    }

    #[test]
    fn unified_navigator_preserves_session_and_draft() {
        let mut s = State {
            current: Session {
                page: Page::Browser,
                url: "redis://host/1".into(),
                db: 1,
                name: "Primary".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let live = profiles::Profile {
            name: s.name.clone(),
            url: s.url.clone(),
            read_only: false,
            ssh: None,
        };
        s.active_profile = Some(live.clone());
        s.profiles.saved = vec![
            live,
            profiles::Profile {
                name: "Other".into(),
                url: "redis://other/1".into(),
                read_only: true,
                ssh: None,
            },
        ];
        s.browser.merge(
            vec![Key {
                name: "currency:AED:USD".into(),
                kind: "string".into(),
                ..Default::default()
            }],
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
        let db = rt.find("db-1").unwrap();
        let key = rt.find("k:currency:AED:USD").unwrap();
        assert!(rt.find("profile-0").is_none());
        click(&mut rt, "new-key");
        click(&mut rt, "new-key-name");
        rt.paste("draft");
        settle(&mut rt);
        assert!(rt.state.inspector.dirty());
        for control in ["edit-active", "edit-profile-1", "new-connection"] {
            click(&mut rt, control);
            assert!(rt.find("profile-url").is_some());
            assert_eq!(rt.find("db-1"), Some(db));
            assert_eq!(rt.find("k:currency:AED:USD"), Some(key));
            assert_eq!(rt.state.name, "Primary");
            click(&mut rt, "close-settings");
            assert!(rt.state.inspector.dirty());
            assert!(rt.find("new-key-name").is_some());
        }
        click(&mut rt, "toggle-connection");
        assert!(rt.find("db-1").is_some());
        assert!(rt.find("profile-1").is_none());
        assert!(rt.find("new-key-name").is_some());
        click(&mut rt, "toggle-connection");
        click(&mut rt, "active-connection");
        assert_eq!(rt.find("db-1"), Some(db));
        assert!(rt.state.inspector.dirty());
    }
    #[test]
    #[ignore = "requires REDWOOD_TEST_URL pointing to disposable local Redis"]
    fn search_case_roundtrip() -> anyhow::Result<()> {
        let url = std::env::var("REDWOOD_TEST_URL")?;
        assert_eq!(url::Url::parse(&url)?.host_str(), Some("127.0.0.1"));
        let mut conn = redis::Client::open(url.as_str())?.get_connection()?;
        let prefix = format!("case:{}:currency:", std::process::id());
        let keys = [format!("{prefix}AED:USD"), format!("{prefix}CAD:USD")];
        for key in &keys {
            redis::cmd("SET")
                .arg(key)
                .arg("1")
                .arg("EX")
                .arg(60)
                .query::<()>(&mut conn)?;
        }
        let mut s = State {
            current: Session {
                worker: Some(session::Worker::spawn(std::sync::Arc::new(|| {}))),
                ..Default::default()
            },
            ..Default::default()
        };
        s.connect("Test".into(), url);
        let mut rt = Runtime::new(
            s,
            crate::view,
            (1080., 640.),
            Env {
                scale: 1.,
                system_dark: true,
            },
        );
        rt.poll = Some(State::poll);
        settle(&mut rt);
        click(&mut rt, "search");
        rt.paste(format!("{prefix}a"));
        settle(&mut rt);
        assert_eq!(rt.state.browser.order, keys[..1]);
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: Default::default(),
        });
        settle(&mut rt);
        assert_eq!(rt.state.browser.order, keys[..1]);
        assert_eq!(rt.state.browser.keys.len(), 1);
        redis::cmd("DEL").arg(&keys).query::<()>(&mut conn)?;
        Ok(())
    }
    #[test]
    #[ignore = "requires REDWOOD_AUTH_TEST_URL with a disposable password-protected loopback Redis"]
    fn password_reconnect_roundtrip() -> anyhow::Result<()> {
        let auth = std::env::var("REDWOOD_AUTH_TEST_URL")?;
        let (url, secret) = profiles::split_url(&auth)?;
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        assert!(secret.is_some());
        let profile = profiles::Profile {
            name: format!(
                "test-login-{}-{}",
                std::process::id(),
                chrono::Local::now().timestamp_micros()
            ),
            url: url.to_string(),
            ssh: None,
            read_only: false,
        };
        let runtime = || {
            let mut s = State {
                current: Session {
                    worker: Some(session::Worker::spawn(std::sync::Arc::new(|| {}))),
                    ..Default::default()
                },
                ..Default::default()
            };
            s.profiles.saved = vec![profile.clone()];
            s.profiles.select(0);
            let mut rt = Runtime::new(
                s,
                crate::view,
                (1080., 640.),
                Env {
                    scale: 1.,
                    system_dark: true,
                },
            );
            rt.poll = Some(State::poll);
            rt.frame(0.);
            rt
        };
        let mut rt = runtime();
        click(&mut rt, "profile-password");
        rt.paste(secret.as_ref().unwrap());
        settle(&mut rt);
        let (x, y) = rt.find("profile-connect").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        wait_for_idle(&mut rt);
        assert_eq!(rt.state.url, profile.url);
        if credentials::stored(&profile)? == Some(credentials::Store::File) {
            assert!(
                rt.state
                    .error
                    .as_deref()
                    .is_some_and(|msg| msg.contains("plaintext"))
            );
        } else {
            assert!(rt.state.error.is_none(), "{:?}", rt.state.error);
        }
        assert!(credentials::get(&profile)? == secret);
        drop(rt);
        let mut rt = runtime();
        assert!(rt.find("forget-password").is_some());
        click(&mut rt, "profile-connect");
        assert_eq!(rt.state.url, profile.url);
        click(&mut rt, "disconnect");
        click(&mut rt, "forget-password");
        assert!(credentials::get(&profile)?.is_none());
        Ok(())
    }
    #[test]
    #[ignore = "requires REDWOOD_TEST_URL pointing to disposable local Redis"]
    fn server_sessions_roundtrip() -> anyhow::Result<()> {
        let url = std::env::var("REDWOOD_TEST_URL")?;
        assert_eq!(url::Url::parse(&url)?.host_str(), Some("127.0.0.1"));
        let mut observer = redis::Client::open(url.as_str())?.get_connection()?;
        let mut clients = || -> anyhow::Result<Vec<String>> {
            let list: String = redis::cmd("CLIENT").arg("LIST").query(&mut observer)?;
            Ok(list
                .lines()
                .filter(|l| l.contains(" db=14 ") || l.contains(" db=15 "))
                .map(|l| l.split_whitespace().next().unwrap().to_string())
                .collect())
        };
        let mut s = State {
            current: Session {
                worker: Some(session::Worker::spawn(std::sync::Arc::new(|| {}))),
                ..Default::default()
            },
            ..Default::default()
        };
        s.profiles.saved = [14, 15, 999999]
            .map(|db| {
                let mut addr = url::Url::parse(&url).unwrap();
                addr.set_path(&db.to_string());
                profiles::Profile {
                    name: format!("Server {db}"),
                    url: addr.to_string(),
                    ssh: None,
                    read_only: false,
                }
            })
            .to_vec();
        let mut rt = Runtime::new(
            s,
            crate::view,
            (1080., 640.),
            Env {
                scale: 1.,
                system_dark: true,
            },
        );
        rt.poll = Some(State::poll);
        rt.on_key = Some(crate::shortcut);
        settle(&mut rt);
        click(&mut rt, "profile-0");
        assert_eq!(rt.state.db, 14);
        click(&mut rt, "search");
        rt.paste("currency:a");
        settle(&mut rt);
        click(&mut rt, "new-key");
        click(&mut rt, "new-key-name");
        rt.paste("draft-from-14");
        settle(&mut rt);
        assert!(rt.state.inspector.dirty());
        click(&mut rt, "profile-1");
        assert_eq!(rt.state.db, 15);
        assert!(!rt.state.inspector.dirty());
        let ids = clients()?;
        assert_eq!(ids.len(), 2);
        rt.key(rune::KeyEvent {
            key: rune::Key::Command('2'),
            mods: rune::Mods {
                cmd: true,
                ..Default::default()
            },
        });
        settle(&mut rt);
        assert!(rt.state.page == Page::Console);
        for _ in 0..2 {
            click(&mut rt, "toggle-connection");
            assert!(rt.state.page == Page::Console);
            assert!(rt.find("db-15").is_some());
        }
        for _ in 0..8 {
            click(&mut rt, "profile-0");
            assert_eq!(rt.state.db, 14);
            assert!(rt.state.inspector.dirty());
            assert_eq!(rt.state.browser.search.text, "currency:a");
            assert!(rt.find("new-key-name").is_some());
            click(&mut rt, "profile-1");
            assert!(rt.state.page == Page::Console);
            assert_eq!(rt.state.db, 15);
            assert_eq!(clients()?, ids);
        }
        let (x, y) = rt.find("profile-2").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..300 {
            rt.frame(0.016);
            if !rt.state.busy {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10))
        }
        assert!(rt.state.error.take().is_some());
        assert_eq!(rt.state.db, 15);
        assert_eq!(clients()?, ids);
        click(&mut rt, "close-settings");
        assert!(rt.state.page == Page::Console);
        click(&mut rt, "profile-0");
        click(&mut rt, "disconnect-1");
        assert_eq!(rt.state.db, 14);
        assert!(rt.state.inspector.dirty());
        for _ in 0..100 {
            if clients()?.len() == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5))
        }
        assert_eq!(clients()?, ids[..1]);
        click(&mut rt, "profile-1");
        click(&mut rt, "disconnect");
        assert_eq!(rt.state.db, 14);
        assert!(rt.state.inspector.dirty());
        Ok(())
    }
    #[test]
    fn switching_same_db_restores_scroll_and_selection() {
        let make = |id: u64| {
            let profile = profiles::Profile {
                name: format!("Server {id}"),
                url: format!("redis://server-{id}/0"),
                read_only: false,
                ssh: None,
            };
            let mut session = Session {
                server_id: id,
                page: Page::Browser,
                name: profile.name.clone(),
                url: profile.url.clone(),
                active_profile: Some(profile),
                ..Default::default()
            };
            session.browser.merge(
                (0..100)
                    .map(|k| Key {
                        name: format!("s{id}-{k:03}"),
                        kind: "string".into(),
                        ..Default::default()
                    })
                    .collect(),
                0,
            );
            session
        };
        let mut s = State {
            current: make(1),
            parked: vec![make(2)],
            ..Default::default()
        };
        s.profiles.saved = vec![
            s.current.active_profile.clone().unwrap(),
            s.parked[0].active_profile.clone().unwrap(),
        ];
        let mut rt = Runtime::new(
            s,
            crate::view,
            (1080., 640.),
            Env {
                scale: 1.,
                system_dark: true,
            },
        );
        rt.poll = Some(State::poll);
        settle(&mut rt);
        click(&mut rt, "table:s1-000");
        rt.update(|_, tx| {
            tx.scroll_to_instant("keys-1-0", 0., 520.);
            tx.scroll_to_instant("table-1-0", 0., 600.)
        });
        rt.frame(0.016);
        rt.frame(0.016);
        let at = rt.state.browser.offsets();
        assert_eq!(at, [520., 600.]);
        click(&mut rt, "profile-1");
        rt.frame(0.016);
        assert!(rt.find("table:s2-000").is_some());
        assert_eq!(rt.state.browser.offsets(), [0., 0.]);
        click(&mut rt, "profile-0");
        rt.frame(0.016);
        assert_eq!(rt.state.browser.offsets(), at);
        assert!(rt.state.browser.is_selected("s1-000"));
        assert!(rt.find("table:s1-021").is_some());
    }
    fn settle(rt: &mut Runtime<State>) {
        wait_for_idle(rt);
        assert!(rt.state.error.is_none(), "{:?}", rt.state.error);
    }

    fn wait_for_idle(rt: &mut Runtime<State>) {
        for _ in 0..1500 {
            rt.frame(0.016);
            if !rt.state.busy {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10))
        }
        panic!("request timed out")
    }
    #[test]
    #[ignore = "requires REDWOOD_READ_URL pointing to a Redis instance"]
    fn browse_read_only() {
        let url = std::env::var("REDWOOD_READ_URL").unwrap();
        let mut state = State {
            current: Session {
                worker: Some(session::Worker::spawn(std::sync::Arc::new(|| {}))),
                ..Default::default()
            },
            ..Default::default()
        };
        state.profiles.saved = vec![profiles::Profile {
            name: "Integration".into(),
            read_only: true,
            ssh: std::env::var("REDWOOD_READ_SSH").ok(),
            url,
        }];
        state.profiles.select(0);
        let mut rt = Runtime::new(
            state,
            super::super::view,
            (1170., 740.),
            Env {
                system_dark: true,
                scale: 1.,
            },
        );
        rt.poll = Some(State::poll);
        rt.frame(0.);
        click(&mut rt, "profile-connect");
        settle(&mut rt);
        assert!(rt.state.page == Page::Browser);
        let b = &rt.state.browser;
        println!(
            "Redis {} db{}: {} keys, {} loaded",
            rt.state.stats.version,
            rt.state.db,
            rt.state.stats.size,
            b.keys.len()
        );
        if let Some((key, _)) = b.keys.iter().find(|(_, k)| {
            matches!(
                k.kind.as_str(),
                "string" | "hash" | "set" | "zset" | "stream" | "list"
            )
        }) {
            let key = key.clone();
            let (x, y) = rt.find(&format!("table:{key}")).expect("mounted key row");
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            settle(&mut rt);
            assert!(rt.state.browser.is_selected(&key));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            settle(&mut rt);
            assert!(rt.state.inspector.key() == Some(&key));
        }
        assert!(rt.state.read_only);
        let active = rt.state.db;
        let start = rt.find(&format!("db-{active}")).unwrap();
        let original = rt.state.stats.databases.clone();
        for (db, _) in &original {
            if rt.find(&format!("db-{db}")).is_some() {
                click(&mut rt, &format!("db-{db}"));
                assert_eq!(rt.state.db, *db);
                assert_eq!(rt.state.stats.databases, original);
                assert_eq!(rt.find(&format!("db-{active}")), Some(start));
                let version = rt.state.browser.version;
                click(&mut rt, &format!("db-{db}"));
                assert_eq!(version, rt.state.browser.version);
            }
        }
        rt.state.choose_db(active);
        settle(&mut rt);
        rt.state.send(Request::Console("PING".into()));
        settle(&mut rt);
    }

    fn click(rt: &mut Runtime<State>, id: &str) {
        let (x, y) = rt.find(id).unwrap_or_else(|| panic!("missing {id}"));

        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }
    #[test]
    #[ignore = "requires REDWOOD_TEST_URL pointing to disposable local Redis"]
    fn edit_roundtrip() {
        let url = std::env::var("REDWOOD_TEST_URL").unwrap();
        assert_eq!(url::Url::parse(&url).unwrap().host_str(), Some("127.0.0.1"));
        let mut state = State {
            current: Session {
                worker: Some(session::Worker::spawn(std::sync::Arc::new(|| {}))),
                ..Default::default()
            },
            ..Default::default()
        };
        state.connect("Integration".into(), url.clone());
        let mut rt = Runtime::new(
            state,
            super::super::view,
            (1080., 640.),
            Env {
                system_dark: true,
                scale: 1.,
            },
        );
        rt.poll = Some(State::poll);
        settle(&mut rt);
        let key = format!("redwood:ui:{}", std::process::id());
        click(&mut rt, "new-key");
        click(&mut rt, "new-key-name");
        rt.paste(&key);
        settle(&mut rt);
        click(&mut rt, "value-editor");
        rt.paste(r#"{"live":true}"#);
        settle(&mut rt);
        click(&mut rt, "save-value");
        assert_eq!(rt.state.inspector.key(), Some(key.as_str()));
        click(&mut rt, "format-value");
        assert!(rt.state.inspector.dirty());
        rt.state.choose_db(1);
        assert!(rt.state.error.take().unwrap().contains("Save or discard"));
        assert!(!rt.state.busy);
        assert_eq!(rt.state.db, 0);
        assert!(rt.state.inspector.dirty());
        click(&mut rt, "save-value");
        let mut con = redis::Client::open(url).unwrap().get_connection().unwrap();
        let data = redis::cmd("GET")
            .arg(&key)
            .query::<String>(&mut con)
            .unwrap();
        assert!(data.contains('\n'));
        click(&mut rt, "delete-key");
        assert!(rt.state.show_detail);
        click(&mut rt, "confirm-delete");
        assert!(!rt.state.show_detail);
        assert!(
            !redis::cmd("EXISTS")
                .arg(key)
                .query::<bool>(&mut con)
                .unwrap()
        );
    }
    #[test]
    #[ignore = "requires REDWOOD_TEST_URL pointing to disposable local Redis"]
    fn multi_selection_roundtrip() -> anyhow::Result<()> {
        let url = std::env::var("REDWOOD_TEST_URL")?;
        assert_eq!(url::Url::parse(&url)?.host_str(), Some("127.0.0.1"));
        let mut conn = redis::Client::open(url.as_str())?.get_connection()?;
        let prefix = format!("multi:{}:", std::process::id());
        let keys: Vec<_> = (0..4).map(|i| format!("{prefix}{i}")).collect();
        let data = "x".repeat(5 * 1024 * 1024) + "tail";
        for (i, key) in keys.iter().enumerate() {
            redis::cmd("SET")
                .arg(key)
                .arg(if i == 0 { data.as_str() } else { "test" })
                .arg("EX")
                .arg(180)
                .query::<()>(&mut conn)?;
        }
        let mut s = State {
            current: Session {
                worker: Some(session::Worker::spawn(std::sync::Arc::new(|| {}))),
                ..Default::default()
            },
            ..Default::default()
        };
        s.connect("Test".into(), url);
        let mut rt = Runtime::new(
            s,
            crate::view,
            (1080., 640.),
            Env {
                scale: 1.,
                system_dark: true,
            },
        );
        rt.poll = Some(State::poll);
        settle(&mut rt);
        rt.state.browser.search.replace_text(format!("{prefix}*"));
        rt.state.scan(false);
        settle(&mut rt);
        click(&mut rt, &format!("k:{}", keys[0]));
        assert_eq!(rt.state.inspector.original().len(), data.len());
        click(&mut rt, "edit-value");
        rt.paste("new");
        settle(&mut rt);
        click(&mut rt, "save-value");
        let edited = redis::cmd("GET").arg(&keys[0]).query::<String>(&mut conn)?;
        assert!(edited.strip_prefix("new") == Some(data.as_str()));
        rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods {
            shift: true,
            ..Default::default()
        }));
        click(&mut rt, &format!("k:{}", keys[2]));
        rt.physical_input(rune::PhysicalInput::Modifiers(Default::default()));
        assert!(!rt.state.show_detail);
        for id in ["batch-expire", "batch-apply"] {
            click(&mut rt, id)
        }
        assert!(redis::cmd("TTL").arg(&keys[2]).query::<i64>(&mut conn)? > 3500);
        assert!(redis::cmd("TTL").arg(&keys[3]).query::<i64>(&mut conn)? <= 180);
        click(&mut rt, &format!("table:{}", keys[1]));
        rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods {
            cmd: true,
            ..Default::default()
        }));
        click(&mut rt, &format!("table:{}", keys[3]));
        rt.physical_input(rune::PhysicalInput::Modifiers(Default::default()));
        click(&mut rt, "batch-delete");
        assert_eq!(redis::cmd("EXISTS").arg(&keys).query::<i64>(&mut conn)?, 4);
        click(&mut rt, "batch-apply");
        assert_eq!(redis::cmd("EXISTS").arg(&keys).query::<i64>(&mut conn)?, 2);
        assert_eq!(
            rt.state.browser.order,
            vec![keys[0].clone(), keys[2].clone()]
        );
        redis::cmd("DEL").arg(&keys).query::<()>(&mut conn)?;
        Ok(())
    }
    #[test]
    fn nested_namespaces_are_lossless() {
        let mut b = Browser::default();
        let data = [
            "a",
            "a:b",
            "a:b:c",
            "a:b:d",
            "a::z",
            "a:b:",
            "a2:b:c",
            "text:hex:real",
            "hex:ffff",
            ":",
            "x:猫:☀",
        ];
        b.merge(
            data.iter()
                .map(|name| Key {
                    name: name.to_string(),
                    ..Default::default()
                })
                .collect(),
            34,
        );
        let entries = |b: &Browser| {
            b.rows
                .iter()
                .filter(|row| matches!(row, Item::Entry(..)))
                .count()
        };
        assert_eq!(entries(&b), data.len());
        assert!(
            b.rows
                .iter()
                .any(|r| matches!(r,Item::Group(p,3,1) if p=="a:b:"))
        );
        b.fold("a:b:");
        assert_eq!(entries(&b), data.len() - 3);
        b.append = true;
        b.merge(
            vec![Key {
                name: "a:b:e".into(),
                ..Default::default()
            }],
            0,
        );
        assert!(
            b.rows
                .iter()
                .any(|r| matches!(r,Item::Group(p,4,1) if p=="a:b:"))
        );
        b.fold("a:");
        b.reveal("a:b:d");
        assert_eq!(entries(&b), data.len() + 1);
        b.toggle();
        assert_eq!(entries(&b), b.rows.len());
    }

    #[test]
    fn read_only_denies_editor_and_console_mutations_before_dispatch() {
        let mut s = State {
            current: Session {
                read_only: true,
                ..Default::default()
            },
            ..Default::default()
        };
        for r in [
            Request::Console("SET x y".into()),
            Request::Console("slowlog reset".into()),
            Request::Console("eval 'return 1' 0".into()),
            Request::Delete { key: "key".into() },
        ] {
            s.send(r);
            assert!(s.error.take().unwrap().contains("read-only"));
            assert!(!s.busy)
        }
    }

    #[test]
    #[ignore = "requires REDWOOD_TEST_URL pointing to disposable local Redis"]
    fn switching_roundtrip() {
        let url = std::env::var("REDWOOD_TEST_URL").unwrap();
        assert_eq!(url::Url::parse(&url).unwrap().host_str(), Some("127.0.0.1"));
        let mut c = redis::Client::open(url.as_str())
            .unwrap()
            .get_connection()
            .unwrap();
        let prefix = format!("switch:{}:", std::process::id());
        let keys: Vec<_> = (0..2400)
            .map(|i| format!("{prefix}section:{i:04}"))
            .collect();
        let mut pipe = redis::pipe();
        for k in &keys {
            pipe.cmd("SET").arg(k).arg("1").arg("EX").arg(180).ignore();
        }
        pipe.query::<()>(&mut c).unwrap();
        let mut s = State {
            current: Session {
                worker: Some(session::Worker::spawn(std::sync::Arc::new(|| {}))),
                all_dbs: true,
                ..Default::default()
            },
            ..Default::default()
        };
        s.connect("Test".into(), url);
        let mut rt = Runtime::new(
            s,
            super::super::view,
            (1080., 640.),
            Env {
                system_dark: true,
                scale: 1.,
            },
        );
        rt.poll = Some(State::poll);
        settle(&mut rt);
        rt.state.browser.search.replace_text(format!("{prefix}*"));
        rt.state.scan(false);
        settle(&mut rt);
        while rt.state.browser.len() < 900 {
            assert_ne!(rt.state.browser.cursor, 0);
            rt.state.scan(true);
            settle(&mut rt);
        }
        let loaded = rt.state.browser.len();
        assert!(loaded > 800);
        let first = rt.state.browser.order[0].clone();
        rt.state.inspect(first.clone());
        settle(&mut rt);
        let version = rt.state.browser.version;
        let position = rt.find("db-0").unwrap();
        for _ in 0..12 {
            rt.pointer_down(position.0, position.1);
            rt.pointer_up(position.0, position.1);
            assert!(!rt.state.busy);
            rt.frame(0.016);
            assert_eq!(rt.state.browser.version, version);
            assert_eq!(rt.state.inspector.key(), Some(first.as_str()));
        }
        let cursor = rt.state.browser.cursor;
        rt.state.send(Request::Expire {
            key: first.clone(),
            seconds: 120,
        });
        settle(&mut rt);
        assert_eq!(rt.state.browser.cursor, cursor);
        assert_eq!(rt.state.browser.len(), loaded);
        click(&mut rt, &format!("g:{prefix}section:"));
        assert!(
            rt.state
                .browser
                .folded
                .contains(&format!("{prefix}section:"))
        );
        click(&mut rt, &format!("add:{prefix}section:"));
        assert!(rt.find("new-key-name").is_some());
        assert!(!rt.state.inspector.dirty());
        assert!(
            rt.state
                .browser
                .folded
                .contains(&format!("{prefix}section:"))
        );
        let before = rt.state.stats.databases.clone();
        let (x, y) = rt.find("db-1").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        assert_eq!(rt.state.browser.len(), loaded);
        assert_eq!(rt.state.stats.databases, before);
        settle(&mut rt);
        assert_eq!(rt.state.db, 1);
        assert_eq!(rt.find("db-0"), Some(position));
        rt.state.choose_db(2);
        rt.state.choose_db(3);
        rt.state.choose_db(0);
        settle(&mut rt);
        assert_eq!(rt.state.db, 0);
        assert_eq!(rt.state.browser.len(), loaded);
        assert_eq!(rt.state.browser.cursor, cursor);
        assert!(
            rt.state
                .browser
                .folded
                .contains(&format!("{prefix}section:"))
        );
        // Failed SELECT leaves the previous database and connection recoverable.
        rt.state.choose_db(9999999);
        for _ in 0..1000 {
            rt.frame(0.016);
            if !rt.state.busy {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5))
        }
        assert!(rt.state.error.take().is_some());
        assert_eq!(rt.state.db, 0);
        rt.state.inspect(first.clone());
        settle(&mut rt);
        assert_eq!(rt.state.inspector.key(), Some(first.as_str()));
        redis::cmd("UNLINK")
            .arg(&keys)
            .query::<u64>(&mut c)
            .unwrap();
    }
}

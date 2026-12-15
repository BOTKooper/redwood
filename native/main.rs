#![forbid(unsafe_code)]
#[cfg(all(test, debug_assertions))]
mod accessibility;
#[cfg(not(target_arch = "wasm32"))]
mod backend;
mod browser;
mod bulk;
#[cfg(not(target_arch = "wasm32"))]
mod credentials;
mod inspector;
#[cfg(target_arch = "wasm32")]
mod mobile;
#[cfg(not(target_arch = "wasm32"))]
mod profiles;
mod protocol;
mod session;
mod tools;
#[cfg(not(target_arch = "wasm32"))]
mod tunnel;
mod ui;
#[cfg(not(target_arch = "wasm32"))]
use backend::Backend;
use protocol::*;
#[cfg(target_arch = "wasm32")]
#[path = "web_profiles.rs"]
mod profiles;
use rune::{AppSpec, Color, Cx, El, ScrollSpec, TextEdit, col, el, row, text, text_input, tok};
use ui::*;

#[derive(Default, Clone, Copy, PartialEq)]
enum Page {
    #[default]
    Connections,
    Browser,
    Console,
    Overview,
}

#[derive(Default)]
struct State {
    profiles: profiles::Profiles,
    sidebar_width: f32,
    servers_hidden: bool,
    mobile_picker: bool,
    current: Session,
    parked: Vec<Session>,
    opening: Option<session::Worker>,
    queued_server: Option<profiles::Profile>,
    restore_scroll: Option<[f32; 2]>,
}
impl std::ops::Deref for State {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.current
    }
}
impl std::ops::DerefMut for State {
    fn deref_mut(&mut self) -> &mut Session {
        &mut self.current
    }
}
#[derive(Default)]
struct Session {
    active_profile: Option<profiles::Profile>,
    server_id: u64,
    return_page: Page,
    inspector: inspector::Inspector,
    tools: tools::Tools,
    browser: browser::Browser,
    page: Page,
    worker: Option<session::Worker>,
    name: String,
    url: String,
    db: i64,
    stats: Stats,
    error: Option<String>,
    busy: bool,
    pending: usize,
    next_refresh: f64,
    show_detail: bool,
    replacing_detail: bool,
    all_dbs: bool,
    navigation: Option<session::Navigation>,
    loading_key: Option<String>,
    started: Option<web_time::Instant>,
    slow: bool,
    selecting: bool,
    ignore_detail: bool,
    batch: Option<std::sync::Arc<bulk::Progress>>,
    ssh: bool,
    cluster: bool,
    notice: Option<String>,
    committed: bool,
    read_only: bool,
    cache_order: std::collections::VecDeque<i64>,
    cache: std::collections::BTreeMap<i64, session::Workspace>,
    recent: Vec<String>,
}
impl State {
    #[cfg(not(target_arch = "wasm32"))]
    fn shutdown(&mut self, _: &mut rune::Tx) {
        if let Some(batch) = &self.batch {
            batch.cancel()
        }
        self.worker.take();
        self.opening.take();
        self.parked.clear();
    }
    fn initial() -> Self {
        let mut s = State::default();
        if !s.profiles.saved.is_empty() {
            s.profiles.select(0)
        }
        s
    }
    fn can_leave(&mut self) -> bool {
        if self.busy {
            return false;
        }
        if self.inspector.dirty() {
            self.page = Page::Browser;
            self.error = Some("Save or discard your changes before leaving this key.".into());
            return false;
        }
        true
    }
    fn close_inspector(&mut self) {
        self.show_detail = false;
        self.inspector = Default::default();
    }
    fn new_key(&mut self) {
        if self.read_only {
            self.error = Some("This connection is read only.".into());
            return;
        }
        if self.can_leave() {
            self.error = None;
            self.page = Page::Browser;
            self.browser.clear_selection();
            self.inspector.create();
            self.show_detail = true;
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn edit_active(&mut self) {
        if self.busy {
            return;
        }
        if let Some(active) = self.active_profile.clone() {
            let index = self.profiles.saved.iter().position(|p| p == &active);
            self.profile(index);
            if index.is_none() {
                self.profiles.load(&active, None)
            }
        }
    }
    fn previous_page(&self) -> Page {
        match self.return_page {
            Page::Connections => Page::Browser,
            page => page,
        }
    }
    fn close_settings(&mut self, tx: &mut rune::Tx) {
        if !self.url.is_empty() && self.page == Page::Connections {
            self.navigate(self.previous_page(), tx)
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn profile(&mut self, index: Option<usize>) {
        if self.busy {
            return;
        }
        self.browser.cancel_review();
        if self.page != Page::Connections {
            self.return_page = self.page
        }
        self.tools.cancel_confirmation();
        self.page = Page::Connections;
        self.error = None;
        if let Some(i) = index {
            self.profiles.select(i)
        } else {
            self.profiles.new_profile()
        }
    }
    fn navigate(&mut self, page: Page, tx: &mut rune::Tx) {
        if self.batch.is_some() {
            return;
        }
        self.browser.cancel_review();
        if page != Page::Console {
            self.tools.cancel_confirmation()
        }
        if self.page == Page::Connections {
            self.error = None;
            tx.blur();
        }
        self.page = page;
        if page == Page::Console && !compact() {
            tx.focus("command", false);
        }
        if page == Page::Overview {
            self.next_refresh = 0.;
        }
    }
}
fn nav(icon: &'static rune::Icon, title: &str, active: bool) -> El {
    interactive(
        row()
            .label(title)
            .h(if compact() { 42. } else { 27. })
            .w_full()
            .gap(8.)
            .px(9.)
            .items_center()
            .radius(5.)
            .fill(if active { SURFACE } else { Color::TRANSPARENT }),
    )
    .child(glyph(icon, if active { ACCENT } else { MUTED }))
    .child(
        label(title, 13., if active { Color::WHITE } else { FG })
            .truncate()
            .grow(1.)
            .min_w(0.),
    )
}
fn databases(s: &State) -> El {
    if s.cluster {
        return row()
            .items_center()
            .h(42.)
            .px(14.)
            .gap(8.)
            .child(glyph(&DB, ACCENT))
            .child(bold("Cluster", 13., FG))
            .child(label("db0", 12., MUTED));
    }
    let mut indexes: std::collections::BTreeMap<_, _> = s.stats.databases.iter().copied().collect();
    indexes.insert(s.db, s.stats.size);
    indexes.entry(0).or_default();
    if s.all_dbs && !s.cluster {
        for db in 0..16 {
            indexes.entry(db).or_default();
        }
    }
    let mut rows = col()
        .key("dbs")
        .role("listbox")
        .label("Databases")
        .focus_group()
        .no_focus_follows()
        .w_full()
        .px(7.)
        .h((if compact() { 42. } else { 27. }) * indexes.len().min(6) as f32)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    for (db, count) in indexes {
        let selected = db == s.db;
        rows = rows.child(
            nav(&DB, &format!("db{db}"), selected)
                .key(format!("db-{db}"))
                .role("option")
                .label(format!("db{db}, {count} keys"))
                .focus_selected(selected)
                .a11y_selected(selected)
                .child(mono(
                    count.to_string(),
                    12.,
                    if selected { FG } else { MUTED },
                ))
                .on_press(move |s: &mut State| {
                    s.mobile_picker = false;
                    s.choose_db(db)
                }),
        )
    }
    col()
        .w_full()
        .pb(9.)
        .child(
            row()
                .w_full()
                .px(16.)
                .h(34.)
                .items_center()
                .child(bold("Databases", 12., MUTED))
                .child(spacer())
                .child(
                    interactive(label(
                        if s.all_dbs && !s.cluster {
                            "Hide empty"
                        } else {
                            "Show all"
                        },
                        11.5,
                        ACCENT,
                    ))
                    .role("button")
                    .expanded(s.all_dbs)
                    .on_press(|s: &mut State| s.all_dbs = !s.all_dbs),
                ),
        )
        .child(rows)
}
impl State {
    fn width(&self) -> f32 {
        if self.sidebar_width == 0. {
            312.
        } else {
            self.sidebar_width
        }
    }
    fn new_in(&mut self, prefix: &str) {
        if self.read_only {
            self.error = Some("This connection is read only.".into());
            return;
        }
        if self.can_leave() {
            self.page = Page::Browser;
            self.error = None;
            self.browser.clear_selection();
            self.inspector.create_in(prefix);
            self.show_detail = true;
        }
    }
}
fn server_row(s: &State, p: &profiles::Profile, index: usize) -> El {
    let active = s.active_profile.as_ref() == Some(p);
    let live = if active {
        Some(&s.current)
    } else {
        s.parked
            .iter()
            .find(|w| w.active_profile.as_ref() == Some(p))
    };
    let selected = s.page == Page::Connections && s.profiles.selected == Some(index);
    let target = p.clone();
    let mut name = row()
        .items_center()
        .pl(9.)
        .gap(8.)
        .grow(1.)
        .min_w(0.)
        .child(glyph(&SERVER, if live.is_some() { GREEN } else { MUTED }))
        .child(
            bold(&p.name, 13., if active { Color::WHITE } else { FG })
                .truncate_middle()
                .grow(1.)
                .min_w(0.),
        );
    if let Some(session) = live {
        if session.inspector.dirty() {
            name = name.child(
                el().size(6., 6.)
                    .radius(3.)
                    .fill(FOLDER_COLOR)
                    .help("Unsaved changes"),
            )
        }
        if s.width() >= 280. || p.name.chars().count() <= 12 {
            name = name.child(mono(
                if session.cluster {
                    "Cluster".to_string()
                } else {
                    format!("db{}", session.db)
                },
                11.,
                MUTED,
            ))
        }
    } else if s.busy
        && s.profiles.selected == Some(index)
        && (s.opening.is_some() || s.url.is_empty())
    {
        name = name.child(label("Opening…", 11., ACCENT));
    }
    #[cfg(not(target_arch = "wasm32"))]
    let edit = p.clone();
    let mut line = interactive(
        row()
            .key(if active {
                "active-connection".into()
            } else {
                format!("profile-{index}")
            })
            .label(&p.name)
            .description(format!(
                "{}{}{}",
                if active {
                    "Active connection"
                } else if live.is_some() {
                    "Connected"
                } else {
                    "Disconnected"
                },
                if p.read_only { ", read only" } else { "" },
                if live.is_some_and(|session| session.inspector.dirty()) {
                    ", unsaved changes"
                } else {
                    ""
                }
            ))
            .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                tx.blur();
                s.mobile_picker = false;
                s.open_server(target.clone())
            })
            .w_full()
            .h(if compact() { 46. } else { 30. })
            .items_center()
            .gap(2.)
            .radius(5.)
            .fill(if active {
                SURFACE
            } else if selected {
                SELECTION
            } else {
                Color::TRANSPARENT
            }),
    )
    .hover(Color::WHITE.alpha(if active { 0.04 } else { 0.055 }))
    .child(name);
    #[cfg(not(target_arch = "wasm32"))]
    {
        line = line.child(
            icon_button_without_hint(
                &PENCIL,
                &format!("Connection settings for {}", p.name),
                move |s| {
                    if s.busy {
                        return;
                    }
                    if active {
                        s.edit_active()
                    } else if s.profiles.saved.get(index) == Some(&edit) {
                        s.profile(Some(index))
                    } else {
                        s.profile(None);
                        s.profiles.load(&edit, None)
                    }
                },
            )
            .key(if active {
                "edit-active".to_string()
            } else {
                format!("edit-profile-{index}")
            }),
        );
    }
    if active {
        line = line.child(
            icon_button_without_hint(
                &UNPLUG,
                &format!("Disconnect {}", p.name),
                State::disconnect,
            )
            .key("disconnect"),
        )
    } else if live.is_some() {
        let other = p.clone();
        line = line.child(
            icon_button_without_hint(&UNPLUG, &format!("Disconnect {}", p.name), move |s| {
                s.disconnect_other(&other)
            })
            .key(format!("disconnect-{index}")),
        )
    }
    line
}
fn connections(s: &State) -> El {
    let connected = !s.url.is_empty();
    let mut rail = col().key("connections").w_full().grow(1.).min_h(0.);
    let mut header = row().w_full().h(38.).px(8.).items_center().gap(5.);
    if connected && !compact() {
        header = header.child(
            icon_btn(
                &MENU,
                if s.servers_hidden {
                    "Show servers"
                } else {
                    "Hide servers"
                },
                |s| s.servers_hidden = !s.servers_hidden,
            )
            .key("toggle-connection"),
        )
    }
    if connected && s.servers_hidden && !compact() {
        header = header
            .child(glyph(&SERVER, GREEN))
            .child(bold(&s.name, 13., FG).truncate_middle().grow(1.).min_w(0.));
        #[cfg(not(target_arch = "wasm32"))]
        {
            header = header.child(
                icon_button_without_hint(
                    &PENCIL,
                    &format!("Connection settings for {}", s.name),
                    State::edit_active,
                )
                .key("edit-active"),
            );
        }
        header = header.child(
            icon_button_without_hint(&UNPLUG, "Disconnect", State::disconnect).key("disconnect"),
        );
    } else {
        header = header
            .child(bold("Connections", 12., MUTED))
            .child(spacer());
        let count = s.parked.len() + usize::from(connected);
        if count > 0 {
            header = header.child(label(format!("{count} open"), 11.5, MUTED))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            header = header.child(
                icon_btn(&ADD, &shortcut_hint("New connection", 'N'), |s| {
                    s.profile(None)
                })
                .key("new-connection"),
            );
        }
    }
    rail = rail.child(header);
    if !connected || !s.servers_hidden || compact() {
        let mut rows: Vec<_> = s.profiles.saved.iter().collect();
        for p in std::iter::once(&s.current)
            .chain(&s.parked)
            .filter_map(|w| w.active_profile.as_ref())
        {
            if !rows.contains(&p) {
                rows.push(p)
            }
        }
        let mut saved = col()
            .key("profiles")
            .w_full()
            .px(7.)
            .pb(5.)
            .gap(1.)
            .scroll(ScrollSpec {
                stick_bottom: false,
            });
        if connected {
            saved = saved.h((if compact() { 47. } else { 31. }) * rows.len().min(5) as f32 + 5.)
        } else {
            saved = saved.grow(1.).min_h(0.)
        }
        for (i, p) in rows.iter().enumerate() {
            saved = saved.child(server_row(s, p, i))
        }
        rail = rail.child(saved);
    }
    if connected && compact() {
        return rail.child(databases(s));
    }
    if connected {
        rail = rail
            .child(el().w_full().h(1.).fill(LINE))
            .child(databases(s))
            .child(if s.batch.is_some() {
                browser::list(s).inert()
            } else {
                browser::list(s)
            });
    }
    rail
}
fn sidebar(s: &State) -> El {
    let rail = col()
        .key("navigator")
        .role("navigation")
        .label("Connections and databases")
        .w(s.width())
        .h_full()
        .fill(PANEL)
        .border_sides([0., 1., 0., 0.], LINE)
        .child(connections(s));
    rail.child(
        el().w(5.)
            .key("sidebar-width")
            .focusable(true)
            .keyboard_focus_only()
            .role("slider")
            .label("Sidebar width")
            .range_value(s.width().into(), 240., 390.)
            .range_step(10.)
            .focus_ring(2., -2., ACCENT)
            .on_step(|s: &mut State, delta, _| {
                s.sidebar_width = (s.width() + 10. * delta as f32).clamp(240., 390.)
            })
            .on_step_limit(|s: &mut State, end, _| s.sidebar_width = if end { 390. } else { 240. })
            .pin(None, Some(0.), Some(0.), Some(0.))
            .cursor(rune::Cursor::ResizeColumn)
            .hover(ACCENT.alpha(0.3))
            .on_drag(|s: &mut State, d, _| {
                if d.phase == rune::Phase::Down {
                    d.data = s.width()
                }
                s.sidebar_width = (d.data + d.dx).clamp(240., 390.);
            }),
    )
}

const TOOLBAR_HEIGHT: f32 = 46.;

fn toolbar(s: &State, insets: rune::ChromeInsets) -> El {
    // Wayland caption buttons can sit on either side. Server frames need no inset.
    let left = if cfg!(target_os = "macos") {
        92.
    } else {
        insets.leading + 14.
    };
    let mut bar = row()
        .window_drag()
        .h(TOOLBAR_HEIGHT)
        .pr(insets.trailing)
        .w_full()
        .items_center()
        .fill(PANEL)
        .border_sides([0., 0., 1., 0.], LINE);
    let brand = row()
        .w(s.width())
        .pl(left)
        .pr(10.)
        .items_center()
        .gap(8.)
        .child(
            rune::icon(&STACK, 19.)
                .color(RED)
                .key("brand-icon")
                .a11y_hidden(),
        )
        .child(bold("Redwood", 14., FG));
    if s.url.is_empty() {
        return bar.child(brand);
    }
    bar = bar
        .child(brand)
        .child(el().w(1.).h(20.).fill(LINE))
        .child(el().w(13.));
    let mut pages = row()
        .key("pages")
        .role("tablist")
        .label("Workspace")
        .focus_group()
        .no_focus_follows()
        .items_center();
    for (page, icon, title, key) in [
        (Page::Browser, &TREE, "Browser", '1'),
        (Page::Console, &TERM, "Console", '2'),
        (Page::Overview, &CHART, "Overview", '3'),
    ] {
        let active = page == s.page;
        let c = if active { FG } else { MUTED };
        pages = pages.child(
            interactive(
                row()
                    .h(29.)
                    .items_center()
                    .gap(7.)
                    .px(12.)
                    .radius(6.)
                    .fill(if active { SURFACE } else { Color::TRANSPARENT })
                    .label(title)
                    .key(title)
                    .role("tab")
                    .focus_selected(active)
                    .a11y_selected(active)
                    .help(shortcut_hint(title, key))
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| s.navigate(page, tx)),
            )
            .child(glyph(icon, if active { ACCENT } else { MUTED }))
            .child(bold(title, 12.5, c)),
        )
    }
    bar.child(pages)
}
fn status(s: &State) -> El {
    let mut bar = row()
        .h(25.)
        .w_full()
        .px(13.)
        .gap(9.)
        .items_center()
        .border_sides([1., 0., 0., 0.], LINE)
        .fill(PANEL);
    if let Some(error) = &s.error {
        return bar
            .child(
                label(error, 12., RED)
                    .role("alert")
                    .help(error)
                    .grow(1.)
                    .truncate(),
            )
            .child(
                interactive(label("Dismiss", 12., FG))
                    .role("button")
                    .label("Dismiss error")
                    .on_press(|s: &mut State| s.error = None),
            );
    }
    #[cfg(target_arch = "wasm32")]
    let endpoint = s.name.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let endpoint = url::Url::parse(&s.url)
        .ok()
        .map(|u| {
            format!(
                "{}:{}",
                u.host_str().unwrap_or(""),
                u.port().unwrap_or(6379)
            )
        })
        .unwrap_or_default();
    bar = bar
        .child(el().size(6., 6.).radius(3.).fill(GREEN))
        .child(mono(endpoint, 11., MUTED).truncate_middle().max_w(240.))
        .child(label(
            format!("db{}    /    {} keys", s.db, s.stats.size),
            11.5,
            FG,
        ))
        .child(spacer());
    if s.ssh {
        bar = bar.child(bold("SSH", 11.5, GREEN))
    }
    if let Some(msg) = &s.notice {
        bar = bar.child(
            interactive(label(msg, 11.5, GREEN))
                .role("button")
                .label(format!("{msg}. Dismiss notification"))
                .max_w(190.)
                .truncate()
                .help(msg)
                .on_press(|s: &mut State| s.notice = None),
        )
    }
    if s.read_only {
        bar = bar.child(bold("Read only", 11.5, FOLDER_COLOR))
    }
    if s.slow {
        bar = bar.child(label("Waiting for Redis…", 11.5, ACCENT))
    }
    if !s.stats.version.is_empty() {
        bar = bar.child(label(
            format!(
                "{} clients      {} ops/s      {} memory      Redis {}",
                s.stats.clients, s.stats.ops, s.stats.memory, s.stats.version
            ),
            11.5,
            MUTED,
        ))
    }
    bar
}
fn compact() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        #[wasm_bindgen::prelude::wasm_bindgen]
        extern "C" {
            #[wasm_bindgen(js_name=redwoodCompact)]
            fn narrow() -> bool;
        }
        narrow()
    }
    #[cfg(not(target_arch = "wasm32"))]
    false
}

fn mobile(s: &State, cx: &mut Cx<State>) -> El {
    let connected = !s.url.is_empty();
    let picking = !connected || s.mobile_picker;
    let detail = s.page == Page::Browser && s.detail_visible();
    let mut top = row()
        .w_full()
        .h(48.)
        .px(12.)
        .items_center()
        .gap(8.)
        .fill(PANEL)
        .border_sides([0., 0., 1., 0.], LINE);
    if !connected {
        top = top
            .child(glyph(&STACK, RED))
            .child(bold("Redwood", 16., FG));
        if s.busy {
            top = top.child(spacer()).child(label("Connecting…", 13., ACCENT));
        }
    } else {
        if detail && !picking {
            top = top.child(
                row()
                    .h(44.)
                    .items_center()
                    .gap(3.)
                    .pr(8.)
                    .label("Back to keys")
                    .child(glyph(&LEFT, ACCENT))
                    .child(bold("Keys", 14., ACCENT))
                    .on_press(|s: &mut State, tx: &mut rune::Tx| {
                        if s.can_leave() {
                            tx.blur();
                            s.close_inspector();
                            s.restore_scroll = Some(s.browser.offsets());
                        }
                    }),
            );
        }
        top = top.child(
            row()
                .grow(1.)
                .min_w(0.)
                .h(44.)
                .items_center()
                .gap(7.)
                .label("Connections and databases")
                .child(glyph(&SERVER, GREEN))
                .child(bold(&s.name, 14., FG).truncate_middle().min_w(0.))
                .child(mono(format!("db{}", s.db), 12., MUTED))
                .child(glyph(if picking { &UP } else { &DOWN }, ACCENT))
                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                    tx.blur();
                    s.mobile_picker = !s.mobile_picker;
                    if !s.mobile_picker {
                        s.restore_scroll = Some(s.browser.offsets());
                    }
                }),
        );
        if s.read_only {
            top = top.child(bold("Read only", 11., FOLDER_COLOR));
        }
    }
    let body = if !connected && s.profiles.saved.is_empty() {
        profiles::view(s, cx)
    } else if picking {
        connections(s)
    } else {
        match s.page {
            Page::Console => tools::console(s, cx),
            Page::Overview => tools::overview(s, cx),
            _ if detail => browser::view(s, cx),
            _ => browser::list(s),
        }
    };
    // Rune keeps the canvas at layout size while the keyboard pans or covers it.
    // Inset the workspace so canvas controls and HTML overlays share coordinates.
    let [_, y, _, height] = cx.visible_viewport();
    let mut root = col()
        .instant_changes()
        .w_full()
        .h_full()
        .pt(y)
        .pb((cx.window_height() - y - height).max(0.))
        .fill(BG)
        .child(top)
        .child(col().w_full().grow(1.).min_h(0.).child(body));
    if s.error.is_some() {
        root = root.child(status(s));
    } else if let Some(msg) = &s.notice {
        root = root.child(
            label(msg, 12., GREEN)
                .truncate()
                .padding(8.)
                .on_press(|s: &mut State| s.notice = None),
        );
    }
    if connected {
        let mut tabs = row()
            .w_full()
            .h(50.)
            .fill(PANEL)
            .border_sides([1., 0., 0., 0.], LINE);
        for (page, icon, title) in [
            (Page::Browser, &TREE, "Browser"),
            (Page::Console, &TERM, "Console"),
            (Page::Overview, &CHART, "Overview"),
        ] {
            let ink = if !picking && s.page == page {
                ACCENT
            } else {
                MUTED
            };
            tabs = tabs.child(
                row()
                    .w(0.)
                    .grow(1.)
                    .h_full()
                    .center()
                    .gap(5.)
                    .label(title)
                    .child(glyph(icon, ink))
                    .child(bold(title, 12., ink))
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        tx.blur();
                        s.mobile_picker = false;
                        s.navigate(page, tx);
                        if page == Page::Browser {
                            s.restore_scroll = Some(s.browser.offsets());
                        }
                    }),
            );
        }
        root = root.child(tabs);
    }
    root
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    cx.press_on_return();
    let title = match s.page {
        Page::Connections => "Connection settings",
        Page::Browser => "Key browser",
        Page::Overview => "Server overview",
        Page::Console => "Redis console",
    };
    #[cfg(target_arch = "wasm32")]
    {
        tools::sync_info(s, cx);
        tools::sync_prompt(s, cx);
    }
    if compact() {
        let body = mobile(s, cx)
            .role("main")
            .label(if s.mobile_picker || s.url.is_empty() {
                "Connections"
            } else {
                title
            });
        #[cfg(target_arch = "wasm32")]
        mobile::finish(cx);
        return body;
    }
    #[cfg(target_arch = "wasm32")]
    mobile::finish(cx);
    let body = match s.page {
        Page::Connections => profiles::view(s, cx),
        Page::Browser => browser::view(s, cx),
        Page::Overview => tools::overview(s, cx),
        Page::Console => tools::console(s, cx),
    };
    let mut root = col()
        .instant_changes()
        .w_full()
        .h_full()
        .fill(BG)
        .child(toolbar(s, cx.chrome_insets()))
        .child(
            row().grow(1.).min_h(0.).w_full().child(sidebar(s)).child(
                col()
                    .key("workspace")
                    .role("main")
                    .label(title)
                    .grow(1.)
                    .min_w(0.)
                    .h_full()
                    .child(body),
            ),
        );
    if !s.url.is_empty() || s.error.is_some() {
        root = root.child(status(s))
    }
    root
}
fn shortcut(s: &mut State, e: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if s.batch.is_some() {
        return true;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if e.is_command('n') {
        s.profile(None);
        return true;
    }
    if s.url.is_empty() {
        return false;
    }
    if s.page == Page::Connections && matches!(e.key, rune::Key::Escape | rune::Key::Command('w')) {
        s.close_settings(tx);
        return true;
    }
    if s.page == Page::Browser
        && s.show_detail
        && s.opening_key().is_none()
        && inspector::document_shortcut(&mut s.inspector, e, tx)
    {
        return true;
    }
    if browser::selection::shortcut(s, e, tx) {
        return true;
    }
    match e.key {
        rune::Key::Down | rune::Key::Up if s.page == Page::Browser && tx.focused().is_none() => {
            return browser::step(s, e, tx);
        }
        rune::Key::Command('1') => s.navigate(Page::Browser, tx),
        rune::Key::Command('2') => s.navigate(Page::Console, tx),
        rune::Key::Command('3') => s.navigate(Page::Overview, tx),
        rune::Key::Command('f') => {
            s.page = Page::Browser;
            tx.focus("search", false)
        }
        rune::Key::Command('r') => s.refresh(),
        rune::Key::Command('k') => {
            s.new_key();
            tx.focus_when_shown("new-key-name", false)
        }
        rune::Key::Escape if s.page == Page::Browser && s.show_detail => {
            if s.can_leave() {
                s.close_inspector()
            }
        }
        rune::Key::Command('w') if s.page == Page::Browser && s.show_detail => {
            if s.can_leave() {
                if let Some(key) = s.current.inspector.key() {
                    s.current.recent.retain(|k| k != key)
                }
                s.close_inspector()
            }
        }
        rune::Key::Command('s') if s.show_detail && s.page == Page::Browser => inspector::save(s),
        _ => return false,
    }
    true
}
fn main() {
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::args().nth(1).as_deref() == Some("--serve") {
        if let Err(e) = session::server::run() {
            eprintln!("{e:#}");
            std::process::exit(1)
        }
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::args().nth(1).as_deref() == Some("--store-password") {
        if let Err(e) = profiles::store_from_stdin() {
            eprintln!("{e:#}");
            std::process::exit(1)
        }
        return;
    }
    let spec = AppSpec {
        #[cfg(debug_assertions)]
        scenes: &[
            ("browser", preview),
            ("large-json", |s| {
                preview(s);
                inspector::preview_json(s);
            }),
            ("long-servers", long_servers),
            ("narrow-servers", |s| {
                long_servers(s);
                s.sidebar_width = 240.
            }),
            ("wide-servers", |s| {
                long_servers(s);
                s.sidebar_width = 390.
            }),
            #[cfg(not(target_arch = "wasm32"))]
            ("settings", |s| {
                preview(s);
                s.edit_active()
            }),
            ("selection", |s| {
                preview(s);
                browser::selection::preview(s)
            }),
            ("grid", |s| {
                preview(s);
                s.close_inspector();
                s.recent.clear()
            }),
            ("create", |s| {
                preview(s);
                s.new_key()
            }),
            ("console", |s| {
                preview(s);
                s.page = Page::Console
            }),
            ("overview", |s| {
                preview(s);
                tools::preview_metrics(s, false)
            }),
            ("hover", |s| {
                preview(s);
                tools::preview_metrics(s, true)
            }),
        ],
        families: ("system-ui, Inter", "ui-monospace, Menlo"),
        min_size: Some((1080., 640.)),
        setup: Some(|s: &mut State, wake| {
            #[cfg(target_arch = "wasm32")]
            mobile::setup(wake.clone());
            s.worker = Some(session::Worker::spawn(wake))
        }),
        poll: Some(State::poll),
        on_key: Some(shortcut),
        ..AppSpec::new("Redwood", (1300., 810.), State::initial, view)
    };
    let app = rune::App::new(spec).tab_visits_controls(true);
    #[cfg(not(target_arch = "wasm32"))]
    let app = app.on_close(State::shutdown).on_quit(State::shutdown);
    #[cfg(target_os = "linux")]
    let app = {
        rune::set_app_id("local.redwood.redis");
        rune::set_app_icon(include_bytes!("../assets/redwood.png").as_slice())
            .expect("valid embedded Redwood icon");
        // Let Rune keep native decorations on X11 and Wayland compositors
        // that provide them, and integrate the controls into our toolbar otherwise.
        app.titlebar(rune::Titlebar::new(TOOLBAR_HEIGHT))
    };
    #[cfg(target_os = "macos")]
    let app = app.chrome(rune::Chrome {
        traffic_lights: Some((15., 16.)),
        drag_regions: true,
        ..Default::default()
    });
    app.run();
}

#[cfg(debug_assertions)]
fn long_servers(s: &mut State) {
    preview(s);
    let make = |prefix: &str, suffix: &str, len: usize| {
        let middle = "booking-production-services-replication-group-europe-west-cache-";
        let host = format!(
            "{prefix}{}{suffix}",
            &middle.repeat(2)[..len - prefix.len() - suffix.len()]
        );
        profiles::Profile {
            name: host.clone(),
            url: format!("redis://{host}:6379/0"),
            read_only: false,
            ssh: None,
        }
    };
    let active = make("prod-", "-primary.eu1", 50);
    let other = make("prod-", "-replica.eu2", 100);
    s.name = active.name.clone();
    s.url = active.url.clone();
    s.active_profile = Some(active.clone());
    s.parked.push(Session {
        page: Page::Browser,
        name: other.name.clone(),
        url: other.url.clone(),
        active_profile: Some(other.clone()),
        cluster: true,
        ..Default::default()
    });
    s.profiles.saved = vec![active, other, make("staging-", "-cache.eu3", 75)];
}

#[cfg(debug_assertions)]
fn preview(s: &mut State) {
    s.profiles.saved.clear();
    s.name = "Development".into();
    s.url = "redis://localhost".into();
    let profile = profiles::Profile {
        name: s.name.clone(),
        url: s.url.clone(),
        read_only: false,
        ssh: None,
    };
    s.active_profile = Some(profile.clone());
    s.profiles.saved = vec![
        profile,
        profiles::Profile {
            name: "Staging".into(),
            url: "redis://staging".into(),
            read_only: true,
            ssh: None,
        },
    ];
    s.page = Page::Browser;
    s.stats = Stats {
        cluster: false,
        size: 5428,
        clients: 12,
        memory: "4.8M".into(),
        version: "8.0.2".into(),
        databases: vec![(0, 5428), (1, 209), (4, 125)],
        ..Default::default()
    };
    s.current.tools.sample(&s.current.stats);
    s.next_refresh = 60.;
    s.recent = vec!["account:0019".into(), "billing:0065".into()];
    let kinds = ["hash", "string", "list", "zset", "set", "stream"];
    let keys = (0..240)
        .map(|i| Key {
            name: format!(
                "{}:{:04}",
                ["account", "billing", "cache", "jobs", "mail", "session"][i / 40],
                i + 19
            ),
            kind: kinds[i % 6].into(),
            ttl: Some(if i % 4 == 0 { 3600 } else { -1 }),
            memory: Some((150 + i * 215) as u64),
        })
        .collect();
    s.browser.merge(keys, 123);
    s.browser.reveal("account:0019");
    s.inspector.load(Detail {
        key: "account:0019".into(),
        memory: Some(150),
        kind: "hash".into(),
        ttl: 3600,
        len: 5,
        rows: [
            ("id", "19"),
            ("name", "Mira"),
            ("plan", "Developer"),
            ("active", "true"),
            ("region", "eu-west-1"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect(),
        next: None,
    });
    s.show_detail = true;
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn toolbar_clears_window_controls_on_either_side() {
    for (leading, trailing) in [(0., 0.), (120., 0.), (0., 120.)] {
        let state = State {
            current: Session {
                url: "redis://localhost".into(),
                ..Default::default()
            },
            sidebar_width: 240.,
            ..Default::default()
        };
        let mut rt = rune::Runtime::new(
            state,
            |s, cx| toolbar(s, cx.chrome_insets()),
            (1080., TOOLBAR_HEIGHT),
            rune::Env::new(true, 1.),
        );
        let mut insets = rune::ChromeInsets::default();
        insets.leading = leading;
        insets.trailing = trailing;
        rt.set_chrome_insets(insets);
        rt.frame(0.);
        let [x, _, _, _] = rt.presented("brand-icon").unwrap().0;
        assert_eq!(x, leading + 14.);
        let [x, _, w, _] = rt.presented("Overview").unwrap().0;
        assert!(x + w <= 1080. - trailing);
        let (x, y) = rt.find("Console").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.1);
        assert!(rt.state.page == Page::Console);
    }
}

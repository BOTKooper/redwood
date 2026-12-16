// Normal sessions use opaque handles. Only the editor requests endpoint details.
use super::*;
pub use crate::protocol::Profile;

use std::cell::RefCell;
use wasm_bindgen::prelude::*;

#[derive(serde::Deserialize)]
struct Update {
    profiles: Vec<Profile>,
    saved: Option<usize>,
    connect: bool,
}
thread_local! {
    static UPDATE: RefCell<Option<Update>> = const { RefCell::new(None) };
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = redwoodProfiles)]
    fn catalog() -> String;
    #[wasm_bindgen(js_name = redwoodEditProfile)]
    fn editor(handle: Option<String>);
    #[wasm_bindgen(js_name = redwoodListenProfiles)]
    fn listen(callback: JsValue);
}

pub fn setup(wake: rune::Waker) {
    let cb = Closure::<dyn Fn(String)>::new(move |data: String| {
        UPDATE.with(|slot| slot.replace(serde_json::from_str(&data).ok()));
        wake();
    });
    listen(cb.into_js_value());
}

impl State {
    pub(super) fn profile(&mut self, index: Option<usize>) {
        if self.busy {
            return;
        }
        let target = index.map(|i| &self.profiles.saved[i]);
        if target.is_some()
            && std::iter::once(&self.current)
                .chain(&self.parked)
                .any(|s| s.active_profile.as_ref() == target && s.inspector.dirty())
        {
            self.error = Some("Save or discard this connection’s pending key edits first.".into());
            return;
        }
        editor(target.map(|p| p.url.clone()));
    }
}

pub fn poll(s: &mut State) -> bool {
    let Some(update) = UPDATE.with(|slot| slot.take()) else {
        return false;
    };
    // Discard only the sessions whose handles have been retired.
    s.parked.retain(|w| {
        w.inspector.dirty()
            || w.active_profile
                .as_ref()
                .is_none_or(|p| update.profiles.contains(p))
    });
    if s.active_profile
        .as_ref()
        .is_some_and(|p| !update.profiles.contains(p))
    {
        s.disconnect();
    }
    s.profiles.saved = update.profiles;
    s.profiles.selected = update.saved;
    s.error = None;
    if update.connect
        && let Some(i) = update.saved
    {
        s.mobile_picker = false;
        s.open_server(s.profiles.saved[i].clone());
    }
    true
}

pub struct Profiles {
    pub saved: Vec<Profile>,
    pub selected: Option<usize>,
}
impl Default for Profiles {
    fn default() -> Self {
        Self {
            saved: serde_json::from_str(&catalog()).unwrap_or_default(),
            selected: None,
        }
    }
}
impl Profiles {
    pub fn select(&mut self, index: usize) {
        self.selected = Some(index);
    }
    pub fn read_only(&self) -> bool {
        self.selected.is_some_and(|n| self.saved[n].read_only)
    }
    pub fn ssh(&self) -> Option<String> {
        None
    }
    pub fn connected(&mut self, profile: &Profile) {
        self.selected = self.saved.iter().position(|p| p == profile);
    }
    pub fn clear_secret(&mut self) {}
    pub fn editing(&self, _: &Profile) -> bool {
        false
    }
}
pub fn split_url(raw: &str) -> anyhow::Result<(url::Url, Option<String>)> {
    Ok((url::Url::parse(raw)?, None))
}
pub fn connect(s: &mut State) {
    if let Some(i) = s.profiles.selected {
        let p = s.profiles.saved[i].clone();
        s.connect(p.name, p.url);
    }
}
pub fn view(s: &State, _: &mut Cx<State>) -> El {
    let (title, hint) = if s.profiles.saved.is_empty() {
        (
            "Connect to Redis",
            "Add your first connection to start browsing.",
        )
    } else if s.busy {
        ("Connecting…", "Opening a Redis session on the server.")
    } else {
        (
            "Choose a connection",
            "Select a server in the sidebar to browse its databases.",
        )
    };
    col()
        .grow(1.)
        .h_full()
        .center()
        .gap(10.)
        .child(bold(title, 19., FG))
        .child(label(hint, 13., MUTED))
        .child(
            primary("Add connection", |s| s.profile(None))
                .key("add-connection")
                .h(36.)
                .disabled(s.busy),
        )
}

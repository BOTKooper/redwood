// The server supplies opaque profile handles. Its addresses and secrets stay there.
use super::*;
pub use crate::protocol::Profile;

#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = redwoodProfiles)]
    fn catalog() -> String;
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
            "No connections configured",
            "Save a connection on the server and restart it.",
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
}

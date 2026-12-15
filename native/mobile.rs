// The browser owns momentum and selection in these panes. Keep actions on
// Rune's event loop so they use the same draft, busy and read-only checks.
use super::*;
use std::cell::RefCell;
use wasm_bindgen::prelude::*;

struct Panel {
    kind: &'static str,
    scope: String,
    data: String,
    revision: String,
}
thread_local! {
    static DISPLAYED: RefCell<Option<Panel>> = const {RefCell::new(None)};
    static PANEL: RefCell<Option<Panel>> = const {RefCell::new(None)};
    static ACTION: RefCell<Option<(String,usize,String)>> = const {RefCell::new(None)};
}
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name=redwoodListen)]
    fn listen(cb: JsValue);
    #[wasm_bindgen(js_name=redwoodPanel)]
    fn render(kind: &str, scope: &str, data: &str, rect: &[f32]);
}
pub fn setup(wake: rune::Waker) {
    let cb = Closure::<dyn Fn(String, usize, String)>::new(move |op, index, value| {
        ACTION.with(|a| a.replace(Some((op, index, value))));
        wake();
    });
    listen(cb.into_js_value());
}
pub fn panel(kind: &'static str, scope: String, data: impl serde::Serialize) -> El {
    cached(kind, scope, String::new(), || data)
}

// Do not serialize a whole database, document or transcript again when
// only a caret, clock or toolbar changed. Empty revision means always send.
pub fn cached<T: serde::Serialize>(
    kind: &'static str,
    scope: String,
    revision: String,
    make: impl FnOnce() -> T,
) -> El {
    let same = !revision.is_empty()
        && DISPLAYED.with(|last| {
            last.borrow()
                .as_ref()
                .is_some_and(|p| p.kind == kind && p.scope == scope && p.revision == revision)
        });
    PANEL.with(|p| {
        p.replace(Some(Panel {
            kind,
            scope,
            revision,
            data: if same {
                String::new()
            } else {
                serde_json::to_string(&make()).unwrap()
            },
        }))
    });
    col().key("native-scroll").w_full().grow(1.).min_h(0.)
}
pub fn finish(cx: &Cx<State>) {
    if let Some(mut panel) = PANEL.with(|p| p.take())
        && let Some(rect) = cx.window_layout("native-scroll")
    {
        render(panel.kind, &panel.scope, &panel.data, &rect);
        panel.data = String::new();
        DISPLAYED.with(|last| last.replace(Some(panel)));
    } else {
        DISPLAYED.with(|last| last.take());
        render("", "", "", &[]);
    }
}
// A viewport or animation frame can draw before poll consumes a DOM edit.
// Keep the browser's newer draft until the event loop catches up.
pub fn prompt_pending() -> bool {
    ACTION.with_borrow(|a| {
        a.as_ref()
            .is_some_and(|(op, _, _)| matches!(op.as_str(), "input" | "submit" | "shortcut"))
    })
}

pub fn poll(s: &mut State, tx: &mut rune::Tx) -> bool {
    let Some((op, index, value)) = ACTION.with(|a| a.take()) else {
        return false;
    };
    if !compact() || s.mobile_picker || s.batch.is_some() || s.replacing_detail {
        return false;
    }
    match s.page {
        Page::Browser if s.show_detail => inspector::mobile_action(s, &op, index),
        Page::Browser => browser::mobile_action(s, &op, index, tx),
        Page::Console => tools::mobile_action(s, &op, index, &value, tx),
        _ => return false,
    }
    true
}

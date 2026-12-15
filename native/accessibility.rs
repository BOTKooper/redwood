use super::*;
use rune::{Env, Key, KeyEvent, Runtime};

fn scene(configure: impl FnOnce(&mut State)) -> Runtime<State> {
    let mut s = State::default();
    preview(&mut s);
    configure(&mut s);
    let mut rt = Runtime::new(
        s,
        view,
        (1080., 640.),
        Env {
            scale: 1.,
            system_dark: true,
        },
    );
    rt.set_tab_visits_controls(true);
    rt.on_key = Some(shortcut);
    rt.frame(0.);
    rt
}

fn focus(rt: &mut Runtime<State>, id: &str) {
    rt.update(|_, tx| tx.focus(id, true));
    rt.frame(0.);
    assert_eq!(rt.presented_focus_key(), Some(id));
}
fn press(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Default::default(),
    });
    rt.frame(0.1);
    rt.frame(0.2);
}

fn node<'a>(tree: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if tree["key"] == key {
        return Some(tree);
    }
    tree["children"]
        .as_array()?
        .iter()
        .find_map(|child| node(child, key))
}

#[test]
fn keyboard_tree() {
    let mut rt = scene(|_| {});
    let tree = rt.accessibility_json();
    let item = node(&tree, "k:account:0019").unwrap();
    assert_eq!(item["role"], "tree-item");
    assert_eq!(item["name"], "account:0019, hash");
    assert_eq!(item["states"][0], "selected");
    assert_eq!(
        node(&tree, "remove-entry-2").unwrap()["name"],
        "Remove Field plan"
    );
    focus(&mut rt, "g:account:");
    press(&mut rt, Key::Left);
    assert!(rt.find("k:account:0019").is_none());
    press(&mut rt, Key::Right);
    press(&mut rt, Key::Down);
    assert_eq!(rt.presented_focus_key(), Some("k:account:0019"));
}

#[test]
fn keyboard_grid() {
    let mut rt = scene(|s| s.close_inspector());
    focus(&mut rt, "table:account:0019");
    press(&mut rt, Key::Down);
    assert_eq!(rt.presented_focus_key(), Some("table:account:0020"));
    press(&mut rt, Key::Text(" ".into()));
    assert!(rt.state.browser.is_selected("account:0020"));
    rt.key(KeyEvent {
        key: Key::Down,
        mods: rune::Mods {
            shift: true,
            ..Default::default()
        },
    });
    rt.frame(0.3);
    assert_eq!(rt.presented_focus_key(), Some("table:account:0021"));
    assert!(rt.state.browser.is_selected("account:0020"));
    assert!(rt.state.browser.is_selected("account:0021"));
    press(&mut rt, Key::End);
    assert_eq!(rt.presented_focus_key(), Some("table:session:0258"));
}

#[test]
fn history_keyboard() {
    let mut rt = scene(|s| tools::preview_metrics(s, false));
    focus(&mut rt, "activity-history");
    press(&mut rt, Key::Left);
    assert!(rt.find("sample-time").is_some());
    let tree = rt.accessibility_json();
    let slider = node(&tree, "activity-history").unwrap();
    assert_eq!(slider["range"][0], 22.);
    assert!(slider.to_string().contains("5425 keys"), "{slider}");
    press(&mut rt, Key::Tab);
    assert!(rt.find("sample-time").is_none());
}

#[test]
fn keyboard_history_survives_pointer_exit() {
    for (key, expected) in [(Key::Home, 0.), (Key::Left, 22.)] {
        let mut rt = scene(|s| tools::preview_metrics(s, false));
        let [x, y, w, h] = rt.presented("chart-0").unwrap().0;
        rt.pointer_move(x + w - 1., y + h / 2.);
        rt.frame(0.01);
        assert!(rt.find("sample-time").is_some());
        focus(&mut rt, "activity-history");
        press(&mut rt, key);
        rt.pointer_move(10., 10.);
        rt.frame(0.3);
        assert_eq!(rt.presented_focus_key(), Some("activity-history"));
        let tree = rt.accessibility_json();
        assert_eq!(
            node(&tree, "activity-history").unwrap()["range"][0],
            expected
        );
        press(&mut rt, Key::Tab);
        assert!(rt.find("sample-time").is_none());
    }
}

#[test]
fn landmarks() {
    let mut rt = scene(|_| {});
    for id in [
        "toggle-connection",
        "search",
        "all-keys",
        "toggle-connection",
    ] {
        press(&mut rt, Key::Function(6));
        assert_eq!(rt.presented_focus_key(), Some(id));
    }
    focus(&mut rt, "sidebar-width");
    press(&mut rt, Key::Right);
    assert_eq!(rt.state.width(), 322.);
    press(&mut rt, Key::Home);
    assert_eq!(rt.state.width(), 240.);
}

#[test]
fn secure_password() {
    let mut rt = scene(|s| s.edit_active());
    focus(&mut rt, "profile-password");
    rt.paste("redwood-test-secret");
    rt.frame(0.2);
    let ax = rt.accessibility_json();
    let input = node(&ax, "profile-password").unwrap();
    assert_eq!(input["name"], "Password");
    assert_eq!(input["role"], "password-input");
    assert!(!ax.to_string().contains("redwood-test-secret"));
}

#[test]
fn keyboard_collection_actions() {
    let mut rt = scene(|_| {});
    focus(&mut rt, "open-entry-0");
    press(&mut rt, Key::Down);
    assert_eq!(rt.presented_focus_key(), Some("remove-entry-0"));
    press(&mut rt, Key::Enter);
    assert!(rt.find("confirm-delete").is_some());
    assert!(!rt.state.busy);
}

#[test]
fn keyboard_sort_and_open() {
    let mut rt = scene(|s| s.close_inspector());
    focus(&mut rt, "sort-Memory");
    press(&mut rt, Key::Enter);
    assert!(rt.find("table:session:0258").is_some());
    focus(&mut rt, "table:session:0258");
    // Simulate an in-flight request. Opening queues the focused key.
    rt.state.busy = true;
    press(&mut rt, Key::Enter);
    assert!(
        matches!(&rt.state.navigation,Some(session::Navigation::Key(key)) if key=="session:0258")
    );
}

#[test]
fn contrast() {
    // Rune colors use linear RGB.
    let luminance = |c: Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let ratio = |fg, bg| (luminance(fg) + 0.05) / (luminance(bg) + 0.05);
    for bg in [BG, PANEL, SURFACE] {
        for fg in [FG, MUTED, ACCENT, RED, GREEN, FOLDER_COLOR] {
            assert!(ratio(fg, bg) >= 4.5);
        }
    }
    assert!(ratio(FG, SELECTION) >= 4.5);
    assert!(ratio(ACCENT, SELECTION) >= 3.);
}

use super::*;
use rune::{Icon, icon};
use tok::TextStyle;

/// #17181c
pub const BG: Color = Color {
    r: 0.0085681,
    g: 0.0091341,
    b: 0.0116122,
    a: 1.,
};
/// #202126
pub const PANEL: Color = Color {
    r: 0.0144438,
    g: 0.0152085,
    b: 0.0193824,
    a: 1.,
};
/// #303137
pub const SURFACE: Color = Color {
    r: 0.0295568,
    g: 0.0307134,
    b: 0.0382044,
    a: 1.,
};
/// #38393f
pub const LINE: Color = Color {
    r: 0.0395462,
    g: 0.0409152,
    b: 0.0497066,
    a: 1.,
};
/// #e1e2e8
pub const FG: Color = Color {
    r: 0.7529422,
    g: 0.7605245,
    b: 0.8069523,
    a: 1.,
};
/// #a0a2af
pub const MUTED: Color = Color {
    r: 0.3515326,
    g: 0.3613068,
    b: 0.4286905,
    a: 1.,
};
/// #94b2ff
pub const ACCENT: Color = Color {
    r: 0.2961383,
    g: 0.4452012,
    b: 1.0,
    a: 1.,
};
/// #ff827d
pub const RED: Color = Color {
    r: 1.0,
    g: 0.223228,
    b: 0.2050787,
    a: 1.,
};
/// #71d8ad
pub const GREEN: Color = Color {
    r: 0.1651322,
    g: 0.6866853,
    b: 0.4178851,
    a: 1.,
};
/// #e7bb77
pub const FOLDER_COLOR: Color = Color {
    r: 0.7991027,
    g: 0.496933,
    b: 0.184475,
    a: 1.,
};
/// #354e7d
pub const SELECTION: Color = Color {
    r: 0.0356013,
    g: 0.0761854,
    b: 0.2050787,
    a: 1.,
};
pub fn label(s: impl Into<String>, size: f32, color: Color) -> El {
    text(s.into()).font(TextStyle::new(size, 430.)).color(color)
}
pub fn bold(s: impl Into<String>, size: f32, color: Color) -> El {
    text(s.into()).font(TextStyle::new(size, 610.)).color(color)
}
pub fn mono(s: impl Into<String>, size: f32, color: Color) -> El {
    text(s.into())
        .font(TextStyle::new(size, 450.).mono())
        .color(color)
}
pub fn spacer() -> El {
    el().grow(1.)
}
pub fn interactive(e: El) -> El {
    e.focusable(true)
        .focus_ring(2., 1., ACCENT)
        .hover(Color::WHITE.alpha(0.06))
        .press(Color::WHITE.alpha(0.12))
}
fn control(title: &str, bg: Color, fg: Color, action: impl Fn(&mut State) + 'static) -> El {
    interactive(
        row()
            .h(27.)
            .center()
            .px(11.)
            .radius(5.)
            .fill(bg)
            .role("button")
            .label(title)
            .on_press(action),
    )
    .child(label(title, 12.5, fg))
}
pub fn button(title: &str, action: impl Fn(&mut State) + 'static) -> El {
    control(title, SURFACE, FG, action).border(1., Color::WHITE.alpha(0.07))
}
pub fn primary(title: &str, action: impl Fn(&mut State) + 'static) -> El {
    control(title, ACCENT, BG, action)
}
pub fn danger(title: &str, action: impl Fn(&mut State) + 'static) -> El {
    control(title, RED.alpha(0.12), RED, action).border(1., RED.alpha(0.3))
}
pub fn input(
    key: &str,
    edit: &TextEdit,
    placeholder: &str,
    get: fn(&mut State) -> &mut TextEdit,
) -> El {
    text_input(edit, TextStyle::new(13., 430.))
        .key(key)
        .label(if placeholder.is_empty() {
            key
        } else {
            placeholder
        })
        .single_line()
        .w_full()
        .h(30.)
        .px(10.)
        .py(6.)
        .color(FG)
        .fill(BG)
        .border(1., LINE)
        .radius(5.)
        .focus_ring(1.5, 0., ACCENT)
        .placeholder(placeholder, MUTED)
        .on_edit(get)
}
pub fn tint(kind: &str) -> Color {
    match kind {
        "string" => Color {
            r: 0.2269659,
            g: 0.4910208,
            b: 1.0,
            a: 1.,
        },
        "hash" => GREEN,
        "set" => Color {
            r: 0.6375969,
            g: 0.3277781,
            b: 1.0,
            a: 1.,
        },
        "zset" => Color {
            r: 0.9386857,
            g: 0.5647115,
            b: 0.1651322,
            a: 1.,
        },
        "list" => ACCENT,
        "stream" => Color {
            r: 0.1274377,
            g: 0.6724432,
            b: 0.8468732,
            a: 1.,
        },
        _ => MUTED,
    }
}
macro_rules! glyph {
 ($name:ident,$path:literal)=>{pub static $name:Icon=Icon{name:stringify!($name),view:24.,body:concat!(r#"<path fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" d=""#,$path,r#""/>"#)};};
}
glyph!(
    STACK,
    "M2 7 12 2 22 7 12 12Z M2 12 12 17 22 12 M2 17 12 22 22 17"
);
glyph!(SERVER, "M3 4H21V11H3Z M3 13H21V20H3Z M6 7.5H7 M6 16.5H7");
glyph!(
    DB,
    "M3 6C3 1 21 1 21 6S3 11 3 6V18C3 23 21 23 21 18V6 M3 12C3 17 21 17 21 12"
);
glyph!(TERM, "M4 5 11 12 4 19 M13 19H21");
glyph!(CHART, "M2 12H7L10 3 14 21 17 12H22");
glyph!(RELOAD, "M20 10A8.3 8.3 0 1 0 19 17 M20 4V10H14");
glyph!(
    FOLDER,
    "M2 6Q2 4 4 4H10L12 7H20Q22 7 22 9V18Q22 20 20 20H4Q2 20 2 18Z"
);
glyph!(LIST, "M4 5H5 M4 12H5 M4 19H5 M9 5H21 M9 12H21 M9 19H21");
glyph!(KEY, "M9 10A5.5 5.5 0 1 1 14 15L8 21H3V16Z M16 8H16.1");
glyph!(
    UNPLUG,
    "M2 22 5 19 M3 12 12 21 M4 13C-1 18 6 25 11 20 M5.5 14.5 8.5 11.5 M9.5 18.5 12.5 15.5 M12 3 21 12 M13 4C18 -1 25 6 20 11 M19 5 22 2"
);
pub fn glyph(i: &'static Icon, c: Color) -> El {
    icon(i, 16.).color(c)
}
pub fn shortcut_hint(title: &str, key: char) -> String {
    let chord = rune::Chord::new(rune::ChordKey::Char(key)).with(rune::ChordMod::Primary);
    format!("{title}  {}", chord.label())
}

pub fn icon_btn(i: &'static Icon, title: &str, f: impl Fn(&mut State) + 'static) -> El {
    icon_button_without_hint(i, title, f).help(title)
}
pub fn icon_button_without_hint(
    i: &'static Icon,
    title: &str,
    f: impl Fn(&mut State) + 'static,
) -> El {
    interactive(
        row()
            .size(if crate::compact() { 36. } else { 27. }, 27.)
            .center()
            .radius(6.)
            .role("button")
            .label(title)
            .on_press(f),
    )
    .child(glyph(i, MUTED))
}

glyph!(UP, "M5 16L12 9L19 16");
glyph!(DOWN, "M5 9L12 16L19 9");
glyph!(LEFT, "M15 5L8 12L15 19");
glyph!(RIGHT, "M9 5L16 12L9 19");
glyph!(ADD, "M5 12H19 M12 5V19");
glyph!(TREE, "M5 4V19H11 M5 10H11 M11 7H20V13H11Z M11 16H20V22H11Z");
glyph!(FOLD, "M6 3L12 9L18 3 M6 21L12 15L18 21");
glyph!(OPEN, "M3 19V5H10L12 8H21V11 M3 19H19L22 11H6Z");
glyph!(STRING, "M5 7V5H19V7 M12 5V19 M9 19H15");
glyph!(HASH, "M10 4L6 20 M18 4L14 20 M4 9H21 M3 15H20");
glyph!(
    SET,
    "M9 5C5 5 7 11 4 12C7 13 5 19 9 19 M15 5C19 5 17 11 20 12C17 13 19 19 15 19"
);
glyph!(
    SORTED,
    "M3 5H14 M3 11H12 M3 17H9 M17 8V21L13 17 M17 21L21 17"
);
glyph!(STREAM, "M2 12H4 M7 6V18 M12 3V21 M17 8V16 M20 12H22");
pub fn type_icon(kind: &str) -> El {
    glyph(
        match kind {
            "hash" => &HASH,
            "string" => &STRING,
            "set" => &SET,
            "zset" => &SORTED,
            "list" => &LIST,
            "stream" => &STREAM,
            _ => &KEY,
        },
        tint(kind),
    )
}
#[cfg(not(target_arch = "wasm32"))]
glyph!(
    PENCIL,
    "M4 16L16 4Q18 2 20 4Q22 6 20 8L8 20L3 21Z M14 6L18 10"
);
glyph!(MENU, "M3 5H21 M3 12H21 M3 19H21");

pub fn copy_text(tx: &mut rune::Tx, value: impl AsRef<str>) {
    #[cfg(target_arch = "wasm32")]
    {
        #[wasm_bindgen::prelude::wasm_bindgen]
        extern "C" {
            #[wasm_bindgen(js_name=redwoodCopyText)]
            fn copy(text: &str) -> bool;
        }
        if copy(value.as_ref()) {
            return;
        }
    }
    tx.copy(value.as_ref())
}

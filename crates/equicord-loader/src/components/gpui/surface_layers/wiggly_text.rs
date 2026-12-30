use std::sync::OnceLock;
use std::time::Instant;

use super::super::{Div, Gpui, SharedString, render_with_app, surface_animation, surface_refs};
use crate::api::settings_model;

pub(crate) struct Wiggle {
    text: String,
    x: bool,
    y: bool,
}

impl Wiggle {
    pub(crate) fn parse(content: &str) -> Option<Self> {
        let (end, x, y) = match content.as_bytes() {
            [b'<', b'~', ..] => ("~>", true, false),
            [b'^', b'~', ..] => ("~^", false, true),
            [b')', b'~', ..] => ("~(", true, true),
            _ => return None,
        };
        let text = content[2..].strip_suffix(end)?;
        if text.trim().is_empty()
            || text.chars().count() > 128
            || !text.chars().all(|c| c.is_alphanumeric() || " !?.,'-".contains(c))
        {
            return None;
        }
        Some(Self {
            text: text.to_owned(),
            x,
            y,
        })
    }

    fn offset(&self, index: usize, millis: u64, intensity: f32) -> (f32, f32) {
        let delay = (index as u64 * 25) % 1200;
        let Some(elapsed) = millis.checked_sub(delay) else {
            return (0.0, 0.0);
        };
        let phase = (elapsed % 1200) as f32 * std::f32::consts::TAU / 1200.0;
        let x = if self.x { -phase.cos() * intensity } else { 0.0 };
        let y = if self.y { -phase.sin() * intensity } else { 0.0 };
        (x, y)
    }
}

pub(crate) use super::super::surface_refs::register_wiggle as remember;

pub(crate) unsafe fn render(div: *mut Div, window: usize, app: usize, id: u64) {
    static START: OnceLock<Instant> = OnceLock::new();
    let Some(wiggle) = surface_refs::take_wiggle(id) else {
        return;
    };
    let Some(&field) = super::CHILDREN.get() else { return };
    // SAFETY: div_layout owns this Div before child layout and CHILDREN verified its field.
    let Some(list) = (unsafe { super::children(div, field) }) else {
        return;
    };
    if list.count != 1 || !super::super::is_ready() || app == 0 {
        return;
    }
    let intensity = settings_model::value("plugins.WigglyText.intensity")
        .and_then(|value| value.as_f64())
        .unwrap_or(4.0)
        .clamp(1.0, 10.0) as f32;
    // SAFETY: div_layout borrows the live App and Window on the render thread.
    let animate = unsafe { !surface_animation::reduce_motion(app) && surface_animation::request_frame(window) };
    let millis = START.get_or_init(Instant::now).elapsed().as_millis() as u64;
    render_with_app(app as *mut _, || {
        let g = Gpui;
        let mut line = g.style(g.flex(g.div()), |style| {
            style.put(style.layout.flex_wrap, 1u8);
            style.width(1.0);
        });
        if animate {
            for (index, ch) in wiggle.text.chars().enumerate() {
                let (x, y) = wiggle.offset(index, millis, intensity);
                let glyph = g.style(g.div(), |style| {
                    style.px::<1>(style.layout.inset, y);
                    style.px::<1>(style.layout.inset + 24, x);
                });
                let text = if ch == ' ' { '\u{a0}' } else { ch };
                line = g.child(line, g.text_child(glyph, SharedString::owned(&text.to_string())));
            }
        } else {
            line = g.text_child(line, SharedString::owned(&wiggle.text));
        }
        // SAFETY: the sole initialized child moves into a hidden wrapper so GPUI retains ownership.
        unsafe {
            super::hide_child(&mut *list.elements);
            div.write(g.child(div.read(), line));
        }
    });
}

#[test]
fn wiggly_text_matches_whole_plain_messages_and_staggers_each_character() {
    for raw in [
        "<~~>",
        "<~ ~>",
        "<~abc~^",
        "<~abc~>_",
        "x ^~a~^",
        "<~||secret||~>",
        ")~**bold**~(",
        "<~a~><~b~>",
    ] {
        assert!(Wiggle::parse(raw).is_none(), "{raw}");
    }
    assert!(Wiggle::parse(&format!("<~{}~>", "a".repeat(129))).is_none());
    for (raw, x, y) in [("<~a b~>", -4.0, 0.0), ("^~a b~^", 0.0, -4.0), (")~a b~(", -4.0, -4.0)] {
        let wave = Wiggle::parse(raw).unwrap();
        assert_eq!(wave.text, "a b");
        assert_eq!(wave.offset(0, 0, 4.0).0, x);
        assert_eq!(wave.offset(0, 300, 4.0).1, y);
        assert_eq!(wave.offset(1, 24, 4.0), (0.0, 0.0));
        assert_eq!(wave.offset(1, 25, 4.0).0, x);
        assert_eq!(wave.offset(1, 925, 4.0).1, -y);
        assert_eq!(wave.offset(48, 1200, 4.0).0, x);
    }
}

#[test]
fn wiggly_text_only_replaces_the_matching_row_in_the_same_frame() {
    let key = "plugins.WigglyText.enabled";
    let previous = settings_model::value(key);
    settings_model::set(key, false);
    surface_refs::draw(1, false, false, || {
        remember(1, || panic!("read a disabled message"));
    });
    settings_model::set(key, true);
    surface_refs::draw(1, false, false, || {
        remember(2, || Some("^~test~^".into()));
        remember(3, || Some("<~next~>".into()));
        assert!(surface_refs::take_wiggle(1).is_none());
        assert_eq!(surface_refs::take_wiggle(2).unwrap().text, "test");
        assert!(surface_refs::take_wiggle(2).is_none());
    });
    surface_refs::draw(1, false, false, || assert!(surface_refs::take_wiggle(3).is_none()));
    settings_model::write_quiet(key, previous);
}

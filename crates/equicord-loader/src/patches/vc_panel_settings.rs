use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{caller_functions, functions_referencing};
use crate::api::{settings_model, state};
use crate::components::gpui::{Div, Gpui};
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::image::{Callees, Image};
use crate::utils::ops::Op;

fn locate(image: &Image) -> Result<usize, String> {
    let output = functions_referencing(image, b"output volume");
    let sliders = functions_referencing(image, b"voice_output_volume_setting");
    let mut targets = Vec::new();
    for target in functions_referencing(image, b"voice_input_volume_setting")
        .intersection(&functions_referencing(image, b"microphone setting"))
        .copied()
    {
        let Some((_, end)) = image.function_bounds(target) else {
            continue;
        };
        let mut loads = [false; 2];
        let mut tables = Vec::new();
        let mut microphone = None;
        let mut speakers = None;
        flow::walk::<()>(image, target, end, |ins, state| {
            match ins.op {
                Op::Load { mem, size, .. } => {
                    let address = state.address(mem, 0);
                    loads[0] |= size == 4
                        && matches!(
                            address,
                            Value::Argument(1)
                                | Value::Offset {
                                    from: Holder::Argument(1),
                                    offset: 0
                                }
                        );
                    loads[1] |= size == 1
                        && matches!(
                            address,
                            Value::Offset {
                                from: Holder::Argument(1),
                                offset: 8
                            }
                        );
                }
                Op::Address { target: table, .. } => {
                    let branch = |offset| {
                        let delta = image.read_uint(table + offset, 4)? as i32;
                        table
                            .checked_add_signed(delta as isize)
                            .filter(|at| (ins.at..end).contains(at))
                    };
                    if let (Some(input), Some(output)) = (branch(0), branch(4))
                        && branch(8) == Some(input)
                        && branch(16) == Some(input)
                    {
                        tables.push((input, output));
                    }
                }
                Op::Call(_) => {
                    if state.argument(0) == Value::Argument(2)
                        && let Value::Address(label) = state.argument(1)
                        && image.read(label, 18) == Some(b"microphone setting")
                    {
                        microphone = Some(ins.at);
                    }
                    if state.argument(5) == Value::Argument(2)
                        && image
                            .branches(ins.at, ins.next(), Callees::CALLS)
                            .iter()
                            .any(|(_, callee)| {
                                output.contains(callee) && !caller_functions(image, *callee).is_disjoint(&sliders)
                            })
                    {
                        speakers = Some(ins.at);
                    }
                }
                _ => {}
            }
            ControlFlow::Continue(())
        });
        if loads == [true, true]
            && let [(input, output)] = tables[..]
            && let (Some(mic), Some(out)) = (microphone, speakers)
            && input < mic
            && mic < output
            && output < out
        {
            targets.push(target);
        }
    }
    let [target] = targets[..] else {
        return Err("voice slider dispatch not unique".into());
    };
    arguments::forwards(image, target, 3).map_err(|e| e.describe("voice sliders"))?;
    Ok(target)
}

static TARGET: AtomicUsize = AtomicUsize::new(0);
static PANEL: Mutex<Panel> = Mutex::new(Panel {
    expanded: None,
    levels: [None; 2],
    drag: None,
});

#[derive(Default)]
struct Panel {
    expanded: Option<bool>,
    levels: [Option<f32>; 2],
    drag: Option<(usize, f32)>,
}

#[repr(C)]
struct Change {
    value: f32,
    previous: f32,
    committed: u8,
    padding: [u8; 3],
}

const INPUT: &str = "vc-panel-input";
const OUTPUT: &str = "vc-panel-output";

impl Panel {
    fn slide(&mut self, arg: &str, fraction: f32) {
        let (index, max) = match arg {
            INPUT => (0, 100.0),
            OUTPUT => (1, 200.0),
            _ => return,
        };
        if fraction.is_finite() {
            self.drag = Some((index, (fraction.clamp(0.0, 1.0) * max).round()));
        }
    }

    fn release(&mut self) -> Option<(u8, Change)> {
        let (index, value) = self.drag.take()?;
        let previous = self.levels[index].replace(value).unwrap_or(value);
        Some((
            index as u8,
            Change {
                value,
                previous,
                committed: 1,
                padding: [0; 3],
            },
        ))
    }
}

pub fn install(image: &Image) -> String {
    match locate(image) {
        Ok(target) => {
            TARGET.store(target, Ordering::Release);
            "VCPanelSettings: volume controls ready".into()
        }
        Err(error) => format!("VCPanelSettings: {error}"),
    }
}

pub fn visible() -> bool {
    if TARGET.load(Ordering::Acquire) == 0
        || !settings_model::get_or("plugins.VCPanelSettings.enabled", false)
        || !state::in_voice()
    {
        if let Ok(mut panel) = PANEL.lock() {
            *panel = Panel::default();
        }
        return false;
    }
    settings_model::get_or("plugins.VCPanelSettings.inputVolume", true)
        || settings_model::get_or("plugins.VCPanelSettings.outputVolume", true)
}

fn slide(arg: &str, fraction: f32, _: *mut c_void) {
    if let Ok(mut panel) = PANEL.lock() {
        panel.slide(arg, fraction);
    }
}

pub fn finish(handler: usize, app: *mut c_void) {
    if handler != slide as *const () as usize || app.is_null() || !visible() {
        return;
    }
    let Some((kind, change)) = PANEL.lock().ok().and_then(|mut panel| panel.release()) else {
        return;
    };
    let target = TARGET.load(Ordering::Acquire);
    // SAFETY: both native slider listeners pass the selector, a borrowed change and the live GPUI app.
    let apply: extern "C-unwind" fn(u8, &Change, *mut c_void) = unsafe { std::mem::transmute(target) };
    apply(kind, &change, app);
}

pub fn render(g: &Gpui) -> Div {
    let mut card = g.card(6.0, 10.0, [0.64, 0.07, 0.15, 1.0], true);
    let Ok(mut panel) = PANEL.lock() else { return card };
    let expanded = *panel
        .expanded
        .get_or_insert_with(|| settings_model::get_or("plugins.VCPanelSettings.uncollapseSettingsByDefault", false));
    let text = [0.0, 0.0, 0.94, 1.0];
    let title = g.text(
        if expanded {
            "▾  Voice Settings"
        } else {
            "▸  Voice Settings"
        },
        14.0,
        600.0,
        text,
    );
    let header = g.style(g.child(g.div(), title), |style| {
        style.put(style.layout.mouse_cursor, 5u8)
    });
    card = g.child(
        card,
        g.attach_left_click(header, "voice-settings", |_, app| {
            if let Ok(mut panel) = PANEL.lock() {
                panel.expanded = Some(!panel.expanded.unwrap_or_default());
            }
            Gpui::notify_current_view(app);
        }),
    );
    if !expanded {
        return card;
    }
    for (index, arg, title, max) in [(1, OUTPUT, "Output", 200.0), (0, INPUT, "Input", 100.0)] {
        let prefix = if index == 0 { "input" } else { "output" };
        if !settings_model::get_or(&format!("plugins.VCPanelSettings.{prefix}Volume"), true) {
            continue;
        }
        let value = panel
            .drag
            .filter(|(i, _)| *i == index)
            .map(|(_, v)| v)
            .or(panel.levels[index]);
        let shown = value.map(|v| format!("{v:.0}%")).unwrap_or_default();
        let header = settings_model::get_or(&format!("plugins.VCPanelSettings.show{title}VolumeHeader"), true);
        if header {
            card = g.child(card, g.text(&format!("{title} volume  {shown}"), 13.0, 500.0, text));
        }
        let marks = [
            (0.0, "0%"),
            (
                max / 2.0,
                if header {
                    if index == 0 { "50%" } else { "100%" }
                } else {
                    title
                },
            ),
            (max, if index == 0 { "100%" } else { "200%" }),
        ];
        card = g.child(card, g.slider(value, &marks, false, &shown, arg, slide));
    }
    card
}

#[test]
fn vc_panel_settings_only_follows_our_voice_channel() {
    let _lock = settings_model::tests::LOCK.lock().unwrap_or_else(|e| e.into_inner());
    state::reset();
    state::ingest("READY", r#"{"user":{"id":"848339671629299742","username":"thororen"}}"#);
    state::ingest("VOICE_STATE_UPDATE", r#"{"user_id":"1","channel_id":"2"}"#);
    assert!(!state::in_voice());
    state::ingest(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"848339671629299742","channel_id":"2"}"#,
    );
    assert!(state::in_voice());
    state::ingest(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"848339671629299742","channel_id":null}"#,
    );
    assert!(!state::in_voice());
    state::reset();
}

#[test]
fn vc_panel_settings_clamps_each_range_and_commits_once_per_drag() {
    let mut panel = Panel::default();
    assert!(panel.release().is_none());
    panel.slide(INPUT, 1.1);
    panel.slide(OUTPUT, f32::NAN);
    let (kind, change) = panel.release().unwrap();
    assert_eq!((kind, change.value, change.committed), (0, 100.0, 1));
    assert!(panel.release().is_none());
    panel.slide(OUTPUT, 0.8);
    assert_eq!(panel.release().unwrap().1.value, 160.0);
    panel.slide(INPUT, -0.4);
    panel.slide(INPUT, 0.25);
    let (kind, change) = panel.release().unwrap();
    assert_eq!((kind, change.previous, change.value), (0, 100.0, 25.0));
    assert_eq!(panel.levels, [Some(25.0), Some(160.0)]);
}

#[test]
fn vc_panel_settings_locates_both_volume_actions() {
    use crate::utils::pins::{Address, Pins};
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let target = locate(&image).unwrap();
    let mut pins = Pins::open(&image, "vc_panel_settings");
    pins.pin("volume", Some(Address(target - image.base)));
}

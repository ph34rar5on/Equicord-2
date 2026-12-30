use std::cell::Cell;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use iced_x86::{Mnemonic, Register};

use super::locate::{functions_referencing, read_u32, x86_body, x86_code, x86_entry, x86_has_immediate};
use crate::components::gpui::{self, Gpui};
use crate::components::plugin_modal::{MUTED, parse_color};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::Op;

pub(crate) struct Sites {
    pub render: (usize, usize),
    pub measure: (usize, usize),
}

pub(crate) fn locate(image: &Image, composer: usize) -> Result<Sites, String> {
    let hosts = functions_referencing(image, b"char-count-host");
    let banners = functions_referencing(image, b"composer-char-count-banner");
    let mut renderers = image
        .branches_of(composer, Callees::CALLS)
        .into_iter()
        .filter(|&(_, target)| {
            let calls = image.callees(target, Callees::CALLS);
            calls.iter().any(|f| hosts.contains(f)) && calls.iter().any(|f| banners.contains(f))
        });
    let render = renderers
        .next()
        .filter(|_| renderers.next().is_none())
        .ok_or("composer counter not unique")?;
    x86_entry(image, render.1, 4)?;
    let result = x86_code(image, render.0, render.0 + 96);
    if !result
        .iter()
        .any(|i| i.mnemonic() == Mnemonic::Movss && i.memory_displacement64() == 24 && i.memory_base() == Register::RCX)
        || !result.iter().any(|i| {
            i.mnemonic() == Mnemonic::Movss
                && i.is_ip_rel_memory_operand()
                && read_u32(image, i.ip_rel_memory_address() as usize) == Some(56.0f32.to_bits())
        })
    {
        return Err("counter element and spacing unavailable".into());
    }
    let mut measurements = Vec::new();
    for (site, target) in image.branches_of(render.1, Callees::CALLS) {
        let Some(((start, end), code)) = x86_body(image, target) else {
            continue;
        };
        if start != target
            || !code
                .iter()
                .any(|i| i.mnemonic() == Mnemonic::Cmp && x86_has_immediate(i, 2001))
        {
            continue;
        }
        let mut limit = false;
        let mut empty = false;
        let _: Option<()> = flow::walk(image, start, end, |ins, state| {
            if let Op::Store { src, mem, size: 8, .. } = ins.op {
                let offset = match state.address(mem, 0) {
                    Value::Argument(0) => 0,
                    Value::Offset {
                        from: Holder::Argument(0),
                        offset,
                    } => offset,
                    _ => return ControlFlow::Continue(()),
                };
                limit |= offset > 0 && state.operand(src) == Value::Argument(3);
                empty |= offset == 0 && state.operand(src) == Value::Constant(2);
            }
            ControlFlow::Continue(())
        });
        if limit
            && empty
            && x86_code(image, site, site + 32)
                .iter()
                .any(|i| i.mnemonic() == Mnemonic::Cmp && x86_has_immediate(i, 2))
        {
            measurements.push((site, x86_entry(image, target, 4)?));
        }
    }
    let [measure] = measurements[..] else {
        return Err("character limit calculation not unique".into());
    };
    Ok(Sites { render, measure })
}

static RENDER: AtomicUsize = AtomicUsize::new(0);
static MEASURE: AtomicUsize = AtomicUsize::new(0);
static MODE: AtomicU8 = AtomicU8::new(0);

pub(crate) fn enabled() -> bool {
    MODE.load(Ordering::Relaxed) != 0
}

#[derive(Clone, Copy)]
struct Count {
    length: usize,
    selected: usize,
    limit: usize,
    effects: bool,
}

thread_local! {
    static CURRENT: Cell<Option<Count>> = const { Cell::new(None) };
}

pub(crate) unsafe fn begin(pane: usize, cx: usize) -> impl Drop {
    struct Restore(Option<Count>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.set(self.0);
        }
    }
    let mode = MODE.load(Ordering::Relaxed);
    let count = if mode != 0
        && gpui::is_ready()
        && let Some((length, selected)) = unsafe { crate::plugin_api::composer::counts(pane, cx) }
        && length != 0
    {
        Some(Count {
            length,
            selected: if gpui::composer_focused() { selected } else { 0 },
            limit: 0,
            effects: mode == 2,
        })
    } else {
        None
    };
    Restore(CURRENT.replace(count))
}

type Build = unsafe extern "C-unwind" fn(*mut usize, usize, usize, usize) -> *mut usize;

unsafe extern "C-unwind" fn measure(out: *mut usize, text: usize, bytes: usize, limit: usize) -> *mut usize {
    if let Some(count) = CURRENT.get()
        && bytes != 0
        && (1..=u32::MAX as usize).contains(&limit)
    {
        CURRENT.set(Some(Count { limit, ..count }));
        // SAFETY: the counter's empty variant only initializes the first word.
        unsafe { out.write(2) };
        return out;
    }
    let original: Build = unsafe { std::mem::transmute(MEASURE.load(Ordering::Acquire)) };
    unsafe { original(out, text, bytes, limit) }
}

fn color(length: usize, limit: usize, effects: bool) -> &'static str {
    if !effects {
        "primary-330"
    } else if length * 100 < limit * 50 {
        "text-muted"
    } else if length * 100 < limit * 75 {
        "yellow-330"
    } else if length * 100 < limit * 90 {
        "orange-330"
    } else {
        "red-360"
    }
}

unsafe extern "C-unwind" fn render(out: *mut usize, pane: usize, data: usize, cx: usize) -> *mut usize {
    let original: Build = unsafe { std::mem::transmute(RENDER.load(Ordering::Acquire)) };
    let result = unsafe { original(out, pane, data, cx) };
    let Some(Count {
        length,
        selected,
        limit,
        effects,
    }) = CURRENT.take()
    else {
        return result;
    };
    if limit == 0 || unsafe { out.read() } != 0 {
        return result;
    }
    let g = Gpui;
    let token = color(length, limit, effects);
    let fallback = match token {
        "primary-330" => "#b5bac1",
        "yellow-330" => "#f0b232",
        "orange-330" => "#f57731",
        "red-360" => "#f23f43",
        _ => "muted",
    };
    let tint = g
        .theme_color(token)
        .unwrap_or_else(|| parse_color(Some(fallback), MUTED));
    let tint = gpui::animate_text_color(Gpui::active_render_view_id(), tint, 0.3);
    let mut row = g.style(g.flex(g.div()), |style| {
        style.put(style.layout.position, 1u8);
        style.px::<1>(style.layout.inset + 8, 11.0);
        style.px::<1>(style.layout.inset + 16, 4.0);
    });
    if selected != 0 {
        let brand = g
            .theme_color("brand-500")
            .unwrap_or_else(|| parse_color(Some("brand"), MUTED));
        row = g.child(row, g.text(&selected.to_string(), 12.0, 400.0, brand));
    }
    let prefix = if selected != 0 { "/" } else { "" };
    row = g.child(row, g.text(&format!("{prefix}{length}/{limit}"), 12.0, 400.0, tint));
    g.into_any(row, out.cast());
    // SAFETY: the composer reads the spacing directly after its 32-byte AnyElement.
    unsafe { out.add(4).cast::<f32>().write(56.0) };
    result
}

pub(crate) fn install(image: &Image, composer: usize) -> Result<(), String> {
    let sites = locate(image, composer)?;
    for ((site, target), detour, original) in [
        (sites.measure, measure as *const () as usize, &MEASURE),
        (sites.render, render as *const () as usize, &RENDER),
    ] {
        replace_direct_call(image, site, target, detour, || {
            original.store(target, Ordering::Release);
            Ok(())
        })?;
    }
    crate::plugins::natives::register("setCharacterCounter", |args| {
        let mode = args[0].as_bool().map_or(0, |effects| 1 + u8::from(effects));
        if MODE.swap(mode, Ordering::Relaxed) != mode {
            gpui::redraw_workspace();
        }
        Ok(true.into())
    });
    Ok(())
}

#[test]
fn character_counter_only_replaces_measurements_in_an_active_composer() {
    unsafe extern "C-unwind" fn phoenix(out: *mut usize, _: usize, _: usize, limit: usize) -> *mut usize {
        unsafe { out.write(limit) };
        out
    }

    let previous = MEASURE.swap(phoenix as *const () as usize, Ordering::AcqRel);
    let mut output = [0usize, 17];
    let ptr = output.as_mut_ptr();
    assert_eq!(unsafe { measure(ptr, 0, 3, 4000) }, ptr);
    assert_eq!(output, [4000, 17]);
    CURRENT.set(Some(Count {
        length: 3,
        selected: 2,
        limit: 0,
        effects: true,
    }));
    unsafe { measure(ptr, 0, 0, 2000) };
    assert_eq!(output, [2000, 17]);
    assert_eq!(unsafe { measure(ptr, 0, 3, 1500) }, ptr);
    assert_eq!(output, [2, 17]);
    assert_eq!(CURRENT.take().unwrap().limit, 1500);
    unsafe { measure(ptr, 0, 3, 2000) };
    assert_eq!(output, [2000, 17]);
    MEASURE.store(previous, Ordering::Release);
}

#[test]
fn character_counter_thresholds() {
    assert_eq!(color(999, 2000, true), "text-muted");
    assert_eq!(color(1000, 2000, true), "yellow-330");
    assert_eq!(color(3000, 4000, true), "orange-330");
    assert_eq!(color(90, 100, true), "red-360");
    assert_eq!(color(101, 100, false), "primary-330");
}

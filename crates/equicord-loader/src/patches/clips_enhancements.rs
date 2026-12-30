use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::Image;
use crate::utils::ops::{Op, Target};

const MENUS: [(&str, &[u32], &[u32]); 3] = [
    (
        "clips-length",
        &[30_000, 60_000, 120_000],
        &[
            180_000, 240_000, 300_000, 360_000, 420_000, 600_000, 900_000, 1_200_000, 1_500_000, 1_800_000,
        ],
    ),
    ("clips-framerate", &[30, 60], &[45, 90, 120, 144, 165, 240]),
    ("clips-resolution", &[480, 720, 1080, 1440, 0], &[240, 360, 2160, 4320]),
];

struct Menu {
    site: usize,
    original: usize,
    count: usize,
    choices: Vec<u32>,
}

static BUILDER: AtomicUsize = AtomicUsize::new(0);
static MENUS_READY: OnceLock<Vec<Menu>> = OnceLock::new();

fn choices(native: &[u32], extra: &[u32]) -> Vec<u32> {
    let mut values = [native, extra].concat();
    values.sort_unstable_by_key(|&value| if value == 0 { u32::MAX } else { value });
    values.dedup();
    values
}

fn locate_menus(image: &Image) -> Result<(usize, Vec<Menu>), String> {
    let owners = functions_referencing(image, b"clips-length");
    let [start] = owners.into_iter().collect::<Vec<_>>()[..] else {
        return Err("clip length settings not unique".into());
    };
    let (_, end) = image.function_bounds(start).ok_or("missing clip settings body")?;
    let mut menus = Vec::new();
    let mut builder = None;
    for (id, required, extra) in MENUS {
        let mut matches = Vec::new();
        flow::walk::<()>(image, start, end, |ins, state| {
            if let Op::Call(Target::Direct(target)) = ins.op
                && let Value::Address(label) = state.argument(1)
                && state.argument(2) == Value::Constant(id.len() as u64)
                && image.read(label, id.len()) == Some(id.as_bytes())
                && let Value::Address(options) = state.argument(5)
                && let Value::Constant(count @ 1..=64) = state.argument(6)
                && matches!(state.argument(8), Value::Address(_))
                && matches!(state.argument(10), Value::Address(_))
            {
                matches.push((ins.at, target, options, count as usize));
            }
            ControlFlow::Continue(())
        });
        let [(site, target, original, count)] = matches[..] else {
            return Err(format!("found {} {id} dropdowns", matches.len()));
        };
        if builder.replace(target).is_some_and(|other| other != target) {
            return Err("clip dropdowns use different builders".into());
        }
        let native = image
            .read(original, count * 4)
            .ok_or("missing clip options")?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&bytes| u32::from_le_bytes(bytes))
            .collect::<Vec<_>>();
        if !required.iter().all(|value| native.contains(value)) {
            return Err(format!("unrecognized {id} values"));
        }
        menus.push(Menu {
            site,
            original,
            count,
            choices: choices(&native, extra),
        });
    }
    let target = x86_entry(image, builder.ok_or("missing clip dropdown")?, 13)?;
    Ok((target, menus))
}

type Dropdown = unsafe extern "C-unwind" fn(
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    u32,
    usize,
    u8,
    usize,
    u32,
    u32,
) -> usize;

unsafe extern "C-unwind" fn dropdown(
    out: usize,
    id: usize,
    len: usize,
    title: usize,
    help: usize,
    options: usize,
    count: usize,
    current: u32,
    label: usize,
    disabled: u8,
    select: usize,
    index: u32,
    generation: u32,
) -> usize {
    let (options, count) = if settings_model::get_or("plugins.ClipsEnhancements.enabled", false)
        && let Some(menus) = MENUS_READY.get()
        && let Some(menu) = menus
            .iter()
            .find(|menu| menu.original == options && menu.count == count)
    {
        (menu.choices.as_ptr() as usize, menu.choices.len())
    } else {
        (options, count)
    };
    // SAFETY: the three calls share a verified Win64 builder. MENUS_READY owns the u32 slices for the process lifetime.
    unsafe {
        let build: Dropdown = std::mem::transmute(BUILDER.load(Ordering::Acquire));
        build(
            out, id, len, title, help, options, count, current, label, disabled, select, index, generation,
        )
    }
}

pub fn install(image: &Image) -> String {
    let (target, menus) = match locate_menus(image) {
        Ok(settings) => settings,
        Err(error) => return format!("ClipsEnhancements: {error}"),
    };
    if BUILDER
        .compare_exchange(0, target, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return "ClipsEnhancements: already installed".into();
    }
    for menu in &menus {
        if let Err(error) = replace_direct_call(image, menu.site, target, dropdown as *const () as usize, || Ok(())) {
            return format!("ClipsEnhancements: {error}");
        }
    }
    let _ = MENUS_READY.set(menus);
    "ClipsEnhancements: extended clip settings ready".into()
}

#[test]
fn adds_sorted_clip_options_once_and_keeps_source_last() {
    assert_eq!(choices(&[60, 30, 90], MENUS[1].2), [30, 45, 60, 90, 120, 144, 165, 240]);
    assert_eq!(
        choices(MENUS[2].1, MENUS[2].2),
        [240, 360, 480, 720, 1080, 1440, 2160, 4320, 0]
    );
    let times = choices(MENUS[0].1, MENUS[0].2);
    assert_eq!(
        times.into_iter().map(|ms| ms / 1000).collect::<Vec<_>>(),
        [30, 60, 120, 180, 240, 300, 360, 420, 600, 900, 1200, 1500, 1800]
    );
}

#[test]
fn clip_dropdown_only_substitutes_known_options_while_enabled() {
    unsafe extern "C-unwind" fn capture(
        out: usize,
        id: usize,
        len: usize,
        title: usize,
        help: usize,
        options: usize,
        count: usize,
        current: u32,
        label: usize,
        disabled: u8,
        select: usize,
        index: u32,
        generation: u32,
    ) -> usize {
        assert_eq!([out, id, len, title, help, label, select], [1, 2, 3, 4, 5, 9, 11]);
        assert_eq!((current, disabled, index, generation), (60, 1, 12, 13));
        if options != 6 {
            // SAFETY: the only other slice is owned by the installed test menu.
            assert_eq!(
                unsafe { std::slice::from_raw_parts(options as *const u32, count) },
                [30, 45, 60]
            );
        }
        count
    }

    let _home = settings_model::tests::Home::new("clip-dropdown");
    BUILDER.store(capture as *const () as usize, Ordering::Release);
    assert!(
        MENUS_READY
            .set(vec![Menu {
                site: 0,
                original: 6,
                count: 2,
                choices: vec![30, 45, 60]
            }])
            .is_ok()
    );
    for (enabled, count, expected) in [(true, 2, 3), (true, 1, 1), (false, 2, 2)] {
        settings_model::set("plugins.ClipsEnhancements.enabled", enabled);
        // SAFETY: capture treats the forwarded arguments as numbers and never dereferences the sentinel.
        let result = unsafe { dropdown(1, 2, 3, 4, 5, 6, count, 60, 9, 1, 11, 12, 13) };
        assert_eq!(result, expected);
    }
}

#[test]
fn locates_clip_settings() {
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let (builder, menus) = locate_menus(&image).unwrap();
    let mut pins = crate::utils::pins::Pins::open(&image, "clips_enhancements");
    pins.address("dropdown", builder);
    pins.addresses("menu", menus.iter().map(|menu| menu.site));
    pins.addresses("options", menus.iter().map(|menu| menu.original));
}

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::locate::x86_entry;
use crate::api::settings_model;
use crate::utils::arguments::{Abi, abi};
use crate::utils::flow::{self, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Callees, Image};

const EXPERIMENT: &[u8] = b"2026-10-video-player-playback-speed";
const STOCK: [f32; 7] = [0.5, 0.75, 1.0, 1.2, 1.5, 2.0, 3.0];
static SPEEDS: [f32; 14] = [
    0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0, 3.25, 3.5,
];
static READERS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static COLLECT: AtomicUsize = AtomicUsize::new(0);
static READY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Call {
    site: usize,
    target: usize,
}

fn locate(image: &Image) -> Result<([Call; 2], Call), String> {
    let mut reads = Vec::new();
    for name in image.find(EXPERIMENT) {
        for field in image.pointer_refs(name) {
            let Some(descriptor) = field.checked_sub(16) else {
                continue;
            };
            let Some(flags) = image.read_uint(descriptor, 8) else {
                continue;
            };
            let Some(ids) = image.read_uint(field + 16, 8) else {
                continue;
            };
            if image.read_uint(field + 8, 8) != Some(EXPERIMENT.len())
                || image.read_uint(descriptor + 8, 8) != Some(2)
                || image.read_uint(field + 24, 8) != Some(2)
                || image.read(flags, 2) != Some(&[0, 1])
                || image.read_uint(ids, 8) != Some(0)
                || image.read_uint(ids + 8, 8) != Some(1)
            {
                continue;
            }
            for reference in image.lea_refs(descriptor) {
                let Some((start, end)) = image.function_bounds(reference) else {
                    continue;
                };
                let calls = image.branches_of(start, Callees::DIRECT_AND_SLOT_CALLS);
                flow::walk::<()>(image, start, end, |ins, state| {
                    if state.argument(1) == Value::Address(descriptor)
                        && matches!(state.argument(2), Value::Stack(_))
                        && state.argument(3) == Value::Constant(0)
                        && let Some(&(site, target)) = calls.iter().find(|&&(at, _)| at == ins.at)
                    {
                        reads.push(Call { site, target });
                    }
                    ControlFlow::Continue(())
                });
            }
        }
    }
    reads.sort_unstable();
    reads.dedup();
    let [first, second] = reads[..] else {
        return Err(format!(
            "expected two video speed experiment reads, found {}",
            reads.len()
        ));
    };
    for read in [first, second] {
        x86_entry(image, read.target, 4)?;
    }

    let abi = abi(image).map_err(|e| e.describe("speed menu"))?;
    let input = usize::from(abi != Abi::Arm64);
    let bytes = STOCK.into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>();
    let mut builders = Vec::new();
    for rates in image.find(&bytes) {
        for reference in image.lea_refs(rates) {
            let Some((start, end)) = image.function_bounds(reference) else {
                continue;
            };
            let calls = image.branches_of(start, Callees::DIRECT_AND_SLOT_CALLS);
            flow::walk::<()>(image, start, end, |ins, state| {
                if let Some(&(site, target)) = calls.iter().find(|&&(at, _)| at == ins.at)
                    && matches!(state.value(flow::output_register(abi)), Value::Stack(_))
                    && let Value::Stack(base) = state.argument(input)
                    && state.pointee(Value::Stack(base)) == Value::Address(rates)
                    && state.pointee(Value::Stack(base + 8)) == Value::Address(rates + bytes.len())
                    && matches!(state.pointee(Value::Stack(base + 16)), Value::Stack(_))
                {
                    builders.push(Call { site, target });
                }
                ControlFlow::Continue(())
            });
        }
    }
    let [builder] = builders[..] else {
        return Err(format!("expected one video speed menu, found {}", builders.len()));
    };
    x86_entry(image, builder.target, 2)?;
    Ok(([first, second], builder))
}

fn enabled() -> bool {
    READY.load(Ordering::Acquire) && settings_model::get("plugins.MediaPlaybackSpeed.enabled")
}

type Reader = extern "C-unwind" fn(usize, usize, usize, usize) -> u8;

extern "C-unwind" fn experiment<const INDEX: usize>(
    view: usize,
    descriptor: usize,
    location: usize,
    tracking: usize,
) -> u8 {
    // SAFETY: Each verified boolean reader is published before redirecting its four-argument call.
    let original: Reader = unsafe { std::mem::transmute(READERS[INDEX].load(Ordering::Acquire)) };
    let result = original(view, descriptor, location, tracking);
    if enabled() { 1 } else { result }
}

#[repr(C)]
struct Rates {
    start: *const f32,
    end: *const f32,
    current: *const f32,
}

#[repr(C)]
struct Items([usize; 3]);

type Collect = extern "C-unwind" fn(&mut Rates) -> Items;

extern "C-unwind" fn collect(rates: &mut Rates) -> Items {
    // SAFETY: The matched call takes an iterator pointer and returns a vector through the hidden output pointer.
    let original: Collect = unsafe { std::mem::transmute(COLLECT.load(Ordering::Acquire)) };
    if !enabled() {
        return original(rates);
    }
    let choices = SPEEDS.as_ptr_range();
    original(&mut Rates {
        start: choices.start,
        end: choices.end,
        current: rates.current,
    })
}

pub fn install(image: &Image) -> String {
    let (reads, builder) = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("MediaPlaybackSpeed: {err}"),
    };
    for (call, slot, replacement) in [
        (reads[0], &READERS[0], experiment::<0> as *const ()),
        (reads[1], &READERS[1], experiment::<1> as *const ()),
        (builder, &COLLECT, collect as *const ()),
    ] {
        if let Err(err) = replace_direct_call(image, call.site, call.target, replacement as usize, || {
            slot.store(call.target, Ordering::Release);
            Ok(())
        }) {
            return format!("MediaPlaybackSpeed: {err}");
        }
    }
    READY.store(true, Ordering::Release);
    "MediaPlaybackSpeed: native video speed menu ready".into()
}

#[test]
fn media_playback_speed_preserves_the_native_selection_and_disabled_menu() {
    use crate::api::settings_model::tests::swap_store;

    extern "C-unwind" fn read(view: usize, descriptor: usize, location: usize, tracking: usize) -> u8 {
        assert_eq!((view, descriptor, location, tracking), (1, 2, 3, 0));
        0
    }

    extern "C-unwind" fn menu(rates: &mut Rates) -> Items {
        Items([rates.start as usize, rates.end as usize, rates.current as usize])
    }

    let _lock = settings_model::tests::LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let key = "plugins.MediaPlaybackSpeed.enabled";
    let mut previous = std::collections::BTreeMap::from([(key.into(), true.into())]);
    swap_store(&mut previous);
    let native = STOCK.as_ptr_range();
    let mut rates = Rates {
        start: native.start,
        end: native.end,
        current: &1.5,
    };
    READERS[0].store(read as *const () as usize, Ordering::Release);
    COLLECT.store(menu as *const () as usize, Ordering::Release);
    assert_eq!(collect(&mut rates).0, menu(&mut rates).0);
    READY.store(true, Ordering::Release);
    assert_eq!(experiment::<0>(1, 2, 3, 0), 1);
    let list = collect(&mut rates);
    assert_eq!(list.0[0], SPEEDS.as_ptr_range().start as usize);
    assert_eq!(list.0[1], SPEEDS.as_ptr_range().end as usize);
    assert_eq!(list.0[2], rates.current as usize);
    for (i, speed) in SPEEDS.iter().enumerate() {
        assert_eq!(*speed, (i + 1) as f32 / 4.0);
    }
    swap_store(&mut std::collections::BTreeMap::from([(key.into(), false.into())]));
    assert_eq!(experiment::<0>(1, 2, 3, 0), 0);
    assert_eq!(collect(&mut rates).0, menu(&mut rates).0);
    READY.store(false, Ordering::Release);
    swap_store(&mut previous);
}

#[test]
fn locates_video_playback_speed() {
    use crate::utils::pins::Pins;
    for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let (reads, builder) = locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
        let mut pins = Pins::open(&image, "media_playback_speed");
        pins.addresses("reads", reads.map(|r| r.site));
        pins.addresses("readers", reads.map(|r| r.target));
        pins.address("menu_site", builder.site);
        pins.address("menu_builder", builder.target);
    }
}

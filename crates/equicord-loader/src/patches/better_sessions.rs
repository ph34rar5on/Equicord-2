use std::cell::Cell;
use std::mem::{MaybeUninit, transmute};
use std::ops::ControlFlow;
use std::panic::catch_unwind;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::functions_referencing;
use crate::api::{SharedString, settings_model};
use crate::components::settings::tabs::equicord::local_time;
use crate::plugin_api::member_list_decorators::rows;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Arm64Jumps, Callees, Image};
use crate::utils::ops::{Cond, Op};

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static DESCRIPTION: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static LAST_USED: Cell<Option<String>> = const { Cell::new(None) };
}

#[repr(C)]
struct LastUsed {
    tag: u32,
    millis: MaybeUninit<u64>,
}

fn locate(image: &Image) -> Result<(usize, usize), String> {
    let rows = functions_referencing(image, b"AUTH_SESSIONS_SESSION_LOG_OUT");
    let times = functions_referencing(image, b"AUTH_SESSIONS_ACTIVE_RECENTLY");
    let sites: Vec<_> = rows
        .into_iter()
        .flat_map(|row| image.branches_of(row, Callees::DIRECT_AND_SLOT_CALLS))
        .filter(|(_, target)| times.contains(target))
        .collect();
    let [(site, format)] = sites[..] else {
        return Err(format!("expected one device time call, found {}", sites.len()));
    };
    arguments::forwards(image, format, if image.arm64 { 2 } else { 3 }).map_err(|err| err.describe("device time"))?;
    let (_, end) = image.function_bounds(format).ok_or("device time bounds missing")?;
    let mut guard = false;
    let mut timestamp = false;
    flow::walk_with_output::<()>(image, format, end, |ins, state| {
        match ins.op {
            Op::Branch(_) => {
                guard = state.test(ins).is_some_and(|test| {
                    !test.and
                        && matches!(
                            (test.lhs, test.cond, test.rhs),
                            (
                                Value::Loaded {
                                    from: Holder::Argument(1),
                                    offset: 0,
                                    size: 4
                                },
                                Cond::NotEqual,
                                Value::Constant(1)
                            ) | (
                                Value::Loaded {
                                    from: Holder::Argument(1),
                                    offset: 0,
                                    size: 8
                                },
                                Cond::Equal,
                                Value::Constant(0)
                            )
                        )
                });
            }
            Op::Load { mem, size: 8, .. } if guard => {
                timestamp |= state.load(mem, 0, 8)
                    == Value::Loaded {
                        from: Holder::Argument(1),
                        offset: 8,
                        size: 8,
                    };
            }
            Op::Call(_) => return ControlFlow::Break(()),
            _ => {}
        }
        ControlFlow::Continue(())
    });
    if !timestamp {
        return Err("device timestamp layout changed".into());
    }
    Ok((site, format))
}

fn locate_description(image: &Image, time: usize) -> Result<(usize, usize), String> {
    let row = image.function_start(time).ok_or("device row missing")?;
    let anchors: Vec<_> = image
        .find(b"device-row")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .filter(|&site| site > time && image.function_start(site) == Some(row))
        .collect();
    let [anchor] = anchors[..] else {
        return Err("device row id changed".into());
    };
    let mut rule = Callees::CALLS;
    rule.arm64.jumps = Arm64Jumps::Skipped;
    let calls = image.branches(time, anchor, rule);
    let [.., (site, text), (_, layout)] = calls[..] else {
        return Err("device description missing".into());
    };
    let children = image.callees(layout, rule);
    if children.iter().filter(|&&target| target == text).count() != 3 {
        return Err("device text builder changed".into());
    }
    arguments::forwards(image, text, 2).map_err(|err| err.describe("device description"))?;
    let (_, end) = image.function_bounds(text).ok_or("device text bounds missing")?;
    let mut head = false;
    let mut tail = false;
    flow::walk::<()>(image, text, end, |ins, state| {
        match ins.op {
            Op::Load { mem, size, .. } => match state.address(mem, 0) {
                Value::Argument(1) if size == 16 => head = true,
                Value::Offset {
                    from: Holder::Argument(1),
                    offset: 16,
                } if size == 8 => tail = true,
                _ => {}
            },
            Op::Call(_) => return ControlFlow::Break(()),
            _ => {}
        }
        ControlFlow::Continue(())
    });
    if !head || !tail {
        return Err(format!("device text layout changed: head={head} tail={tail}"));
    }
    Ok((site, text))
}

extern "C-unwind" fn description(element: usize, text: *const SharedString) -> usize {
    // SAFETY: locate_description checks the two arguments and the SharedString read before the layout takes the element.
    let original: extern "C-unwind" fn(usize, *const SharedString) -> usize =
        unsafe { transmute(DESCRIPTION.load(Ordering::Acquire)) };
    let time = LAST_USED.take();
    let item = original(element, text);
    let Some(time) = time else { return item };
    // SAFETY: the native text builder transfers its owned element to the tooltip builder.
    unsafe { rows::with_tooltip(item, &time) }
}

extern "C-unwind" fn device_time(context: usize, value: *const LastUsed) -> SharedString {
    // SAFETY: the saved call returns a SharedString and borrows the context and optional timestamp.
    let original: extern "C-unwind" fn(usize, *const LastUsed) -> SharedString =
        unsafe { transmute(ORIGINAL.load(Ordering::Acquire)) };
    let label = catch_unwind(|| {
        if !settings_model::get_or("plugins.BetterSessions.enabled", false) {
            return None;
        }
        // SAFETY: the Devices call borrows a LastUsed with the tag and payload verified by locate.
        unsafe { value.as_ref()?.label() }
    });
    let time = label.ok().flatten();
    if DESCRIPTION.load(Ordering::Acquire) == 0 || rows::TOOLTIP.get().is_none() {
        return time
            .as_deref()
            .map(SharedString::owned)
            .unwrap_or_else(|| original(context, value));
    }
    let relative = original(context, value);
    LAST_USED.set(time);
    relative
}

impl LastUsed {
    unsafe fn label(&self) -> Option<String> {
        if self.tag != 1 {
            return None;
        }
        // SAFETY: the present variant initializes the timestamp at offset eight.
        let ms = unsafe { self.millis.assume_init() };
        if !(1_420_070_400_000..4_102_444_800_000).contains(&ms) {
            return None;
        }
        let seconds = ms / 1000;
        let [year, month, day, hour, minute] = local_time(seconds);
        Some(format!(
            "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{:02}",
            seconds % 60
        ))
    }
}

pub fn install(image: &Image) -> String {
    let (site, format) = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("BetterSessions: {err}"),
    };
    let tooltip = locate_description(image, site).and_then(|(at, text)| {
        replace_direct_call(image, at, text, description as *const () as usize, || {
            DESCRIPTION.store(text, Ordering::Release);
            Ok(())
        })
    });
    if tooltip.is_err() {
        DESCRIPTION.store(0, Ordering::Release);
    }
    match replace_direct_call(image, site, format, device_time as *const () as usize, || {
        ORIGINAL.store(format, Ordering::Release);
        Ok(())
    }) {
        Ok(()) => match tooltip {
            Ok(()) => format!("BetterSessions: device time tooltip at {:#x}", site - image.base),
            Err(err) => format!("BetterSessions: inline device time ({err})"),
        },
        Err(err) => format!("BetterSessions: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    #[test]
    fn only_present_epoch_milliseconds_get_a_local_time() {
        let absent = LastUsed {
            tag: 0,
            millis: MaybeUninit::uninit(),
        };
        let elapsed = LastUsed {
            tag: 1,
            millis: MaybeUninit::new(3600000),
        };
        let date = LastUsed {
            tag: 1,
            millis: MaybeUninit::new(1_735_689_645_000),
        };
        // SAFETY: both present variants have initialized payloads.
        unsafe {
            assert!(absent.label().is_none());
            assert!(elapsed.label().is_none());
            let text = date.label().unwrap();
            assert_eq!(text.len(), 19);
            assert!(text.ends_with(":45"));
        }
    }

    #[test]
    fn locates_only_the_devices_call_to_the_shared_formatter() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let (site, format) = locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "better_sessions");
            pins.address("device_time", site);
            pins.address("formatter", format);
            let (description, text) =
                locate_description(&image, site).unwrap_or_else(|err| panic!("{variable}: {err}"));
            pins.address("description", description);
            pins.address("text", text);
        }
    }
}

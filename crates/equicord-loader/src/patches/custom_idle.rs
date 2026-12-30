use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::api::settings_model;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Slots};
use crate::utils::ops::{self, Op};

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

fn locate(image: &Image) -> Result<(usize, usize), String> {
    let presence = image.functions_in_file(b"client/src/ops/presence.rs");
    let mut timers = BTreeSet::new();
    for &(start, end) in &presence {
        let mut fields = Vec::new();
        flow::walk::<()>(image, start, end, |ins, state| {
            if let Op::Store {
                mem,
                src,
                pair,
                size: 8,
            } = ins.op
                && let Some(base) = mem.base
            {
                fields.push((base, mem.accessed(), state.operand(src)));
                if let Some(reg) = pair {
                    fields.push((base, mem.accessed() + 8, state.value(reg)));
                }
            }
            ControlFlow::Continue(())
        });
        if !fields.iter().any(|&(base, at, value)| {
            value == Value::Argument(2)
                && fields.contains(&(base, at + 8, Value::Constant(30_000)))
                && fields.contains(&(base, at + 32, Value::Argument(1)))
        }) {
            continue;
        }
        for (_, table) in flow::addresses(image, start, end) {
            let Some(poll) = image.slot(table + 24, Slots::InCode) else {
                continue;
            };
            let Some(&(from, to)) = presence.iter().find(|&&(at, _)| at == poll) else {
                continue;
            };
            if image.read_uint(table + 16, 8) != Some(8) || image.read_uint(table + 8, 8).is_none_or(|size| size < 40) {
                continue;
            }
            let reads = ops::code(image, from, to)
                .into_iter()
                .filter(|ins| matches!(ins.op, Op::Load { mem, size: 8, .. } if mem.accessed() == 32))
                .count();
            if reads >= 2 {
                timers.insert((start, poll));
            }
        }
    }
    let [(timer, poll)] = timers.into_iter().collect::<Vec<_>>()[..] else {
        return Err("no unique presence timer".into());
    };
    let selects_timeout = image.callers(timer).into_iter().any(|site| {
        let Some((start, _)) = image.function_bounds(site) else {
            return false;
        };
        flow::walk(image, start, site, |ins, state| {
            if let Op::Select { yes, no, .. } = ins.op {
                let values = [state.operand(yes), state.operand(no)];
                if values.contains(&Value::Constant(600_000)) && values.contains(&Value::Constant(10_000)) {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        })
        .is_some()
    });
    if !selects_timeout {
        return Err("presence timeout selection missing".into());
    }
    arguments::forwards(image, timer, 3).map_err(|err| err.describe("presence timer"))?;
    Ok((timer, poll))
}

fn timeout_ms(minutes: f64) -> u64 {
    if minutes == 0.0 {
        return i64::MAX as u64 / 1_000_000;
    }
    if !(0.0..=60.0).contains(&minutes) {
        return 600_000;
    }
    (minutes * 60_000.0).round().max(1.0) as u64
}

extern "C-unwind" fn start_timer(client: usize, timeout: u64, mode: u64) {
    // SAFETY: the presence task constructor takes the client, timeout in milliseconds and mode.
    let original: extern "C-unwind" fn(usize, u64, u64) =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    let minutes = settings_model::value("plugins.CustomIdle.idleTimeout")
        .and_then(|v| v.as_f64())
        .unwrap_or(10.0);
    let duration = if matches!(timeout, 10_000 | 600_000) {
        timeout_ms(minutes)
    } else {
        timeout
    };
    original(client, duration, mode);
}

pub fn install(image: &Image) -> String {
    if !settings_model::get_or("plugins.CustomIdle.enabled", false) {
        return "CustomIdle: off".into();
    }
    let (timer, _) = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("CustomIdle: {err}"),
    };
    // SAFETY: locate checked the constructor's arguments and its captured idle threshold.
    let hook = match unsafe { Hook::install(timer, start_timer as *const () as usize, &ORIGINAL) } {
        Ok(hook) => hook,
        Err(err) => return format!("CustomIdle: {err}"),
    };
    std::mem::forget(hook);
    natives::register("hasNativeIdleTimeout", |_| Ok(serde_json::Value::Bool(true)));
    format!("CustomIdle: presence timer at {:#x}", timer - image.base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::pins::Pins;

    #[test]
    fn locates_the_presence_idle_timer() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let (timer, poll) = locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "custom_idle");
            pins.address("timer", timer);
            pins.address("poll", poll);
        }
    }

    #[test]
    fn idle_timeout_handles_fractional_minutes_and_invalid_settings() {
        assert_eq!(timeout_ms(0.5), 30_000);
        assert_eq!(timeout_ms(60.0), 3_600_000);
        assert!(timeout_ms(0.0) > u32::MAX as u64);
        for minutes in [-1.0, 61.0, f64::NAN] {
            assert_eq!(timeout_ms(minutes), 600_000);
        }
    }
}

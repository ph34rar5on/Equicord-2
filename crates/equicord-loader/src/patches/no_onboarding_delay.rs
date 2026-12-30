use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::OnceLock;

use iced_x86::{Code, Decoder, DecoderOptions};

use super::locate::{caller_functions, functions_referencing};
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::image::Image;
use crate::utils::ops::{Insn, Op};
use crate::utils::{arguments, arm64, sys};

const ENABLED: &str = "plugins.NoOnboardingDelay.enabled";
const FLOW: &[u8] = b"discord-desktop-onboarding-view/src/onboarding_flow.rs";
static TIMER: OnceLock<Timer> = OnceLock::new();

struct Timer {
    address: usize,
    original: Vec<u8>,
    immediate: Vec<u8>,
}

fn locate(image: &Image) -> Result<Timer, &'static str> {
    let covers = functions_referencing(image, b"ONBOARDING_COVER_WELCOME_SUBTITLE");
    let [cover] = covers.into_iter().collect::<Vec<_>>()[..] else {
        return Err("welcome screen not unique");
    };
    let callers = image.callers(cover);
    let first = callers.iter().copied().min().ok_or("welcome screen not called")?;
    let start = image.function_start(first).ok_or("welcome screen caller missing")?;
    if callers.iter().any(|&site| image.function_start(site) != Some(start)) {
        return Err("welcome screen caller not unique");
    }
    let mut fields = BTreeSet::new();
    flow::walk::<()>(image, start, first, |ins, s| {
        if let Op::Load { mem, size: 8, .. } = ins.op
            && mem.base.is_some_and(|reg| s.value(reg) == Value::Argument(0))
            && mem.offset > 0
        {
            fields.insert(mem.offset);
        }
        ControlFlow::Continue(())
    });
    let [field] = fields.into_iter().collect::<Vec<_>>()[..] else {
        return Err("welcome screen state not unique");
    };

    let seconds = if image.arm64 { 1 } else { 2 };
    let reg = flow::argument_registers(arguments::abi(image).map_err(|_| "unknown timer ABI")?)[seconds];
    let mut matches = Vec::new();
    for start in functions_referencing(
        image,
        b"discord_desktop_onboarding_view::onboarding_flow::OnboardingFlowView",
    ) {
        let Some((_, end)) = image.function_bounds(start) else {
            continue;
        };
        let mut load = None;
        let mut timers = Vec::new();
        flow::walk::<()>(image, start, end, |ins, s| {
            if let Op::Call(_) = ins.op
                && let Some(site) = load
                && s.argument(seconds) == Value::Constant(3)
                && s.argument(seconds + 1) == Value::Constant(0)
                && let Value::Address(loc) = s.argument(seconds + 2)
                && image.is_location(loc, FLOW, None)
            {
                timers.push(site);
            }
            if matches!(ins.op, Op::Immediate { dst, value: 3 } if dst == reg) {
                load = Some(*ins);
            } else if (ins.reads | ins.writes) & reg.bit() != 0
                || matches!(ins.op, Op::Call(_) | Op::Branch(_) | Op::Jump(_))
            {
                load = None;
            }
            ControlFlow::Continue(())
        });
        if timers.is_empty() {
            continue;
        }
        for parent in caller_functions(image, start) {
            let Some((_, end)) = image.function_bounds(parent) else {
                continue;
            };
            let mut states = BTreeSet::new();
            flow::walk::<()>(image, parent, end, |ins, s| {
                if let Op::Store { src, mem, size: 8, .. } = ins.op
                    && mem.offset == field
                    && mem.base.is_some_and(|reg| s.value(reg) == Value::Argument(1))
                    && let Value::Constant(state) = s.operand(src)
                {
                    states.insert(state);
                }
                ControlFlow::Continue(())
            });
            if states == BTreeSet::from([1, 5]) {
                matches.extend_from_slice(&timers);
            }
        }
    }
    let [Insn { at, len, .. }] = matches[..] else {
        return Err("welcome timer not unique");
    };
    let bytes = image.read(at, len).ok_or("timer instruction missing")?;
    seconds_patch(at, bytes, image.arm64)
}

fn seconds_patch(at: usize, bytes: &[u8], arm: bool) -> Result<Timer, &'static str> {
    if arm {
        let word = u32::from_le_bytes(bytes.try_into().map_err(|_| "invalid timer instruction")?);
        let zero = word & !(3 << 5);
        if !matches!(arm64::decode(word, at), arm64::Ins::Mov { rd: 1, imm: 3 })
            || !matches!(arm64::decode(zero, at), arm64::Ins::Mov { rd: 1, imm: 0 })
        {
            return Err("unexpected timer immediate");
        }
        return Ok(Timer {
            address: at,
            original: bytes.to_vec(),
            immediate: zero.to_le_bytes().to_vec(),
        });
    }
    let mut decoder = Decoder::with_ip(64, bytes, at as u64, DecoderOptions::NONE);
    let mov = decoder.decode();
    if mov.code() != Code::Mov_r32_imm32 || mov.immediate32() != 3 {
        return Err("unexpected timer immediate");
    }
    Ok(Timer {
        address: at + decoder.get_constant_offsets(&mov).immediate_offset(),
        original: vec![3],
        immediate: vec![0],
    })
}

fn apply(key: &str) {
    if key != ENABLED {
        return;
    }
    let Some(timer) = TIMER.get() else { return };
    let bytes = if settings_model::get_or(ENABLED, false) {
        &timer.immediate
    } else {
        &timer.original
    };
    // SAFETY: the locator verified the seconds load in the mapped welcome timer.
    if !unsafe { sys::write_code(timer.address, bytes) } {
        crate::log("NoOnboardingDelay: could not update the welcome timer");
    }
}

pub fn install(image: &Image) -> String {
    let timer = match locate(image) {
        Ok(timer) => timer,
        Err(error) => return format!("NoOnboardingDelay: {error}"),
    };
    let site = timer.address - image.base;
    if TIMER.set(timer).is_ok() {
        settings_model::on_change(apply);
        if settings_model::get_or(ENABLED, false) {
            apply(ENABLED);
        }
    }
    format!("NoOnboardingDelay: welcome timer at {site:#x}")
}

#[cfg(test)]
#[test]
fn zeroing_welcome_seconds_preserves_the_register_and_can_be_undone() {
    use crate::utils::ops::{self, Reg};
    for (bytes, reg, arm) in [
        (vec![0x41, 0xb8, 3, 0, 0, 0], Reg(8), false),
        (vec![0xba, 3, 0, 0, 0], Reg(2), false),
        (vec![0x61, 0, 0x80, 0x52], Reg(1), true),
    ] {
        let site = seconds_patch(0, &bytes, arm).unwrap();
        let mut patched = bytes.clone();
        let range = site.address..site.address + site.immediate.len();
        patched[range.clone()].copy_from_slice(&site.immediate);
        let decode = if arm { ops::arm64_code } else { ops::x86_code };
        let instructions = decode(&patched, 0);
        assert_eq!(instructions.len(), 1);
        assert_eq!(instructions[0].op, Op::Immediate { dst: reg, value: 0 });
        assert!(seconds_patch(0, &patched, arm).is_err());
        patched[range].copy_from_slice(&site.original);
        assert_eq!(patched, bytes);
    }
}

#[cfg(test)]
#[test]
fn locates_only_the_onboarding_welcome_delay() {
    for var in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(var) else {
            continue;
        };
        let timer = locate(&image).expect(var);
        assert_eq!(
            image.read(timer.address, timer.original.len()),
            Some(timer.original.as_slice())
        );
        assert_eq!(timer.original.len(), timer.immediate.len());
        let mut pins = crate::utils::pins::Pins::open(&image, "no_onboarding_delay");
        pins.address("welcome_seconds", timer.address);
    }
}

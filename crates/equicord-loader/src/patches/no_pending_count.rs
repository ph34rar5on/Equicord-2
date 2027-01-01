use std::ops::ControlFlow;
use std::sync::OnceLock;

use super::locate::{LivePatchTarget, read_u32};
use crate::api::settings_model;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::image::{Bounded, Callees, Image, Slots};
use crate::utils::ops::{Cond, Op, Target};

const ENABLED: &str = "plugins.NoPendingCount.enabled";
const SETTINGS: [&str; 2] = [
    "plugins.NoPendingCount.hideFriendRequestsCount",
    "plugins.NoPendingCount.hideMessageRequestsCount",
];

static SITES: OnceLock<[LivePatchTarget; 2]> = OnceLock::new();

/// Turns the jump over the badge of a zero count at `check` into one that is always taken.
fn always(image: &Image, check: usize) -> Option<LivePatchTarget> {
    let orig_word = read_u32(image, check)?;
    // `0f 84` to `90 e9`, both with the same displacement after them.
    (orig_word & 0xffff == 0x840f).then_some(LivePatchTarget {
        site: check,
        orig_word,
        enabled_word: (orig_word & 0xffff_0000) | 0xe990,
    })
}

/// Makes the function that fills in the row store a count of zero. On Apple silicon the guarded call only adds
/// the count to the row's accessibility label, and the red pill reads the same field without a guard.
fn zero_count(image: &Image, (start, before): (usize, usize), offset: i64) -> Option<LivePatchTarget> {
    let mut stores = Vec::new();
    for (site, builder) in image.branches(start, before, Callees::CALLS) {
        let Some((entry, end)) = image.function_bounds(builder) else {
            continue;
        };
        if entry != builder || !matches!(image.callers_within(builder, 1), Bounded::Within(calls) if calls == [site]) {
            continue;
        }
        flow::walk_with_output::<()>(image, builder, end, |insn, state| {
            if let Op::Store {
                src,
                pair: None,
                mem,
                size: 4,
            } = insn.op
                && state.operand(src) == Value::Argument(0)
                && state.address(mem, 0)
                    == (Value::Offset {
                        from: Holder::Output,
                        offset,
                    })
            {
                stores.push(insn.at);
            }
            ControlFlow::Continue(())
        });
    }
    let [site] = stores[..] else { return None };
    let orig_word = read_u32(image, site)?;
    Some(LivePatchTarget {
        site,
        orig_word,
        // The stored register is the low five bits, and 31 is the zero register.
        enabled_word: orig_word | 31,
    })
}

fn locate(image: &Image, format: usize) -> Option<[LivePatchTarget; 2]> {
    // The row and the badge both return through a hidden pointer, which is argument 0 only on x86-64.
    let count_argument = if image.arm64 { 1 } else { 2 };
    let guard_len = if image.arm64 { 4 } else { 6 };
    let mut sites = Vec::new();
    for label in [b"dm-friends-link".as_slice(), b"dm-message-requests-link"] {
        let references: Vec<_> = image
            .find(label)
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .collect();
        let [load] = references[..] else { return None };
        let start = image.function_start(load)?;
        let mut matches = Vec::new();
        for (site, row) in image.branches(start, load, Callees::CALLS) {
            let Some((entry, end)) = image.function_bounds(row) else {
                continue;
            };
            if entry != row {
                continue;
            }
            let mut guard = None;
            let found = flow::walk(image, row, end, |insn, state| {
                if let Op::Branch(skip) = insn.op
                    && let Some(test) = state.test(insn)
                    && test.cond == Cond::Equal
                    && test.rhs == Value::Constant(0)
                    && test.size == 4
                    && !test.and
                    && skip > insn.at
                    && skip <= end
                    && matches!(
                        test.lhs,
                        Value::Loaded {
                            from: Holder::Argument(0),
                            size: 4,
                            ..
                        }
                    )
                    && insn.len == guard_len
                {
                    guard = Some((insn.at, skip, test.lhs));
                }
                let Some((check, skip, count)) = guard else {
                    return ControlFlow::Continue(());
                };
                if insn.at >= skip || !matches!(insn.op, Op::Call(_)) || state.argument(count_argument) != count {
                    return ControlFlow::Continue(());
                }
                let badge = match insn.op {
                    Op::Call(Target::Direct(target)) => Some(target),
                    Op::Call(Target::Slot(slot)) => image.slot(slot, Slots::InImage),
                    _ => None,
                };
                if let Some(badge) = badge
                    && image
                        .callees(badge, Callees::CALLS)
                        .into_iter()
                        .any(|render| image.callees(render, Callees::CALLS).contains(&format))
                {
                    return ControlFlow::Break((check, count));
                }
                ControlFlow::Continue(())
            });
            if let Some((check, count)) = found
                && let Value::Loaded { offset, .. } = count
                && let Some(target) = if image.arm64 {
                    zero_count(image, (start, site), offset)
                } else {
                    always(image, check)
                }
                && let Bounded::Within(calls) = image.callers_within(row, 1)
                && calls == [site]
            {
                matches.push(target);
            }
        }
        let [target] = matches[..] else { return None };
        sites.push(target);
    }
    let sites: [LivePatchTarget; 2] = sites.try_into().ok()?;
    (sites[0].site != sites[1].site).then_some(sites)
}

fn apply() {
    let Some(sites) = SITES.get() else { return };
    let enabled = settings_model::get_or(ENABLED, false);
    for (target, key) in sites.iter().zip(SETTINGS) {
        let hide = enabled && settings_model::get_or(key, true);
        let word = if hide { target.enabled_word } else { target.orig_word };
        // SAFETY: the other word jumps to the zero-count path always instead of only for zero, or stores zero
        // instead of the count.
        if !unsafe { crate::utils::sys::write_code(target.site, &word.to_le_bytes()) } {
            crate::log(&format!("NoPendingCount: could not update {key}"));
        }
    }
}

pub fn install(image: &Image, format: usize) -> String {
    let Some(sites) = locate(image, format) else {
        return "request badge branches not found".into();
    };
    let _ = SITES.set(sites);
    settings_model::on_change(|key| {
        if key == ENABLED || SETTINGS.contains(&key) {
            // macOS cannot run a page while it is written, so there this waits for the thread that draws the rows.
            if !cfg!(target_os = "macos") || !crate::plugin_api::notifications::run_on_app(|_| apply()) {
                apply();
            }
        }
    });
    if settings_model::get_or(ENABLED, false) {
        apply();
    }
    "request badges ready".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::arm64;
    use crate::utils::pins::Pins;

    #[test]
    fn locates_request_badges() {
        for var in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(var) else {
                continue;
            };
            let format = crate::plugin_api::server_list::badge_text(&image).unwrap();
            let [friends, messages] =
                locate(&image, format).unwrap_or_else(|| panic!("{var}: missing request badge branches"));
            let mut pins = Pins::open(&image, "no_pending_count");
            pins.address("friend_requests", friends.site);
            pins.address("message_requests", messages.site);
            for target in [friends, messages] {
                let site = target.site;
                if image.arm64 {
                    let arm64::Ins::Store {
                        rt,
                        rn,
                        offset,
                        size: 4,
                        mode,
                        simd: false,
                    } = arm64::decode(target.orig_word, site)
                    else {
                        panic!("{var}: {:#x} is not a store", target.orig_word);
                    };
                    assert_ne!(rt, 31);
                    let zeroed = arm64::Ins::Store {
                        rt: 31,
                        rn,
                        offset,
                        size: 4,
                        mode,
                        simd: false,
                    };
                    assert_eq!(arm64::decode(target.enabled_word, site), zeroed);
                    continue;
                }
                use iced_x86::{Code, Decoder, DecoderOptions};
                let mut bytes = image.read(site, 6).unwrap().to_vec();
                let original = Decoder::with_ip(64, &bytes, site as u64, DecoderOptions::NONE).decode();
                assert_eq!(original.code(), Code::Je_rel32_64);
                bytes[..4].copy_from_slice(&target.enabled_word.to_le_bytes());
                let mut patched = Decoder::with_ip(64, &bytes, site as u64, DecoderOptions::NONE);
                assert_eq!(patched.decode().code(), Code::Nopd);
                let jump = patched.decode();
                assert_eq!(jump.code(), Code::Jmp_rel32_64);
                assert_eq!(jump.near_branch_target(), original.near_branch_target());
            }
        }
    }
}

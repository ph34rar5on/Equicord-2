use std::ops::ControlFlow;
use std::sync::OnceLock;

use super::locate::{LivePatchTarget, functions_referencing, read_u32};
use crate::api::settings_model;
use crate::utils::arm64::{self, Ins};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::image::{Bounded, Callees, Image, Slots};
use crate::utils::ops;
use crate::utils::ops::{Cond, Op, Target};

const ENABLED: &str = "plugins.NoPendingCount.enabled";
const SETTINGS: [&str; 2] = [
    "plugins.NoPendingCount.hideFriendRequestsCount",
    "plugins.NoPendingCount.hideMessageRequestsCount",
];

static SITES: OnceLock<Vec<(LivePatchTarget, &str)>> = OnceLock::new();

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

// A badge total adds the friend requests, clamped to 32 bits, to the mentions:
//     bl requests; ..; csel xN, x8, x9, lo; ..; bl mentions; adds w8, wN, w0; csinv ..
// Returns the function that counts the requests and the clamp, patched to give zero.
fn request_total(image: &Image, function: usize) -> Option<(usize, LivePatchTarget)> {
    const SATURATE_WINDOW: usize = 5;
    const UNSIGNED_LOWER: u8 = 3;
    let (start, end) = image.function_bounds(function)?;
    if start != function {
        return None;
    }
    let words: Vec<(u32, Ins)> = image
        .read(start, end - start)?
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .map(|(i, bytes)| {
            let word = u32::from_le_bytes(*bytes);
            (word, arm64::decode(word, start + 4 * i))
        })
        .collect();
    let requests = words.iter().find_map(|(_, ins)| match ins {
        Ins::Bl(target) => Some(*target),
        _ => None,
    })?;
    let mut clamps = words.iter().enumerate().filter_map(|(at, &(word, ins))| {
        let Ins::Csel {
            rd,
            cond: UNSIGNED_LOWER,
            ..
        } = ins
        else {
            return None;
        };
        let rest = words.get(at + 1..)?;
        let call = rest
            .iter()
            .take(SATURATE_WINDOW)
            .position(|(_, ins)| matches!(ins, Ins::Bl(_)))?;
        let kept = rest[..call].iter().all(|&(word, _)| !arm64::writes_gpr(word, rd));
        let (
            _,
            Ins::AddReg {
                rn,
                rm,
                sub: false,
                flags: true,
                ..
            },
        ) = *rest.get(call + 1)?
        else {
            return None;
        };
        (kept && ((rn, rm) == (0, rd) || (rn, rm) == (rd, 0))).then(|| LivePatchTarget {
            site: start + 4 * at,
            orig_word: word,
            // `mov xN, xzr`
            enabled_word: 0xAA1F_03E0 | u32::from(rd),
        })
    });
    let clamp = clamps.next()?;
    clamps.next().is_none().then_some((requests, clamp))
}

// The Dock icon and the Home button. Each has its own total over the same count of friend requests.
fn locate_totals(image: &Image) -> Option<[LivePatchTarget; 2]> {
    let mut dock = Vec::new();
    for observer in functions_referencing(image, b"libdiscord_state::selectors::AppBadgeTotal") {
        for read in image.callees(observer, Callees::CALLS) {
            let Some((start, end)) = image.function_bounds(read) else {
                continue;
            };
            if start != read {
                continue;
            }
            let code = ops::arm64_code(image.read(start, end - start)?, start);
            for pair in code.windows(2) {
                let [Op::Page { dst, page }, Op::Add { src, imm, .. }] = [pair[0].op, pair[1].op] else {
                    continue;
                };
                if src != dst {
                    continue;
                }
                let table = page + imm as usize;
                // Drop, size and alignment, then the two ways to run the selector.
                for run in [3, 4]
                    .into_iter()
                    .filter_map(|i| image.slot(table + 8 * i, Slots::InCode))
                {
                    for select in image.callees(run, Callees::DIRECT) {
                        dock.extend(
                            std::iter::once(select)
                                .chain(image.callees(select, Callees::DIRECT))
                                .filter_map(|function| request_total(image, function)),
                        );
                    }
                }
            }
        }
    }
    let &(requests, dock_total) = dock.first()?;
    if dock.iter().any(|(_, other)| other.site != dock_total.site) {
        return None;
    }
    let Bounded::Within(calls) = image.callers_within(requests, 64) else {
        return None;
    };
    let mut callers: Vec<_> = calls
        .into_iter()
        .filter_map(|call| image.function_start(call))
        .collect();
    callers.sort_unstable();
    callers.dedup();
    let others: Vec<_> = callers
        .into_iter()
        .filter_map(|caller| request_total(image, caller))
        .filter(|(counter, total)| *counter == requests && total.site != dock_total.site)
        .collect();
    let [(_, home_total)] = others[..] else { return None };
    Some([dock_total, home_total])
}

// The Pending tab of the Friends page tests its count for zero in the block that loads the label.
fn locate_tab(image: &Image) -> Option<LivePatchTarget> {
    const BLOCK_WORDS: usize = 40;
    let references: Vec<_> = image
        .find(b"FRIENDS_SECTION_PENDING_WITH_COUNT")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let [label] = references[..] else { return None };
    let start = image.function_start(label)?;
    let mut tested = None;
    for back in 1..=BLOCK_WORDS {
        let site = label.checked_sub(4 * back).filter(|&site| site >= start)?;
        let word = read_u32(image, site)?;
        match arm64::decode(word, site) {
            Ins::Add {
                rd: 31,
                rn,
                imm: 0,
                flags: true,
            } => tested = Some(rn),
            Ins::Load {
                rt,
                size: 4,
                simd: false,
                ..
            } if tested == Some(rt) => {
                return Some(LivePatchTarget {
                    site,
                    orig_word: word,
                    enabled_word: arm64::encode_movz(rt, 0, false)?,
                });
            }
            Ins::Bl(_)
            | Ins::Blr(_)
            | Ins::B(_)
            | Ins::Br(_)
            | Ins::BCond { .. }
            | Ins::Cbz { .. }
            | Ins::Tbz { .. } => {
                return None;
            }
            _ => {}
        }
    }
    None
}

fn write(target: &LivePatchTarget, hide: bool) -> bool {
    let word = if hide { target.enabled_word } else { target.orig_word };
    // SAFETY: the other word jumps to the zero-count path always instead of only for zero, or leaves zero in the
    // register or field that held the count.
    unsafe { crate::utils::sys::write_code(target.site, &word.to_le_bytes()) }
}

fn apply() {
    let Some(sites) = SITES.get() else { return };
    let enabled = settings_model::get_or(ENABLED, false);
    for (target, key) in sites {
        if !write(target, enabled && settings_model::get_or(key, true)) {
            crate::log(&format!("NoPendingCount: could not update {key}"));
        }
    }
}

pub fn install(image: &Image, format: usize) -> String {
    let [friends_key, messages_key] = SETTINGS;
    let mut sites = Vec::new();
    let mut missing = Vec::new();
    match locate(image, format) {
        Some([friends, messages]) => sites.extend([(friends, friends_key), (messages, messages_key)]),
        None => missing.push("request badge branches"),
    }
    if image.arm64 {
        match locate_tab(image) {
            Some(tab) => sites.push((tab, friends_key)),
            None => missing.push("Pending tab count"),
        }
        // Any thread can add up a total, and macOS cannot run a page while it is written. So these are only written
        // here, before Phoenix starts its threads, and a changed setting waits for the next start.
        match locate_totals(image) {
            Some(totals) => {
                if settings_model::get_or(ENABLED, false)
                    && settings_model::get_or(friends_key, true)
                    && !totals.iter().all(|total| write(total, true))
                {
                    crate::log("NoPendingCount: could not update the Dock and Home button counts");
                }
            }
            None => missing.push("Dock and Home button counts"),
        }
    }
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
    if missing.is_empty() {
        "request badges ready".into()
    } else {
        format!("request badges: {} not found", missing.join(", "))
    }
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

    #[test]
    fn locates_tab_and_totals_on_apple_silicon() {
        let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_MACHO") else {
            return;
        };
        if !image.arm64 {
            return;
        }
        let mut pins = Pins::open(&image, "no_pending_count_totals");
        let tab = locate_tab(&image).expect("Pending tab count");
        let arm64::Ins::Load { rt, size: 4, .. } = arm64::decode(tab.orig_word, tab.site) else {
            panic!("{:#x} is not a load", tab.orig_word);
        };
        let zero = arm64::Ins::Mov { rd: rt, imm: 0 };
        assert_eq!(arm64::decode(tab.enabled_word, tab.site), zero);
        pins.address("pending_tab", tab.site);
        let totals = locate_totals(&image).expect("Dock and Home button counts");
        for (name, total) in ["dock", "home"].into_iter().zip(totals) {
            let arm64::Ins::Csel { rd, .. } = arm64::decode(total.orig_word, total.site) else {
                panic!("{:#x} is not a select", total.orig_word);
            };
            let zero = arm64::Ins::MovReg { rd, rm: 31 };
            assert_eq!(arm64::decode(total.enabled_word, total.site), zero);
            pins.address(name, total.site);
        }
    }
}

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::panic::catch_unwind;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use super::locate::{OUTSIDE_DIRECT_AND_SLOT_CALLS, functions_referencing};
use crate::api::settings_model;
use crate::components::gpui;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::{Cond, Op};

static BLOCK_MARGINS_TRAMP: AtomicUsize = AtomicUsize::new(0);
static CODEBLOCK_TAG: AtomicU8 = AtomicU8::new(u8::MAX);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixCodeblockGapTargets {
    pub block_margins: usize,
    pub block_margins_inner: usize,
    pub codeblock_tag: u8,
}

fn calls_inner_with_block(image: &Image, func: usize) -> Option<usize> {
    let (start, end) = image.function_bounds(func)?;
    if !(0x20..=0x200).contains(&(end - start)) {
        return None;
    }
    let call_targets: std::collections::BTreeMap<usize, usize> = image
        .branches(start, end, OUTSIDE_DIRECT_AND_SLOT_CALLS)
        .into_iter()
        .collect();
    let mut inner = None;
    let mut reads_tag = false;
    flow::walk::<()>(image, start, end, |insn, state| {
        match insn.op {
            Op::Call(_) if inner.is_none() => {
                if let Some(&callee) = call_targets.get(&insn.at)
                    && callee != func
                    && state.argument(0) == Value::Argument(0)
                    && state.argument(3) == Value::Constant(0)
                    && image
                        .function_bounds(callee)
                        .is_some_and(|(cs, ce)| (0x80..=0x800).contains(&(ce - cs)))
                {
                    inner = Some(callee);
                }
            }
            Op::Load { mem, size: 1, .. } => {
                if matches!(
                    state.load(mem, 0, 1),
                    Value::Loaded {
                        from: flow::Holder::Argument(0),
                        offset: 0,
                        ..
                    }
                ) {
                    reads_tag = true;
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    reads_tag.then_some(inner).flatten()
}

pub fn locate_fix_codeblock_gap(image: &Image) -> Result<FixCodeblockGapTargets, String> {
    let copy_fns = functions_referencing(image, b"code-copy");
    let block_renderers: BTreeSet<usize> = functions_referencing(image, b"codeblock")
        .into_iter()
        .filter(|func| !copy_fns.contains(func))
        .collect();
    if block_renderers.is_empty() {
        return Err("no codeblock block renderers found".to_owned());
    }

    let mut callers = BTreeSet::new();
    let mut tags = BTreeSet::new();
    let block = Value::Loaded {
        from: Holder::Argument(0),
        offset: 0,
        size: 1,
    };
    for &renderer in &block_renderers {
        let Some((start, end)) = image.function_bounds(renderer) else {
            continue;
        };
        let Some((label, _)) = flow::addresses(image, start, end)
            .into_iter()
            .find(|&(_, addr)| image.read(addr, 9) == Some(b"codeblock"))
        else {
            continue;
        };
        let mut cases = Vec::new();
        let mut last = None;
        let mut floor = start;
        flow::walk::<()>(image, start, label, |insn, state| {
            match insn.op {
                Op::Branch(target) => {
                    if let Some(test) = state.test(insn)
                        && test.lhs == block
                        && !test.and
                        && let Value::Constant(value @ 0..=31) = test.rhs
                    {
                        match test.cond {
                            Cond::Equal => cases.push((target, value as u8)),
                            Cond::Above => last = Some(value as u8),
                            _ => {}
                        }
                    }
                }
                Op::LoadIndexed {
                    base: Some(base),
                    index,
                    shift: 2,
                    offset: 0,
                    size: 4,
                    signed: true,
                    ..
                } if state.value(index) == block
                    && let Value::Address(table) = state.value(base)
                    && let Some(max) = last =>
                {
                    for tag in 0..=max {
                        let Some(offset) = image.read_uint(table + usize::from(tag) * 4, 4) else {
                            cases.clear();
                            break;
                        };
                        cases.push((table.wrapping_add_signed(offset as i32 as isize), tag));
                    }
                }
                Op::Jump(_) => floor = insn.next(),
                _ => {}
            }
            ControlFlow::Continue(())
        });
        let mut matching = cases.iter().filter(|(addr, _)| (floor..=label).contains(addr));
        let Some(&(_, tag)) = matching.next() else { continue };
        if matching.next().is_some() {
            continue;
        }
        tags.insert(tag);
        for site in image.callers(renderer) {
            if let Some(caller) = image.function_start(site)
                && caller != renderer
            {
                callers.insert(caller);
            }
        }
    }
    let [codeblock_tag] = tags.into_iter().collect::<Vec<_>>()[..] else {
        return Err("codeblock tag not unique".to_owned());
    };

    let mut counts: std::collections::BTreeMap<(usize, usize), usize> = std::collections::BTreeMap::new();
    for caller in callers {
        let mut seen = BTreeSet::new();
        for callee in image.callees(caller, OUTSIDE_DIRECT_AND_SLOT_CALLS) {
            if !seen.insert(callee) {
                continue;
            }
            if let Some(inner) = calls_inner_with_block(image, callee) {
                *counts.entry((callee, inner)).or_default() += 1;
            }
        }
    }

    let best = counts.values().copied().max().unwrap_or(0);
    let candidates: Vec<(usize, usize)> = counts
        .into_iter()
        .filter(|&(_, count)| count == best && count >= 2)
        .map(|(pair, _)| pair)
        .collect();

    let [(block_margins, block_margins_inner)] = candidates[..] else {
        return Err(format!(
            "block_margins not unique ({} matches, max count {best})",
            candidates.len()
        ));
    };

    Ok(FixCodeblockGapTargets {
        block_margins,
        block_margins_inner,
        codeblock_tag,
    })
}

extern "C" fn should_zero_bottom(block: *const u8) -> bool {
    if block.is_null() {
        return false;
    }
    // SAFETY: `block` is the `&Block` passed to `block_margins`, whose leading byte is the enum tag.
    let tag = unsafe { *block };
    tag == CODEBLOCK_TAG.load(Ordering::Relaxed)
        && catch_unwind(|| gpui::is_ready() && settings_model::get_or("plugins.FixCodeblockGap.enabled", false))
            .unwrap_or(false)
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[unsafe(naked)]
unsafe extern "C" fn block_margins_entry() {
    // ASM: Win64 preserves rbx; `block_margins` takes (rcx, dl, r8b, r9b) and returns (xmm0, xmm1).
    core::arch::naked_asm!(
        "push rbx",
        "sub rsp, 0x40",
        "mov rbx, rcx",
        "mov rax, [rip + {tramp}]",
        "call rax",
        "movss [rsp + 0x20], xmm0",
        "movss [rsp + 0x24], xmm1",
        "mov rcx, rbx",
        "call {check}",
        "movss xmm0, [rsp + 0x20]",
        "movss xmm1, [rsp + 0x24]",
        "test al, al",
        "jz 2f",
        "xorps xmm1, xmm1",
        "2:",
        "add rsp, 0x40",
        "pop rbx",
        "ret",
        tramp = sym BLOCK_MARGINS_TRAMP,
        check = sym should_zero_bottom,
    );
}

#[cfg(all(not(windows), target_arch = "x86_64"))]
#[unsafe(naked)]
unsafe extern "C" fn block_margins_entry() {
    // ASM: SysV preserves rbx; `block_margins` takes (rdi, sil, dl, cl) and returns (xmm0, xmm1).
    core::arch::naked_asm!(
        "push rbx",
        "sub rsp, 0x10",
        "mov rbx, rdi",
        "mov rax, [rip + {tramp}]",
        "call rax",
        "movss [rsp], xmm0",
        "movss [rsp + 4], xmm1",
        "mov rdi, rbx",
        "call {check}",
        "movss xmm0, [rsp]",
        "movss xmm1, [rsp + 4]",
        "test al, al",
        "jz 2f",
        "xorps xmm1, xmm1",
        "2:",
        "add rsp, 0x10",
        "pop rbx",
        "ret",
        tramp = sym BLOCK_MARGINS_TRAMP,
        check = sym should_zero_bottom,
    );
}

#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn block_margins_entry() {
    // ASM: AAPCS64 preserves x19; `block_margins` takes (x0, w1, w2, w3) and returns (s0, s1).
    core::arch::naked_asm!(
        "stp x29, x30, [sp, #-48]!",
        "mov x29, sp",
        "str x19, [sp, #16]",
        "mov x19, x0",
        crate::utils::arm64::load_trampoline!("{tramp}"),
        "blr x16",
        "stp s0, s1, [sp, #24]",
        "mov x0, x19",
        "bl {check}",
        "ldp s0, s1, [sp, #24]",
        "cbz w0, 2f",
        "fmov s1, wzr",
        "2:",
        "ldr x19, [sp, #16]",
        "ldp x29, x30, [sp], #48",
        "ret",
        tramp = sym BLOCK_MARGINS_TRAMP,
        check = sym should_zero_bottom,
    );
}

pub fn install(image: &Image) -> String {
    let targets = match locate_fix_codeblock_gap(image) {
        Ok(targets) => targets,
        Err(err) => return format!("FixCodeblockGap: {err}"),
    };
    CODEBLOCK_TAG.store(targets.codeblock_tag, Ordering::Relaxed);
    // SAFETY: `targets.block_margins` is Phoenix's `block_margins` function and the naked entry
    // preserves all arguments and both float return registers.
    match unsafe {
        Hook::install(
            targets.block_margins,
            block_margins_entry as *const () as usize,
            &BLOCK_MARGINS_TRAMP,
        )
    } {
        Ok(handle) => {
            std::mem::forget(handle);
            format!(
                "FixCodeblockGap: hooked block_margins at {:#x}",
                targets.block_margins - image.base
            )
        }
        Err(err) => format!("FixCodeblockGap: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_block_margins() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let targets = locate_fix_codeblock_gap(&image).expect(variable);
            assert!(targets.block_margins > image.base, "{variable}: invalid block_margins");
            assert!(
                targets.block_margins_inner > image.base,
                "{variable}: invalid block_margins_inner"
            );
            assert_eq!(targets.codeblock_tag, 4);
        }
    }
}

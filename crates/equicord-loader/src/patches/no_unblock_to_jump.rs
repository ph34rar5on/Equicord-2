use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::panic::catch_unwind;
use std::sync::atomic::AtomicUsize;

use super::locate::{caller_functions, functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::components::gpui;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

const MAX_GUARDS: usize = 16;

// `Option<JumpBlockPrompt>` uses `i64::MIN` as its `None` niche value.
static ALLOWED_PROMPT: i64 = i64::MIN;

static GUARD_TRAMPS: [AtomicUsize; MAX_GUARDS] = [
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
];

fn reads_prompt_header(image: &Image, func: usize) -> bool {
    let Some((start, end)) = image.function_bounds(func) else {
        return false;
    };
    if !(0x80..=0x700).contains(&(end - start)) {
        return false;
    }
    let prefix_end = (start + 0x90).min(end);
    let mut loaded_prompt = false;
    let mut tested_prompt = false;
    flow::walk(image, start, prefix_end, |insn, state| {
        if let Op::Load { mem, size: 8, .. } = insn.op
            && matches!(
                state.load(mem, 0, 8),
                Value::Loaded {
                    from: Holder::Argument(1),
                    offset: 0,
                    size: 8
                }
            )
        {
            loaded_prompt = true;
        }
        if loaded_prompt && matches!(insn.op, Op::Jump { .. }) {
            tested_prompt = true;
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    loaded_prompt && tested_prompt
}

pub fn locate_no_unblock_to_jump(image: &Image) -> Result<Vec<usize>, String> {
    let unignore = functions_referencing(image, b"UNIGNORE_TO_JUMP_TITLE");
    let unblock = functions_referencing(image, b"UNBLOCK_TO_JUMP_TITLE");
    let copy_fns: Vec<usize> = unignore.intersection(&unblock).copied().collect();
    let [copy_fn] = copy_fns[..] else {
        return Err(format!(
            "jump_block_prompt_copy not unique ({} matches)",
            copy_fns.len()
        ));
    };

    let modal_callers: BTreeSet<usize> = image
        .callers(copy_fn)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .filter(|&caller| caller != copy_fn)
        .collect();
    let modal_vec: Vec<usize> = modal_callers.into_iter().collect();
    let [modal_fn] = modal_vec[..] else {
        return Err(format!(
            "open_unblock_to_jump_modal not unique ({} matches)",
            modal_vec.len()
        ));
    };

    let mut visited = BTreeSet::new();
    visited.insert(copy_fn);
    visited.insert(modal_fn);
    let mut frontier = vec![modal_fn];
    let mut guards = BTreeSet::new();

    for _depth in 0..5 {
        let mut next = Vec::new();
        for func in frontier {
            for caller in caller_functions(image, func) {
                if !visited.insert(caller) {
                    continue;
                }
                if reads_prompt_header(image, caller) {
                    guards.insert(caller);
                } else {
                    next.push(caller);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }

    if guards.is_empty() {
        return Err("no guard_jump_to_message monomorphizations found".to_owned());
    }
    if guards.len() > MAX_GUARDS {
        return Err(format!(
            "too many guard_jump_to_message monomorphizations ({} > {MAX_GUARDS})",
            guards.len()
        ));
    }

    let mut verified = Vec::with_capacity(guards.len());
    for guard in guards {
        verified.push(x86_entry(image, guard, 4)?);
    }
    Ok(verified)
}

extern "C" fn select_prompt(prompt: *const i64) -> *const i64 {
    let enabled = catch_unwind(|| gpui::is_ready() && settings_model::get_or("plugins.NoUnblockToJump.enabled", false))
        .unwrap_or(false);
    if enabled {
        std::ptr::addr_of!(ALLOWED_PROMPT)
    } else {
        prompt
    }
}

macro_rules! guard_entry {
    ($name:ident, $index:expr) => {
        #[cfg(all(windows, target_arch = "x86_64"))]
        #[unsafe(naked)]
        unsafe extern "C" fn $name() {
            // ASM: Win64 preserves integer arg regs (rcx, rdx, r8, r9) and stack args, replacing rdx (prompt) via select_prompt.
            core::arch::naked_asm!(
                "push rcx",
                "push rdx",
                "push r8",
                "push r9",
                "sub rsp, 0x28",
                "mov rcx, rdx",
                "call {select}",
                "add rsp, 0x28",
                "pop r9",
                "pop r8",
                "pop rdx",
                "pop rcx",
                "mov rdx, rax",
                "lea rax, [rip + {tramps}]",
                "jmp qword ptr [rax + {offset}]",
                select = sym select_prompt,
                tramps = sym GUARD_TRAMPS,
                offset = const ($index * std::mem::size_of::<AtomicUsize>()),
            );
        }

        #[cfg(all(not(windows), target_arch = "x86_64"))]
        #[unsafe(naked)]
        unsafe extern "C" fn $name() {
            // ASM: SysV x86-64 preserves integer arg regs (rdi..r9) and stack args, replacing rsi (prompt) via select_prompt.
            core::arch::naked_asm!(
                "push rdi",
                "push rsi",
                "push rdx",
                "push rcx",
                "push r8",
                "push r9",
                "sub rsp, 8",
                "mov rdi, rsi",
                "call {select}",
                "add rsp, 8",
                "pop r9",
                "pop r8",
                "pop rcx",
                "pop rdx",
                "pop rsi",
                "pop rdi",
                "mov rsi, rax",
                "lea rax, [rip + {tramps}]",
                "jmp qword ptr [rax + {offset}]",
                select = sym select_prompt,
                tramps = sym GUARD_TRAMPS,
                offset = const ($index * std::mem::size_of::<AtomicUsize>()),
            );
        }

        #[cfg(target_arch = "aarch64")]
        #[unsafe(naked)]
        unsafe extern "C" fn $name() {
            // ASM: AAPCS64 preserves x0..x8 and lr and stack args, replacing x1 (prompt) via select_prompt.
            core::arch::naked_asm!(
                "stp x0, x1, [sp, #-0x60]!",
                "stp x2, x3, [sp, #0x10]",
                "stp x4, x5, [sp, #0x20]",
                "stp x6, x7, [sp, #0x30]",
                "stp x8, x30, [sp, #0x40]",
                "mov x0, x1",
                "bl {select}",
                "mov x9, x0",
                "ldp x8, x30, [sp, #0x40]",
                "ldp x6, x7, [sp, #0x30]",
                "ldp x4, x5, [sp, #0x20]",
                "ldp x2, x3, [sp, #0x10]",
                "ldp x0, x1, [sp], #0x60",
                "mov x1, x9",
                crate::utils::arm64::page_access!("adrp x16, ", "add x16, x16, ", "{tramps}", ""),
                "ldr x16, [x16, #{offset}]",
                "br x16",
                select = sym select_prompt,
                tramps = sym GUARD_TRAMPS,
                offset = const ($index * std::mem::size_of::<AtomicUsize>()),
            );
        }
    };
}

guard_entry!(guard_entry_0, 0);
guard_entry!(guard_entry_1, 1);
guard_entry!(guard_entry_2, 2);
guard_entry!(guard_entry_3, 3);
guard_entry!(guard_entry_4, 4);
guard_entry!(guard_entry_5, 5);
guard_entry!(guard_entry_6, 6);
guard_entry!(guard_entry_7, 7);
guard_entry!(guard_entry_8, 8);
guard_entry!(guard_entry_9, 9);
guard_entry!(guard_entry_10, 10);
guard_entry!(guard_entry_11, 11);
guard_entry!(guard_entry_12, 12);
guard_entry!(guard_entry_13, 13);
guard_entry!(guard_entry_14, 14);
guard_entry!(guard_entry_15, 15);

const GUARD_ENTRIES: [unsafe extern "C" fn(); MAX_GUARDS] = [
    guard_entry_0,
    guard_entry_1,
    guard_entry_2,
    guard_entry_3,
    guard_entry_4,
    guard_entry_5,
    guard_entry_6,
    guard_entry_7,
    guard_entry_8,
    guard_entry_9,
    guard_entry_10,
    guard_entry_11,
    guard_entry_12,
    guard_entry_13,
    guard_entry_14,
    guard_entry_15,
];

pub fn install(image: &Image) -> String {
    let guards = match locate_no_unblock_to_jump(image) {
        Ok(guards) => guards,
        Err(err) => return format!("NoUnblockToJump: {err}"),
    };
    let mut hooked = 0usize;
    for (slot, target) in guards.into_iter().enumerate() {
        let detour = GUARD_ENTRIES[slot] as *const () as usize;
        // SAFETY: `target` is a located `guard_jump_to_message` entry and the naked wrapper preserves its ABI.
        match unsafe { Hook::install(target, detour, &GUARD_TRAMPS[slot]) } {
            Ok(handle) => {
                std::mem::forget(handle);
                hooked += 1;
            }
            Err(err) => return format!("NoUnblockToJump: hook {slot} failed: {err}"),
        }
    }
    format!("NoUnblockToJump: hooked {hooked} jump guards")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_jump_guards() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let guards = locate_no_unblock_to_jump(&image).expect(variable);
            assert!(!guards.is_empty(), "{variable}: expected at least one jump guard");
            assert!(
                guards.iter().all(|&g| g > image.base),
                "{variable}: invalid guard address"
            );
        }
    }
}

use std::ops::ControlFlow;

use iced_x86::{Decoder, DecoderOptions, Mnemonic, OpKind, Register};

use crate::utils::arguments;
use crate::utils::arm64::{self, Addressing, Ins};
use crate::utils::flow::{self, Value};
use crate::utils::image::Image;
use crate::utils::ops::{Op, Target};

// No file I/O, so it is safe to call from the entry point under the loader lock.
pub fn open(image: &Image) -> String {
    access_gate(image)
}

fn access_gate(image: &Image) -> String {
    const ALLOWED: &[u8] = &[0xB0, 0x02, 0xC3]; // mov al,2; ret
    const ALLOWED_ARM64: &[u8] = &[0x40, 0x00, 0x80, 0x52, 0xC0, 0x03, 0x5F, 0xD6]; // mov w0,#2; ret

    let target = match access(image) {
        Ok(target) => target,
        Err(error) => return error,
    };
    // SAFETY: target starts the access function, inside this image's code.
    if unsafe { image.write(target, if image.arm64 { ALLOWED_ARM64 } else { ALLOWED }) } {
        format!("access gate: opened (access fn at {target:#x})")
    } else {
        format!("access gate: found fn at {target:#x} but could not patch it")
    }
}

fn access(image: &Image) -> Result<usize, String> {
    if image.arm64 && image.find(b"desktop_access_gate_blocked").is_empty() {
        return current_access(image);
    }
    let refs: Vec<usize> = image
        .find(b"desktop_access_gate_blocked")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let [lea] = refs.as_slice() else {
        return Err(format!("access gate: blocked string not unique ({} refs)", refs.len()));
    };
    let Some((start, end)) = image.function_bounds(*lea) else {
        return Err(format!("access gate: no function around {lea:#x}"));
    };
    let calls = image.calls_in(start, end);
    let mut found = Vec::new();
    // Builds that inline the wrapper compare the access fn's result in the blocked function itself.
    let wrappers = calls
        .iter()
        .filter_map(|&(_, wrapper)| image.function_bounds(wrapper).filter(|&(from, _)| from == wrapper));
    for (from, to) in std::iter::once((start, end)).chain(wrappers) {
        for (site, target) in image.calls_in(from, to) {
            if !calls.iter().any(|&(_, called)| called == target) {
                continue;
            }
            let compares = if image.arm64 {
                let word = |at: usize| {
                    image.read(at, 4).map_or(Ins::Other, |word| {
                        arm64::decode(u32::from_le_bytes(word.try_into().unwrap()), at)
                    })
                };
                // The outliner can move `and w8, w0, #0xff; cmp w8, #2` into a shared helper.
                let mut at = match word(site + 4) {
                    Ins::Bl(helper) => helper,
                    _ => site + 4,
                };
                let mut register = 0;
                loop {
                    match word(at) {
                        Ins::And { rd, rn, imm: 0xff } if rn == register => register = rd,
                        Ins::Add {
                            rd: 31,
                            rn,
                            imm: -2,
                            flags: true,
                        } if rn == register => break true,
                        // Newer builds test the low bit of the verdict in a helper, 2 still clears it.
                        Ins::Bl(helper) if register == 0 && at > site + 4 => at = helper.wrapping_sub(4),
                        Ins::And { rn: 0, imm: 1, .. } if register == 0 && word(at + 4) == Ins::Ret => break true,
                        _ => break false,
                    }
                    at += 4;
                }
            } else {
                image
                    .read(site, 20)
                    .and_then(|code| {
                        Decoder::with_ip(64, code, site as u64, DecoderOptions::NONE)
                            .into_iter()
                            .nth(1)
                    })
                    .is_some_and(|ins| {
                        ins.mnemonic() == Mnemonic::Cmp
                            && ins.op0_register() == Register::AL
                            && ins.op1_kind() == OpKind::Immediate8
                            && ins.immediate8() == 2
                    })
            };
            if compares {
                found.push(target);
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    let [target] = found.as_slice() else {
        return Err(format!("access gate: access fn not unique ({} matches)", found.len()));
    };
    Ok(*target)
}

fn skips_blocked(instructions: [Ins; 3], blocked: usize, end: usize) -> bool {
    matches!(
        instructions,
        [
            Ins::And { rd, rn: 0, imm: 0xff },
            Ins::Add { rd: 31, rn, imm: -2, flags: true },
            Ins::BCond { cond: 0, target },
        ] if rd == rn && target > blocked && target < end
    )
}

fn exit_without_work(instructions: impl IntoIterator<Item = Ins>) -> bool {
    for instruction in instructions {
        match instruction {
            Ins::Load {
                rt: 19..=30,
                rn: 31,
                mode: Addressing::Offset,
                simd: false,
                size: 8,
                ..
            }
            | Ins::LoadPair {
                rt: 19..=30,
                rt2: 19..=30,
                rn: 31,
                mode: Addressing::Offset,
                simd: false,
                size: 8,
                ..
            } => {}
            Ins::Add {
                rd: 31,
                rn: 31,
                imm,
                flags: false,
            } if imm > 0 => {}
            Ins::Ret => return true,
            _ => return false,
        }
    }
    false
}

fn current_access(image: &Image) -> Result<usize, String> {
    let refs: Vec<_> = image
        .find(b"access gate shown blocked")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let [blocked] = refs[..] else {
        return Err(format!("access gate: blocked event not unique ({} refs)", refs.len()));
    };
    let (start, end) = image
        .function_bounds(blocked)
        .ok_or_else(|| "access gate: blocked event has no function".to_owned())?;
    let word = |at| {
        image.read(at, 4).map_or(Ins::Other, |word| {
            arm64::decode(u32::from_le_bytes([word[0], word[1], word[2], word[3]]), at)
        })
    };
    let calls = image.calls_in(start, end);
    let mut found = Vec::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Call(Target::Direct(target)) = insn.op
            && insn.at + 16 <= blocked
            && state.argument(0) == Value::Argument(0)
            && state.argument(1) == Value::Argument(1)
            && skips_blocked([word(insn.at + 4), word(insn.at + 8), word(insn.at + 12)], blocked, end)
            && let Ins::BCond { target: exit, .. } = word(insn.at + 12)
            && exit_without_work((exit..end.min(exit.saturating_add(0x80))).step_by(4).map(word))
            && calls.iter().filter(|&&(_, called)| called == target).count() >= 2
        {
            found.push(target);
        }
        ControlFlow::Continue(())
    });
    found.sort_unstable();
    found.dedup();
    let [target] = found[..] else {
        return Err(format!(
            "access gate: blocked verdict not unique ({} matches)",
            found.len()
        ));
    };
    arguments::forwards(image, target, 2).map_err(|refusal| refusal.describe("access gate verdict"))?;
    let (_, target_end) = image
        .function_bounds(target)
        .filter(|&(from, to)| from == target && to - from >= 8)
        .ok_or_else(|| "access gate: verdict entry too short".to_owned())?;
    if !crate::utils::ops::code(image, target, target_end)
        .iter()
        .any(|insn| insn.op == Op::Return)
    {
        return Err("access gate: verdict has no return".to_owned());
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use crate::utils::arm64::Ins;
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    fn allowed_branch() -> [Ins; 3] {
        [
            Ins::And {
                rd: 8,
                rn: 0,
                imm: 0xff,
            },
            Ins::Add {
                rd: 31,
                rn: 8,
                imm: -2,
                flags: true,
            },
            Ins::BCond { cond: 0, target: 0x300 },
        ]
    }

    #[test]
    fn verdict_two_must_branch_past_the_blocked_event_inside_its_function() {
        assert!(super::skips_blocked(allowed_branch(), 0x200, 0x400));
        assert!(!super::skips_blocked(allowed_branch(), 0x300, 0x400));
        assert!(!super::skips_blocked(allowed_branch(), 0x200, 0x300));
    }

    #[test]
    fn the_gate_comparison_must_read_the_returned_byte() {
        let mut instructions = allowed_branch();
        instructions[0] = Ins::And {
            rd: 8,
            rn: 1,
            imm: 0xff,
        };
        assert!(!super::skips_blocked(instructions, 0x200, 0x400));
        instructions = allowed_branch();
        instructions[1] = Ins::Add {
            rd: 31,
            rn: 9,
            imm: -2,
            flags: true,
        };
        assert!(!super::skips_blocked(instructions, 0x200, 0x400));
    }

    #[test]
    fn an_inverted_gate_or_a_logging_select_is_not_an_allowed_branch() {
        let mut instructions = allowed_branch();
        instructions[2] = Ins::BCond { cond: 1, target: 0x300 };
        assert!(!super::skips_blocked(instructions, 0x200, 0x400));
        instructions[2] = Ins::Csel {
            rd: 8,
            rn: 9,
            rm: 10,
            cond: 0,
        };
        assert!(!super::skips_blocked(instructions, 0x200, 0x400));
    }

    #[test]
    fn an_allowed_gate_branch_cannot_reach_more_work_before_returning() {
        assert!(super::exit_without_work([
            Ins::Add {
                rd: 31,
                rn: 31,
                imm: 32,
                flags: false,
            },
            Ins::Ret
        ]));
        assert!(!super::exit_without_work([Ins::Bl(0x300), Ins::Ret]));
        assert!(!super::exit_without_work([Ins::B(0x300)]));
        assert!(!super::exit_without_work([Ins::Mov { rd: 0, imm: 2 }, Ins::Ret]));
    }

    #[test]
    fn locates_the_access_fn() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let access = super::access(&image).unwrap_or_else(|refusal| panic!("{variable}: {refusal}"));
            Pins::open(&image, "gate").address("access", access);
        }
    }
}

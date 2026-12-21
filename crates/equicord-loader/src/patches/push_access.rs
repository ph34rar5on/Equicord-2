use std::collections::BTreeSet;
use std::ops::ControlFlow;

use crate::utils::arguments;
use crate::utils::arm64::{self, Addressing, Ins};
use crate::utils::flow::{self, Value};
use crate::utils::image::Image;

const EVALUATOR: &[u8] = b"declarative notification settings save failed no open network capture session";
const GENERAL_ACCESS: &[u8] = b"2026-11-phoenix-app-access";
const DESKTOP_ACCESS: &[u8] = b"2026-12-phoenix-app-access-desktop";
const NAME_FIELD: usize = 2 * size_of::<usize>();

// No file I/O, so it is safe to call from the entry point under the loader lock.
pub fn open(image: &Image) -> String {
    const GRANTED: &[u8] = &[0xB0, 0x02, 0xC3]; // mov al,2; ret
    const GRANTED_ARM64: &[u8] = &[0x40, 0x00, 0x80, 0x52, 0xC0, 0x03, 0x5F, 0xD6]; // mov w0,#2; ret

    let target = match verdict(image) {
        Ok(target) => target,
        Err(error) => return error,
    };
    // SAFETY: target starts the app-access verdict function, inside this image's code.
    if unsafe { image.write(target, if image.arm64 { GRANTED_ARM64 } else { GRANTED }) } {
        format!("push access: granted (verdict fn at {target:#x})")
    } else {
        format!("push access: found fn at {target:#x} but could not patch it")
    }
}

fn verdict(image: &Image) -> Result<usize, String> {
    let texts = image.find(EVALUATOR);
    if image.arm64 && texts.is_empty() {
        return current_verdict(image);
    }
    let [text] = texts[..] else {
        return Err(format!(
            "push access: evaluator anchor not unique ({} matches)",
            texts.len()
        ));
    };
    // The evaluator loads the text through a header in front of it.
    let mut evals: Vec<usize> = [0, 8, 16, 24]
        .into_iter()
        .filter_map(|back| {
            text.checked_sub(back)
                .filter(|&header| image.read(header, back).is_some())
        })
        .flat_map(|header| image.lea_refs(header))
        .filter_map(|lea| image.function_bounds(lea).map(|(start, _)| start))
        .collect();
    evals.sort_unstable();
    evals.dedup();
    // The gate's wrapper returns whether the evaluator's verdict is 1; the sibling returns it unchanged.
    let mut found: Vec<usize> = evals
        .into_iter()
        .flat_map(|eval| {
            image.call_refs(eval).into_iter().filter_map(move |site| {
                let (start, end) = image.function_bounds(site)?;
                flow::walk(image, start, end, |insn, state| match state.test(insn) {
                    Some(test) if test.lhs == Value::Returned(Some(eval)) && test.rhs == Value::Constant(1) => {
                        ControlFlow::Break(start)
                    }
                    _ => ControlFlow::Continue(()),
                })
            })
        })
        .collect();
    found.sort_unstable();
    found.dedup();
    let [target] = found.as_slice() else {
        return Err(format!("push access: verdict fn not unique ({} matches)", found.len()));
    };
    Ok(*target)
}

fn experiment_functions(image: &Image, name: &[u8]) -> Result<BTreeSet<usize>, String> {
    let roots: BTreeSet<_> = image
        .literal_slice_refs(name)
        .into_iter()
        .filter_map(|slot| slot.checked_sub(NAME_FIELD))
        .filter(|&root| image.read(root, NAME_FIELD * 2).is_some())
        .filter(|&root| !image.lea_refs(root).is_empty())
        .collect();
    let [root] = roots.into_iter().collect::<Vec<_>>()[..] else {
        return Err(format!(
            "push access: {} definition is missing or ambiguous",
            String::from_utf8_lossy(name)
        ));
    };
    Ok(image
        .lea_refs(root)
        .into_iter()
        .filter_map(|site| image.function_start(site))
        .collect())
}

fn scalar_wrapper(code: &[(usize, Ins)], evaluator: usize) -> bool {
    let [
        (
            _,
            Ins::Load {
                rt: first,
                rn: 0,
                offset: state,
                size: 8,
                mode: Addressing::Offset,
                simd: false,
            },
        ),
        (
            _,
            Ins::Add {
                rd: 31,
                rn: tested_state,
                imm: -2,
                flags: true,
            },
        ),
        (
            _,
            Ins::BCond {
                cond: 0,
                target: no_state,
            },
        ),
        (
            _,
            Ins::Mov {
                rd: index,
                imm: session,
            },
        ),
        (
            _,
            Ins::LoadIndexed {
                rt: loaded_session,
                rn: 0,
                rm: session_index,
                size: 8,
                simd: false,
            },
        ),
        (
            _,
            Ins::Add {
                rd: 31,
                rn: tested_session,
                imm: 1,
                flags: true,
            },
        ),
        (
            _,
            Ins::BCond {
                cond: 0,
                target: no_session,
            },
        ),
        (
            _,
            Ins::Load {
                rt: flag,
                rn: 0,
                offset: flag_offset,
                size: 1,
                mode: Addressing::Offset,
                simd: false,
            },
        ),
        (
            _,
            Ins::Tbz {
                rt: tested_flag,
                bit: 0,
                nonzero: false,
                target: evaluate,
            },
        ),
        (sentinel, Ins::Mov { rd: 0, imm: 2 }),
        (_, Ins::Ret),
        (
            frame,
            Ins::StorePair {
                rt: 29,
                rt2: 30,
                rn: 31,
                offset: -16,
                size: 8,
                mode: Addressing::PreIndex,
                simd: false,
            },
        ),
        (
            _,
            Ins::Add {
                rd: 29,
                rn: 31,
                imm: 0,
                flags: false,
            },
        ),
        (_, Ins::Bl(callee)),
        (
            _,
            Ins::And {
                rd: byte,
                rn: 0,
                imm: 0xff,
            },
        ),
        (
            _,
            Ins::Add {
                rd: 31,
                rn: compared_byte,
                imm: -1,
                flags: true,
            },
        ),
        (
            _,
            Ins::Csinc {
                rd: 0,
                rn: 31,
                rm: 31,
                cond: 1,
            },
        ),
        (
            _,
            Ins::LoadPair {
                rt: 29,
                rt2: 30,
                rn: 31,
                offset: 16,
                size: 8,
                mode: Addressing::PostIndex,
                simd: false,
            },
        ),
        (_, Ins::Ret),
    ] = code
    else {
        return false;
    };
    // Only x0 is borrowed. Scratch loads precede every use, x8 is never an output pointer,
    // and the sole stores save the private frame before calling the evaluator.
    [first, index, flag, byte].into_iter().all(|reg| (8..=17).contains(reg))
        && first == tested_state
        && index == loaded_session
        && index == session_index
        && index == tested_session
        && flag == tested_flag
        && byte == compared_byte
        && *state > 0
        && *session > 0
        && *flag_offset > 0
        && no_state == sentinel
        && no_session == sentinel
        && evaluate == frame
        && *callee == evaluator
}

fn unique_wrapper(found: BTreeSet<usize>) -> Result<usize, String> {
    let count = found.len();
    let [target] = found.into_iter().collect::<Vec<_>>()[..] else {
        return Err(format!("push access: app-access wrapper not unique ({count} matches)"));
    };
    Ok(target)
}

fn current_verdict(image: &Image) -> Result<usize, String> {
    let general = experiment_functions(image, GENERAL_ACCESS)?;
    let desktop = experiment_functions(image, DESKTOP_ACCESS)?;
    let mut found = BTreeSet::new();
    for evaluator in general.intersection(&desktop) {
        for site in image.call_refs(*evaluator) {
            let Some((start, end)) = image.function_bounds(site) else {
                continue;
            };
            if start % 4 != 0 || (end - start) % 4 != 0 {
                continue;
            }
            let Some(bytes) = image.read(start, end - start) else {
                continue;
            };
            let code: Vec<_> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .map(|(index, word)| {
                    let at = start + index * 4;
                    (at, arm64::decode(u32::from_le_bytes(*word), at))
                })
                .collect();
            if !scalar_wrapper(&code, *evaluator) {
                continue;
            }
            if image.function_start(start) != Some(start) || end - start < 8 || start % 4 != 0 {
                return Err("push access: wrapper entry or replacement bounds changed".to_owned());
            }
            arguments::forwards(image, start, 1).map_err(|refusal| refusal.describe("push access wrapper"))?;
            found.insert(start);
        }
    }
    unique_wrapper(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    fn wrapper() -> (Vec<(usize, Ins)>, usize) {
        // ASM: three x0 state guards, early scalar two, then a private frame around
        // the evaluator call followed by byte masking, comparison with one and CSET EQ.
        let words = [
            0xf95c_3808,
            0xf100_091f,
            0x5400_00e0,
            0x5297_7c08,
            0xf868_6808,
            0xb100_051f,
            0x5400_0060,
            0x3975_1408,
            0x3600_0068,
            0x5280_0040,
            0xd65f_03c0,
            0xa9bf_7bfd,
            0x9100_03fd,
            0x9400_002e,
            0x1200_1c08,
            0x7100_051f,
            0x1a9f_17e0,
            0xa8c1_7bfd,
            0xd65f_03c0,
        ];
        let code: Vec<_> = words
            .into_iter()
            .enumerate()
            .map(|(index, word)| {
                let at = 0x1000 + index * 4;
                (at, arm64::decode(word, at))
            })
            .collect();
        let Ins::Bl(evaluator) = code[13].1 else {
            panic!("fixture has no evaluator call");
        };
        (code, evaluator)
    }

    #[test]
    fn a_guarded_scalar_wrapper_preserves_the_existing_sentinel() {
        let (code, evaluator) = wrapper();
        assert!(scalar_wrapper(&code, evaluator));
        assert!(!scalar_wrapper(&code, evaluator + 4));
    }

    #[test]
    fn the_wrapper_requires_its_early_scalar_two() {
        let (mut code, evaluator) = wrapper();
        code[9].1 = Ins::Mov { rd: 0, imm: 0 };
        assert!(!scalar_wrapper(&code, evaluator));
    }

    #[test]
    fn every_state_guard_must_stay_inside_the_verified_paths() {
        let (code, evaluator) = wrapper();
        for index in [2, 6, 8] {
            let mut foreign = code.clone();
            foreign[index].1 = match foreign[index].1 {
                Ins::BCond { cond, .. } => Ins::BCond { cond, target: 0x2000 },
                Ins::Tbz { rt, bit, nonzero, .. } => Ins::Tbz {
                    rt,
                    bit,
                    nonzero,
                    target: 0x2000,
                },
                _ => panic!("fixture has no state branch"),
            };
            assert!(!scalar_wrapper(&foreign, evaluator));
        }
    }

    #[test]
    fn the_wrapper_masks_only_the_evaluators_returned_byte() {
        let (code, evaluator) = wrapper();
        for instruction in [
            Ins::And {
                rd: 8,
                rn: 1,
                imm: 0xff,
            },
            Ins::And { rd: 8, rn: 0, imm: 1 },
        ] {
            let mut wrong = code.clone();
            wrong[14].1 = instruction;
            assert!(!scalar_wrapper(&wrong, evaluator));
        }
    }

    #[test]
    fn the_wrapper_compares_the_same_byte_with_one() {
        let (code, evaluator) = wrapper();
        for instruction in [
            Ins::Add {
                rd: 31,
                rn: 9,
                imm: -1,
                flags: true,
            },
            Ins::Add {
                rd: 31,
                rn: 8,
                imm: -2,
                flags: true,
            },
        ] {
            let mut wrong = code.clone();
            wrong[15].1 = instruction;
            assert!(!scalar_wrapper(&wrong, evaluator));
        }
    }

    #[test]
    fn the_wrapper_returns_equality_in_the_scalar_result_register() {
        let (code, evaluator) = wrapper();
        for instruction in [
            Ins::Csinc {
                rd: 0,
                rn: 31,
                rm: 31,
                cond: 0,
            },
            Ins::Csinc {
                rd: 1,
                rn: 31,
                rm: 31,
                cond: 1,
            },
        ] {
            let mut wrong = code.clone();
            wrong[16].1 = instruction;
            assert!(!scalar_wrapper(&wrong, evaluator));
        }
    }

    #[test]
    fn a_wrapper_with_more_work_or_missing_return_is_refused() {
        let (code, evaluator) = wrapper();
        let mut extra = code.clone();
        extra.insert(14, (0x2000, Ins::Bl(evaluator)));
        assert!(!scalar_wrapper(&extra, evaluator));
        assert!(!scalar_wrapper(&code[..code.len() - 1], evaluator));
    }

    #[test]
    fn object_or_hidden_output_stores_are_not_scalar_wrappers() {
        let (code, evaluator) = wrapper();
        for base in [0, 8] {
            let mut wrong = code.clone();
            wrong[11].1 = Ins::StorePair {
                rt: 29,
                rt2: 30,
                rn: base,
                offset: -16,
                size: 8,
                mode: Addressing::PreIndex,
                simd: false,
            };
            assert!(!scalar_wrapper(&wrong, evaluator));
        }
    }

    #[test]
    fn guard_scratch_registers_cannot_clobber_the_borrowed_object() {
        let (mut code, evaluator) = wrapper();
        code[0].1 = Ins::Load {
            rt: 0,
            rn: 0,
            offset: 8,
            size: 8,
            mode: Addressing::Offset,
            simd: false,
        };
        code[1].1 = Ins::Add {
            rd: 31,
            rn: 0,
            imm: -2,
            flags: true,
        };
        assert!(!scalar_wrapper(&code, evaluator));
    }

    #[test]
    fn missing_or_ambiguous_wrappers_are_never_chosen() {
        assert_eq!(
            unique_wrapper(BTreeSet::new()),
            Err("push access: app-access wrapper not unique (0 matches)".to_owned())
        );
        assert_eq!(
            unique_wrapper([0x1000, 0x2000].into()),
            Err("push access: app-access wrapper not unique (2 matches)".to_owned())
        );
        assert_eq!(unique_wrapper([0x1000].into()), Ok(0x1000));
    }

    #[test]
    fn missing_arm64_experiment_definitions_fail_closed() {
        let memory = b"2026-11-phoenix-app-access 2026-12-phoenix-app-access-desktop";
        let mut image = Image::new(memory.as_ptr() as usize, memory.len());
        image.arm64 = true;
        assert_eq!(
            verdict(&image),
            Err("push access: 2026-11-phoenix-app-access definition is missing or ambiguous".to_owned())
        );
    }

    #[test]
    fn a_notification_save_error_alone_is_not_an_access_evaluator() {
        let memory = b"declarative notification settings save failed\0no open network capture session";
        let image = crate::utils::image::Image::new(memory.as_ptr() as usize, memory.len());
        assert_eq!(
            super::verdict(&image),
            Err("push access: evaluator anchor not unique (0 matches)".to_owned())
        );
    }

    #[test]
    fn duplicate_evaluator_literals_are_refused_before_following_references() {
        let memory = [super::EVALUATOR, b"\0", super::EVALUATOR].concat();
        let image = crate::utils::image::Image::new(memory.as_ptr() as usize, memory.len());
        assert_eq!(
            super::verdict(&image),
            Err("push access: evaluator anchor not unique (2 matches)".to_owned())
        );
    }

    #[test]
    fn locates_the_verdict_fn() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let verdict = super::verdict(&image).unwrap_or_else(|refusal| panic!("{variable}: {refusal}"));
            Pins::open(&image, "push_access").address("verdict", verdict);
        }
    }
}

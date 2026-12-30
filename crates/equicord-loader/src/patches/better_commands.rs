use std::sync::OnceLock;

use iced_x86::{Code, Decoder, DecoderOptions};

use crate::api::settings_model;
use crate::utils::image::Image;
use crate::utils::ops::{self, Cond, Condition, Mem, Op, Operand};
use crate::utils::sys;

const ENABLED: &str = "plugins.BetterCommands.enabled";
const AUTOFILL: &str = "plugins.BetterCommands.autoFillArguments";
const ATTACHMENT: i64 = 11;
const SKIP_NONE: u8 = 2;
static REQUIRED_CHECK: OnceLock<usize> = OnceLock::new();

fn locate(image: &Image, kind: i64) -> Option<usize> {
    let mut found = None;
    for (start, end) in image.functions_in_file(b"client/src/ops/command_input.rs") {
        let code = ops::code(image, start, end);
        for (i, window) in code.windows(6).enumerate() {
            let [head, done, save, advance, required, skip] = window else {
                continue;
            };
            let Op::Branch(exit) = done.op else { continue };
            let Op::Move {
                dst: option,
                src: cursor,
            } = save.op
            else {
                continue;
            };
            let Some(field) = required.mem else { continue };
            if !matches!(head.op, Op::Compare { lhs: Operand::Reg(reg), .. } if reg == cursor)
                || done.condition != Some(Condition::Flags(Cond::Equal))
                || skip.op != Op::Branch(head.at)
                || skip.condition != Some(Condition::Flags(Cond::Equal))
                || !matches!(advance.op, Op::Add { dst, src, imm } if dst == cursor && src == cursor && imm == kind + 6)
                || field.base != Some(option)
                || field.offset != kind - 2
            {
                continue;
            }
            let attachment = Op::Compare {
                lhs: Operand::Mem(Mem { offset: kind, ..field }),
                rhs: Operand::Imm(ATTACHMENT),
            };
            if !code[i + window.len()..]
                .iter()
                .take_while(|ins| ins.at < exit && ins.writes & option.bit() == 0)
                .any(|ins| ins.op == attachment)
            {
                continue;
            }
            let bytes = image.read(required.at, required.len)?;
            let mut decoder = Decoder::with_ip(64, bytes, required.at as u64, DecoderOptions::NONE);
            let cmp = decoder.decode();
            if cmp.code() != Code::Cmp_rm8_imm8 || cmp.immediate8() != 0 || found.is_some() {
                return None;
            }
            found = Some(required.at + decoder.get_constant_offsets(&cmp).immediate_offset());
        }
    }
    found
}

fn comparison() -> u8 {
    if settings_model::get_or(ENABLED, false) && settings_model::get_or(AUTOFILL, true) {
        SKIP_NONE
    } else {
        0
    }
}

fn apply(key: &str) {
    if !matches!(key, ENABLED | AUTOFILL) {
        return;
    }
    let Some(&site) = REQUIRED_CHECK.get() else { return };
    // SAFETY: the locator verified the byte immediate in the command prefill loop.
    if !unsafe { sys::write_code(site, &[comparison()]) } {
        crate::log("BetterCommands: could not update argument autofill");
    }
}

pub fn install(image: &Image, kind: i64) {
    let Some(site) = locate(image, kind) else {
        crate::log("BetterCommands: command prefill loop not found");
        return;
    };
    if REQUIRED_CHECK.set(site).is_ok() {
        settings_model::on_change(apply);
        if comparison() != 0 {
            apply(ENABLED);
        }
    }
}

#[test]
fn better_commands_skips_optional_arguments_only_when_autofill_is_off() {
    settings_model::remove(AUTOFILL);
    settings_model::set(ENABLED, true);
    assert_ne!(comparison(), 0);
    assert_ne!(comparison(), 1);
    settings_model::set(AUTOFILL, false);
    assert_eq!(comparison(), 0);
    settings_model::set(AUTOFILL, true);
    settings_model::set(ENABLED, false);
    assert_eq!(comparison(), 0);
    settings_model::remove(ENABLED);
    settings_model::remove(AUTOFILL);
}

#[test]
fn better_commands_locates_only_the_prefill_comparison() {
    use crate::plugin_api::commands::picker;

    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let (_, _, execute) = picker::locate_executor(&image).unwrap();
    let (_, kind) = picker::locate_converter(&image, execute).unwrap();
    let site = locate(&image, kind).expect("command argument prefill");
    let (start, end) = image.function_bounds(site).unwrap();
    let cmp = ops::code(&image, start, end)
        .into_iter()
        .find(|ins| ins.next() == site + 1)
        .unwrap();
    let original = image.read(cmp.at, cmp.len).unwrap();
    let mut copy = original.to_vec();
    copy[site - cmp.at] = SKIP_NONE;
    let patched = ops::x86_code(&copy, cmp.at);
    assert_eq!(patched.len(), 1);
    assert_eq!(patched[0].mem, cmp.mem);
    assert!(matches!(
        patched[0].op,
        Op::Compare {
            rhs: Operand::Imm(2),
            ..
        }
    ));
    copy[site - cmp.at] = 0;
    assert_eq!(copy, original);
    let mut pins = crate::utils::pins::Pins::open(&image, "better_commands");
    pins.address("prefill_comparison", site);
}

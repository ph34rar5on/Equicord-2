use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::OnceLock;

use iced_x86::{Mnemonic, Register};

use super::locate::{functions_referencing, x86_code, x86_entry};
use crate::utils::flow::{self, Value};
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Op, Target};

struct Effect {
    new: usize,
    into_any: usize,
}

static EFFECT: OnceLock<Effect> = OnceLock::new();

fn locate(image: &Image) -> Result<Effect, String> {
    let methods = functions_referencing(image, b"mana_gpui::components::render_effects::Effected");
    let slots = methods
        .into_iter()
        .flat_map(|method| image.callers(method))
        .flat_map(|site| image.pointer_refs(image.function_start(site).unwrap_or(site)))
        .collect::<BTreeSet<_>>();
    let mut pairs = BTreeSet::new();
    for &slot in &slots {
        let table = slot - 0x38;
        if !slots.contains(&(table + 0x28))
            || image.read_uint(table + 8, 8) != Some(0x120)
            || image.read_uint(table + 16, 8) != Some(8)
        {
            continue;
        }
        for reference in image.lea_refs(table) {
            let Some((boxed, end)) = image.function_bounds(reference) else {
                continue;
            };
            let size = flow::walk(image, boxed, end, |ins, state| {
                if matches!(ins.op, Op::Call(_))
                    && matches!(state.argument(0), Value::Stack(_))
                    && state.argument(1) == Value::Argument(1)
                {
                    return ControlFlow::Break(state.argument(2));
                }
                ControlFlow::Continue(())
            });
            if size != Some(Value::Constant(0xb8)) {
                continue;
            }
            for site in image.callers(boxed) {
                let Some((start, end)) = image.function_bounds(site) else {
                    continue;
                };
                let mut previous = None;
                let pair = flow::walk(image, start, end, |ins, state| {
                    if ins.at == site {
                        return ControlFlow::Break((previous, state.argument(1)));
                    }
                    if let Op::Call(Target::Direct(target)) = ins.op {
                        previous = Some((target, state.argument(0)));
                    }
                    ControlFlow::Continue(())
                });
                let Some((Some((new, Value::Stack(out))), Value::Stack(child))) = pair else {
                    continue;
                };
                if out != child {
                    continue;
                }
                let Some(&copy) = image.callees(new, Callees::CALLS).first() else {
                    continue;
                };
                let code = x86_code(image, copy, copy + 32);
                let [_, a, b, c, d, ret, ..] = code.as_slice() else {
                    continue;
                };
                if ret.mnemonic() != Mnemonic::Ret
                    || ![a, b, c, d].iter().all(|i| i.mnemonic() == Mnemonic::Movups)
                    || a.memory_base() != Register::RDX
                    || a.memory_displacement64() != 0
                    || b.memory_base() != Register::RDX
                    || b.memory_displacement64() != 16
                    || c.memory_base() != Register::RCX
                    || c.memory_displacement64() != 16
                    || d.memory_base() != Register::RCX
                    || d.memory_displacement64() != 0
                    || b.op0_register() != c.op1_register()
                    || a.op0_register() != d.op1_register()
                {
                    continue;
                }
                let Some((_, end)) = image.function_bounds(new) else {
                    continue;
                };
                let code = x86_code(image, new, end);
                if code.windows(3).any(|ops| {
                    ops[0].mnemonic() == Mnemonic::Movss
                        && ops[0].memory_displacement64() == 0xa4
                        && ops[1].mnemonic() == Mnemonic::Movsd
                        && ops[1].is_ip_rel_memory_operand()
                        && ops[2].mnemonic() == Mnemonic::Movsd
                        && ops[2].memory_displacement64() == 0xa8
                        && ops[0].memory_base() == Register::RSI
                        && ops[2].memory_base() == Register::RSI
                }) {
                    pairs.insert((new, boxed));
                }
            }
        }
    }
    let [(new, into_any)] = pairs.into_iter().collect::<Vec<_>>()[..] else {
        return Err("missing unique Effected builder for message rows".into());
    };
    Ok(Effect {
        new: x86_entry(image, new, 2)?,
        into_any: x86_entry(image, into_any, 2)?,
    })
}

pub fn install(image: &Image) -> String {
    match locate(image) {
        Ok(effect) => {
            let _ = EFFECT.set(effect);
            "ContentWarning: native blur".into()
        }
        Err(err) => format!("ContentWarning: {err}"),
    }
}

pub(crate) fn blur(child: [u64; 4]) -> Option<[u64; 4]> {
    Some(wrap(EFFECT.get()?, child))
}

fn wrap(effect: &Effect, mut child: [u64; 4]) -> [u64; 4] {
    let mut builder = std::mem::MaybeUninit::<[u64; 23]>::uninit();
    let mut out = [0; 4];
    // SAFETY: the host moves the 32-byte child into Effected, then consumes that builder once.
    unsafe {
        type Build = extern "C-unwind" fn(*mut u64, *mut u64) -> *mut u64;
        let new: Build = std::mem::transmute(effect.new);
        let into_any: Build = std::mem::transmute(effect.into_any);
        let ptr = builder.as_mut_ptr().cast::<u64>();
        new(ptr, child.as_mut_ptr());
        ptr.byte_add(0xa4).cast::<f32>().write(5.0);
        into_any(out.as_mut_ptr(), ptr);
    }
    out
}

#[test]
fn wraps_only_the_original_message_with_five_pixels_of_blur() {
    extern "C-unwind" fn new(out: *mut u64, child: *mut u64) -> *mut u64 {
        // SAFETY: wrap supplies a 184-byte builder and a 32-byte child.
        unsafe {
            out.write_bytes(0, 23);
            out.add(14).copy_from_nonoverlapping(child, 4);
        }
        out
    }
    extern "C-unwind" fn into_any(out: *mut u64, builder: *mut u64) -> *mut u64 {
        // SAFETY: new initialized the builder and wrap reserves four output words.
        unsafe {
            let params = std::slice::from_raw_parts(builder.add(18).cast::<f32>(), 10);
            assert_eq!(params, [0., 0., 0., 0., 0., 5., 0., 0., 0., 0.]);
            out.copy_from_nonoverlapping(builder.add(14), 4);
        }
        out
    }
    let effect = Effect {
        new: new as *const () as usize,
        into_any: into_any as *const () as usize,
    };
    let row = [1, 2, 3, 4];
    assert_eq!(wrap(&effect, row), row);
}

#[test]
fn locates_content_warning_effect() {
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let effect = locate(&image).unwrap();
    let mut pins = crate::utils::pins::Pins::open(&image, "content_warning");
    pins.address("new", effect.new);
    pins.address("into_any", effect.into_any);
}

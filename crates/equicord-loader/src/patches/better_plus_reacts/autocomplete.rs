use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::OnceLock;

use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Cond, Op, Operand, Target};
use crate::utils::{arguments, hook};

type Parser = extern "C-unwind" fn(usize, *const u8, usize, usize, usize) -> usize;
const MAX_HISTORY: usize = 50;
static PARSER: OnceLock<Parser> = OnceLock::new();

fn query_calls(image: &Image, entry: usize, first: u8) -> Vec<(usize, usize)> {
    let mut calls = Vec::new();
    if let Some((start, end)) = image.function_bounds(entry) {
        flow::walk::<()>(image, start, end, |ins, state| {
            if let Op::Call(Target::Direct(target)) = ins.op
                && matches!(state.argument(0), Value::Stack(_))
                && (0..3).all(|i| state.argument(i + 1) == Value::Argument(first + i as u8))
            {
                calls.push((ins.at, target));
            }
            ControlFlow::Continue(())
        });
    }
    calls
}

fn locate(image: &Image) -> Option<(usize, usize, usize)> {
    let mut matches = BTreeSet::new();
    let calls = image
        .functions_in_file(b"discord-desktop-chat-editor-view/src/composer_autocomplete_query.rs")
        .into_iter()
        .flat_map(|(root, _)| query_calls(image, root, 3))
        .flat_map(|(_, query)| query_calls(image, query, 1));
    for (site, wrapper) in calls {
        let Some((start, end)) = image.function_bounds(wrapper) else {
            continue;
        };
        let [(call, parser)] = image.branches(start, end, Callees::CALLS)[..] else {
            continue;
        };
        let forwards = flow::walk(image, start, end, |ins, state| {
            if ins.at == call {
                return ControlFlow::Break(
                    (0..4).all(|i| state.argument(i) == Value::Argument(i as u8))
                        && state.argument(4) == Value::Constant(0),
                );
            }
            ControlFlow::Continue(())
        });
        if forwards != Some(true)
            || arguments::forwards(image, wrapper, 4).is_err()
            || arguments::forwards(image, parser, 5).is_err()
        {
            continue;
        }
        let Some((start, end)) = image.function_bounds(parser) else {
            continue;
        };
        let mut cursor = None;
        let mut floor = None;
        let mut bounded = false;
        let mut colon = false;
        let mut range = [false; 2];
        flow::walk::<()>(image, start, end, |ins, state| {
            if let Op::Select {
                dst,
                yes,
                no: Operand::Reg(old),
            } = ins.op
                && let Some(test) = state.test(ins)
                && dst == old
            {
                if test.cond == Cond::AboveOrEqual && test.lhs == Value::Argument(3) && test.rhs == Value::Argument(2) {
                    cursor = Some(dst);
                } else if test.cond == Cond::AboveOrEqual
                    && test.lhs == Value::Argument(4)
                    && matches!(yes, Operand::Reg(reg) if Some(reg) == cursor)
                {
                    floor = Some(dst);
                } else if test.cond == Cond::Above && Some(dst) == floor {
                    bounded = true;
                }
            }
            if bounded
                && let Op::Compare {
                    rhs: Operand::Imm(0x3a),
                    ..
                } = ins.op
            {
                colon = true;
            }
            if colon
                && let Op::Store {
                    src: Operand::Reg(reg),
                    mem,
                    size: 8,
                    ..
                } = ins.op
                && mem.base.is_some_and(|base| state.value(base) == Value::Argument(0))
            {
                range[0] |= Some(reg) == floor && mem.offset == 24;
                range[1] |= Some(reg) == cursor && mem.offset == 32;
            }
            ControlFlow::Continue(())
        });
        if range == [true, true] {
            matches.insert((site, wrapper, parser));
        }
    }
    let [found] = matches.into_iter().collect::<Vec<_>>()[..] else {
        return None;
    };
    Some(found)
}

extern "C-unwind" fn query(out: usize, text: *const u8, len: usize, cursor: usize) -> usize {
    let mut start = 0;
    if !text.is_null()
        && cursor <= len
        && cursor > 1
        && settings_model::get_or("plugins.BetterPlusReacts.enabled", false)
    {
        // SAFETY: the composer borrows the UTF-8 text through the parser call. Only inspect the reaction prefix.
        let prefix = unsafe { std::slice::from_raw_parts(text, cursor.min(MAX_HISTORY + 1)) };
        let count = prefix.iter().take_while(|&&byte| byte == b'+').count();
        if count > 0 && prefix.get(count) == Some(&b':') {
            start = count;
        }
    }
    PARSER.get().expect("installed parser")(out, text, len, cursor, start)
}

pub(super) fn install(image: &Image) -> Result<(), String> {
    let (site, wrapper, parser) = locate(image).ok_or("emoji query parser unavailable")?;
    // SAFETY: the wrapper forwards the output, text and cursor, then passes zero for the minimum start.
    let parser = unsafe { std::mem::transmute::<usize, Parser>(parser) };
    PARSER.set(parser).map_err(|_| "emoji query already installed")?;
    hook::replace_direct_call(image, site, wrapper, query as *const () as usize, || Ok(()))
}

#[test]
fn autocomplete_keeps_the_prefix_outside_the_completion_range() {
    extern "C-unwind" fn start(_: usize, _: *const u8, _: usize, _: usize, floor: usize) -> usize {
        floor
    }
    let _lock = settings_model::tests::LOCK.lock().unwrap_or_else(|e| e.into_inner());
    PARSER.set(start).unwrap();
    let key = "plugins.BetterPlusReacts.enabled";
    let text = b"++:wave";
    settings_model::set(key, false);
    assert_eq!(query(0, text.as_ptr(), text.len(), text.len()), 0);
    settings_model::set(key, true);
    for (input, cursor, expected) in [
        ("++:wave", 7, 2),
        ("+:wave", 6, 1),
        ("+++:wave", 5, 3),
        ("++:wave", 2, 0),
        ("text ++:wave", 12, 0),
        ("++@user", 7, 0),
        (":smile", 6, 0),
        ("++", 2, 0),
        ("++:wave", 8, 0),
    ] {
        assert_eq!(query(0, input.as_ptr(), input.len(), cursor), expected, "{input}");
    }
    settings_model::remove(key);
}

#[test]
fn locates_the_composer_query_start() {
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let (site, wrapper, parser) = locate(&image).expect("composer query");
    let mut pins = crate::utils::pins::Pins::open(&image, "better_plus_autocomplete");
    pins.address("query", site);
    pins.address("wrapper", wrapper);
    pins.address("parser", parser);
}

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

use super::{BASICS, Div, Image, appends_element, locate as gpui_locate, returns_div};
use crate::utils::flow::{self, Value};
use crate::utils::ops::{Op, Reg, Target};

fn moved_div(input: Value, output: Value) -> Option<i64> {
    let (Value::Stack(input), Value::Stack(output)) = (input, output) else {
        return None;
    };
    let aligned = |at: i64| at.rem_euclid(align_of::<Div>() as i64) == 0;
    (aligned(input) && aligned(output) && input.abs_diff(output) >= size_of::<Div>() as u64).then_some(output)
}

pub(crate) fn locate(image: &Image, anchor: usize, end: usize) -> Result<(usize, usize), String> {
    if !image.arm64 {
        return Err("account host call requires ARM64".into());
    }
    let (start, bound) = image
        .function_bounds(anchor)
        .ok_or("account host render bounds unavailable")?;
    if end != bound {
        return Err("account host render bounds disagree".into());
    }
    let resolved = BASICS.get().is_none().then(|| gpui_locate::basics(image)).transpose()?;
    let basics = BASICS.get().or(resolved.as_ref()).ok_or("GPUI builders unavailable")?;
    let mut host = None;
    let mut pending = BTreeMap::<usize, Option<i64>>::new();
    let mut reached = true;
    let mut roots = BTreeSet::new();
    let mut candidates = BTreeSet::new();
    let mut damaged = false;
    flow::walk_with_output::<()>(image, start, end, |insn, state| {
        if insn.at < anchor {
            return ControlFlow::Continue(());
        }
        match (pending.remove(&insn.at), reached) {
            (Some(incoming), true) if incoming != host => host = None,
            (Some(incoming), false) => {
                host = incoming;
                reached = true;
            }
            (None, false) => return ControlFlow::Continue(()),
            _ => {}
        }
        match insn.op {
            Op::Call(Target::Direct(target)) => {
                let input = state.argument(0);
                let output = state.value(Reg(8));
                let literal = matches!(state.argument(1), Value::Address(at)
                    if image.read(at, b"user-panels-host".len()) == Some(b"user-panels-host"));
                let div = (literal || host.is_some_and(|at| input == Value::Stack(at)))
                    && image
                        .function_bounds(target)
                        .is_some_and(|(from, to)| from == target && returns_div(image, from, to));
                if literal && state.argument(2) == Value::Constant(b"user-panels-host".len() as u64) && div {
                    if let Some(at) = moved_div(input, output) {
                        roots.insert(insn.at);
                        host = Some(at);
                    }
                } else if let Some(at) = host {
                    if input == Value::Stack(at) {
                        if !div {
                            host = None;
                            return ControlFlow::Continue(());
                        }
                        let calls = image.function_bounds(target).and_then(|(from, to)| {
                            gpui_locate::direct_calls(image, from, (to - from).min(0x180), true).ok()
                        });
                        let append = calls.as_deref().is_some_and(
                            |calls| matches!(calls, [_, append, ..] if appends_element(image, *append, basics)),
                        );
                        if !append && output == Value::Output {
                            host = None;
                            return ControlFlow::Continue(());
                        }
                        let Some(output) = moved_div(input, output) else {
                            damaged = true;
                            host = None;
                            return ControlFlow::Continue(());
                        };
                        if append {
                            candidates.insert((insn.at, target));
                        }
                        host = Some(output);
                    } else if (1..8).any(|n| state.argument(n) == Value::Stack(at)) {
                        host = None;
                    }
                }
            }
            Op::Call(_) | Op::Return | Op::Trap => host = None,
            Op::Store { mem, size, pair, .. } => {
                if let (Some(host), Value::Stack(at)) = (host, state.address(mem, 0)) {
                    let written = i64::from(size) * if pair.is_some() { 2 } else { 1 };
                    damaged |= at < host + size_of::<Div>() as i64 && host < at + written;
                }
            }
            _ => {}
        }
        if let Op::Branch(target) | Op::Jump(Target::Direct(target)) = insn.op {
            if target > insn.at && target < end {
                pending
                    .entry(target)
                    .and_modify(|incoming| {
                        if *incoming != host {
                            *incoming = None;
                        }
                    })
                    .or_insert(host);
            } else {
                host = None;
            }
        }
        reached = !matches!(insn.op, Op::Return | Op::Trap | Op::Jump(_));
        ControlFlow::Continue(())
    });
    let (site, target) = unique_call(roots.len(), damaged, candidates)?;
    crate::utils::arguments::forwards(image, target, 2).map_err(|err| err.describe("account host append call"))?;
    Ok((site, target))
}

fn unique_call(roots: usize, damaged: bool, candidates: BTreeSet<(usize, usize)>) -> Result<(usize, usize), String> {
    if roots != 1 || damaged {
        return Err("account host Div provenance unavailable".into());
    }
    let [(site, target)] = candidates.into_iter().collect::<Vec<_>>()[..] else {
        return Err("account host append call not unique".into());
    };
    Ok((site, target))
}

#[test]
fn host_calls_require_distinct_aligned_native_div_buffers() {
    assert_eq!(moved_div(Value::Stack(-0x200), Value::Stack(-0x100)), Some(-0x100));
    assert_eq!(moved_div(Value::Stack(-0x200), Value::Stack(-0x200)), None);
    assert_eq!(moved_div(Value::Stack(-0x200), Value::Stack(-0x1f8)), None);
    assert_eq!(moved_div(Value::Stack(-0x200), Value::Stack(-0x101)), None);
    assert_eq!(moved_div(Value::Argument(0), Value::Stack(-0x100)), None);
}

#[test]
fn host_calls_refuse_ambiguous_append_sites() {
    assert_eq!(
        unique_call(1, false, [(1, 10), (2, 10)].into()),
        Err("account host append call not unique".into()),
    );
}

#[test]
fn host_calls_refuse_ambiguous_or_damaged_div_provenance() {
    for (roots, damaged) in [(0, false), (2, false), (1, true)] {
        assert_eq!(
            unique_call(roots, damaged, [(1, 10)].into()),
            Err("account host Div provenance unavailable".into()),
        );
    }
}

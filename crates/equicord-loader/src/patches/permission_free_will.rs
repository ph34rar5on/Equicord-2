use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::ControlFlow;
use std::panic::catch_unwind;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{caller_functions, follow_tail_branches, functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::components::gpui;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::Op;

static LOCKOUT: AtomicUsize = AtomicUsize::new(0);
static ONBOARDING: AtomicUsize = AtomicUsize::new(0);

fn lockout_call(image: &Image) -> Result<(usize, usize), String> {
    let access: BTreeSet<_> = image
        .functions_in_file(b"nav/settings/channel_access.rs")
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let mut frontier = functions_referencing(image, b"SELF_DENY_PERMISSION_TITLE");
    let mut visited = frontier.clone();
    for _ in 0..8 {
        if frontier.is_empty() || !frontier.is_disjoint(&access) {
            break;
        }
        frontier = frontier
            .into_iter()
            .flat_map(|f| caller_functions(image, f))
            .filter(|f| visited.insert(*f))
            .collect();
    }
    let mut editors = frontier.intersection(&access);
    let (Some(&start), None) = (editors.next(), editors.next()) else {
        return Err("channel permission editor not unique".into());
    };
    let (_, end) = image
        .function_bounds(start)
        .ok_or("channel permission editor bounds missing")?;
    let calls: HashMap<_, _> = image.branches(start, end, Callees::CALLS).into_iter().collect();
    let mut found = Vec::new();
    flow::walk::<()>(image, start, end, |ins, state| {
        if let Op::Call(_) = ins.op
            && matches!(
                state.argument(0),
                Value::Offset {
                    from: Holder::Loaded { .. },
                    offset: 16
                }
            )
            && matches!(
                state.argument(1),
                Value::Loaded {
                    from: Holder::Argument(0),
                    size: 8,
                    ..
                }
            )
            && matches!(state.argument(2), Value::Stack(_))
            && let Some(&target) = calls.get(&ins.at)
            && image.callers(target).len() == 1
        {
            found.push((ins.at, target));
        }
        ControlFlow::Continue(())
    });
    let [(site, target)] = found[..] else {
        return Err(format!("expected one self-deny check, found {}", found.len()));
    };
    x86_entry(image, target, 3)?;
    Ok((site, target))
}

fn onboarding_call(image: &Image) -> Result<(usize, usize), String> {
    let mut found = BTreeSet::new();
    for (start, end) in image.functions_in_file(b"ops/onboarding.rs") {
        let calls: HashMap<_, _> = image.branches(start, end, Callees::CALLS).into_iter().collect();
        flow::walk::<()>(image, start, end, |ins, state| {
            if let Op::Call(_) = ins.op
                && matches!(
                    state.argument(0),
                    Value::Offset {
                        from: Holder::Loaded { .. },
                        offset: 16
                    }
                )
                && let Value::Loaded {
                    from: Holder::Argument(0),
                    offset,
                    size: 8,
                } = state.argument(1)
                && (2..=3).all(|n| {
                    state.argument(n)
                        == Value::Loaded {
                            from: Holder::Argument(0),
                            offset: offset + 8 * (n as i64 - 1),
                            size: 8,
                        }
                })
                && let Some(&target) = calls.get(&ins.at)
            {
                let body = if image.arm64 {
                    follow_tail_branches(image, target)
                } else {
                    target
                };
                let Some((from, to)) = image.function_bounds(body) else {
                    return ControlFlow::Continue(());
                };
                let mut view = false;
                let mut send = false;
                let mut threads = false;
                flow::walk::<()>(image, from, to, |op, s| {
                    view |= s.test(op).is_some_and(|t| t.and && t.rhs == Value::Constant(1 << 10));
                    if let Op::Immediate { value, .. } = op.op {
                        send |= value == 1 << 11;
                        threads |= value == 1 << 38;
                    }
                    ControlFlow::Continue(())
                });
                if view && send && threads {
                    found.insert((ins.at, target));
                }
            }
            ControlFlow::Continue(())
        });
    }
    let [(site, target)] = found.into_iter().collect::<Vec<_>>()[..] else {
        return Err("onboarding overwrite check not unique".into());
    };
    x86_entry(image, target, 4)?;
    Ok((site, target))
}

fn should_skip(settings: &BTreeMap<String, serde_json::Value>, key: &str) -> bool {
    settings
        .get("plugins.PermissionFreeWill.enabled")
        .and_then(|v| v.as_bool())
        == Some(true)
        && settings.get(key).is_none_or(|v| v.as_bool() == Some(true))
}

fn enabled(key: &str) -> bool {
    catch_unwind(|| gpui::is_ready() && settings_model::with_read(|settings| should_skip(settings, key)))
        .unwrap_or(false)
}

extern "C-unwind" fn lockout(cache: usize, channel: u64, overwrite: usize) -> u64 {
    if enabled("plugins.PermissionFreeWill.lockout") {
        return u64::MAX;
    }
    // SAFETY: the editor call supplies the cache, channel ID and overwrite pointer.
    let original: extern "C-unwind" fn(usize, u64, usize) -> u64 =
        unsafe { std::mem::transmute(LOCKOUT.load(Ordering::Acquire)) };
    original(cache, channel, overwrite)
}

extern "C-unwind" fn onboarding(cache: usize, channel: u64, allow: u64, deny: u64) -> bool {
    if enabled("plugins.PermissionFreeWill.onboarding") {
        return true;
    }
    // SAFETY: the onboarding call supplies the cache followed by three permission edit fields.
    let original: extern "C-unwind" fn(usize, u64, u64, u64) -> bool =
        unsafe { std::mem::transmute(ONBOARDING.load(Ordering::Acquire)) };
    original(cache, channel, allow, deny)
}

pub fn install(image: &Image) -> String {
    let mut status = Vec::new();
    for (name, call, detour, original) in [
        ("lockout", lockout_call(image), lockout as *const () as usize, &LOCKOUT),
        (
            "onboarding",
            onboarding_call(image),
            onboarding as *const () as usize,
            &ONBOARDING,
        ),
    ] {
        let result = call.and_then(|(site, target)| {
            replace_direct_call(image, site, target, detour, || {
                original.store(target, Ordering::Release);
                Ok(())
            })?;
            Ok(site - image.base)
        });
        status.push(match result {
            Ok(site) => format!("{name} at {site:#x}"),
            Err(error) => format!("{name}: {error}"),
        });
    }
    format!("PermissionFreeWill: {}", status.join(", "))
}

#[cfg(test)]
#[test]
fn permission_free_will_respects_each_setting() {
    let plugin = "plugins.PermissionFreeWill.enabled";
    let lockout = "plugins.PermissionFreeWill.lockout";
    let onboarding = "plugins.PermissionFreeWill.onboarding";
    let mut settings = BTreeMap::new();
    assert!(!should_skip(&settings, lockout));
    settings.insert(plugin.into(), true.into());
    assert!(should_skip(&settings, lockout));
    assert!(should_skip(&settings, onboarding));
    settings.insert(lockout.into(), false.into());
    assert!(!should_skip(&settings, lockout));
    assert!(should_skip(&settings, onboarding));
    settings.insert(onboarding.into(), false.into());
    assert!(!should_skip(&settings, onboarding));
}

#[cfg(test)]
#[test]
fn locates_permission_free_will_hooks() {
    use crate::utils::pins::Pins;
    for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let (lockout, compute) = lockout_call(&image).expect(variable);
        let (onboarding, check) = onboarding_call(&image).expect(variable);
        let mut pins = Pins::open(&image, "permission_free_will");
        pins.address("lockout_call", lockout);
        pins.address("lockout_target", compute);
        pins.address("onboarding_call", onboarding);
        pins.address("onboarding_target", check);
    }
}

use std::ops::ControlFlow;
use std::sync::OnceLock;

use iced_x86::Mnemonic;
use serde_json::{Value as Json, json};

use super::locate::{functions_referencing, x86_code, x86_entry};
use crate::api::gateway::{self, Verdict};
use crate::api::{ARC_TAG, SharedString};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Cond, Op, Target};

const EVENT: &str = "equicord:channel-settings-name";
static SITES: OnceLock<Sites> = OnceLock::new();

struct Sites {
    lookup: usize,
    open: usize,
    reset: usize,
    name: usize,
}

fn calls(image: &Image, function: usize) -> Vec<(usize, usize, [Value; 3])> {
    let Some((start, end)) = image.function_bounds(function) else {
        return vec![];
    };
    let mut calls = Vec::new();
    let _: Option<()> = flow::walk(image, start, end, |ins, state| {
        if let Op::Call(Target::Direct(target)) = ins.op {
            calls.push((ins.at, target, std::array::from_fn(|i| state.argument(i))));
        }
        ControlFlow::Continue(())
    });
    calls
}

fn locate(image: &Image) -> Result<Sites, String> {
    let settings = functions_referencing(image, b"channel-settings");
    let views = functions_referencing(
        image,
        b"discord_desktop_guild_settings::nav::settings::channel::ChannelSettings",
    );
    let overview = image.functions_in_file(b"channel_overview_state.rs");
    let mut candidates = Vec::new();
    for &owner in settings.intersection(&views) {
        let sites = calls(image, owner);
        for &(site, lookup, args) in &sites {
            let [Value::Stack(result), _, Value::Argument(1)] = args else {
                continue;
            };
            let inner = calls(image, lookup);
            for &(copy, memcpy, [dst, src, size]) in &sites {
                if copy <= site || src != Value::Stack(result) {
                    continue;
                }
                let (Value::Stack(base), Value::Constant(bytes)) = (dst, size) else {
                    continue;
                };
                let Some(&(_, _, [_, temporary @ Value::Stack(_), _])) = inner
                    .iter()
                    .find(|(_, f, args)| *f == memcpy && args[0] == Value::Argument(0) && args[2] == size)
                else {
                    continue;
                };
                let Some(&(_, clone, _)) = inner.iter().find(|(_, _, args)| args[0] == temporary) else {
                    continue;
                };
                let Some(&(_, init, _)) = sites.iter().find(|(at, f, args)| {
                    *at > copy && args[2] == src && image.callees(*f, Callees::CALLS).contains(&clone)
                }) else {
                    continue;
                };
                if !image
                    .callees(init, Callees::CALLS)
                    .iter()
                    .any(|f| overview.iter().any(|(start, _)| start == f))
                {
                    continue;
                }
                candidates.push((owner, site, lookup, result, copy, memcpy, base, bytes, clone));
            }
        }
    }
    let [(owner, open, lookup, result, copy, memcpy, base, bytes, clone)] = candidates[..] else {
        return Err(format!("found {} settings channel copies", candidates.len()));
    };
    x86_entry(image, lookup, 3)?;
    let (_, end) = image.function_bounds(owner).ok_or("settings body missing")?;
    let mut checked = false;
    let name = flow::walk(image, owner, end, |ins, state| {
        let Some(test) = state.test(ins) else {
            return ControlFlow::Continue(());
        };
        if ins.at > open
            && ins.at < copy
            && test.cond == Cond::NotEqual
            && test.rhs == Value::Constant(2)
            && test.lhs
                == (Value::Loaded {
                    from: Holder::Stack,
                    offset: result,
                    size: 4,
                })
        {
            checked = true;
        }
        if checked
            && ins.at > copy
            && test.cond == Cond::Equal
            && test.rhs == Value::Constant(0)
            && let Value::Loaded {
                from: Holder::Stack,
                offset,
                size: 8,
            } = test.lhs
            && let Ok(field) = usize::try_from(offset - base)
            && field >= 8
            && field.is_multiple_of(8)
            && field + 16 <= bytes as usize
            && x86_code(image, ins.at + ins.len, ins.at + ins.len + 16)
                .first()
                .is_some_and(|next| next.mnemonic() == Mnemonic::Inc && next.has_lock_prefix())
        {
            return ControlFlow::Break(field);
        }
        ControlFlow::Continue(())
    })
    .ok_or("missing channel presence or name check")?;
    let (_, end) = image.function_bounds(clone).ok_or("channel clone missing")?;
    let mut copied = [false; 2];
    let _: Option<()> = flow::walk(image, clone, end, |ins, state| {
        if let Op::Store { src, mem, size: 8, .. } = ins.op
            && let Value::Offset {
                from: Holder::Argument(0),
                offset,
            } = state.address(mem, 0)
            && state.operand(src)
                == (Value::Loaded {
                    from: Holder::Argument(1),
                    offset,
                    size: 8,
                })
        {
            copied[0] |= offset == name as i64 - 8;
            copied[1] |= offset == name as i64;
        }
        ControlFlow::Continue(())
    });
    if copied != [true, true] {
        return Err("channel clone does not preserve the ID and name".into());
    }
    let mut resets = image.callers(lookup).into_iter().filter(|&site| {
        let Some(caller) = image.function_start(site) else {
            return false;
        };
        if site == open {
            return false;
        }
        let uses = calls(image, caller);
        let Some(&(_, _, [source @ Value::Stack(_), _, _])) = uses.iter().find(|(at, _, _)| *at == site) else {
            return false;
        };
        uses.iter().any(|&(at, f, [dest, src, size])| {
            at > site
                && f == memcpy
                && src == source
                && size == Value::Constant(bytes)
                && matches!(
                    dest,
                    Value::Offset {
                        from: Holder::Argument(0),
                        ..
                    }
                )
                && uses
                    .iter()
                    .any(|&(next, target, args)| next > at && target == clone && args[1] == dest)
        })
    });
    let reset = resets
        .next()
        .filter(|_| resets.next().is_none())
        .ok_or("settings reset not unique")?;
    Ok(Sites {
        lookup,
        open,
        reset,
        name,
    })
}

unsafe extern "C-unwind" fn channel(out: *mut u8, store: usize, id: u64) -> *mut u8 {
    let sites = SITES.get().unwrap();
    type Lookup = unsafe extern "C-unwind" fn(*mut u8, usize, u64) -> *mut u8;
    // SAFETY: both callers use the same three-argument lookup and own the returned copy.
    let original: Lookup = unsafe { std::mem::transmute(sites.lookup) };
    let result = unsafe { original(out, store, id) };
    if result == out && gateway::has_before(EVENT) {
        let _ = std::panic::catch_unwind(|| unsafe { restore(out, sites.name, id, SharedString::owned_arc) });
    }
    result
}

unsafe fn restore(out: *mut u8, offset: usize, id: u64, allocate: impl FnOnce(&str) -> Option<[usize; 2]>) {
    if unsafe { out.cast::<u32>().read() } > 1 {
        return;
    }
    // SAFETY: the clone copies the ID immediately before the optional name. Only the settings copy is changed.
    let name = unsafe { out.add(offset).cast::<[usize; 2]>() };
    if unsafe { name.cast::<u64>().sub(1).read() != id || name.cast::<usize>().read() == 0 } {
        return;
    }
    let [arc, len] = unsafe { name.read() };
    let words = [usize::from(ARC_TAG), arc, len];
    let Ok(bytes) = (unsafe { SharedString::bytes_at((&raw const words).cast(), 1024) }) else {
        return;
    };
    let Ok(current) = std::str::from_utf8(bytes) else {
        return;
    };
    let data = json!({ "channelId": id.to_string(), "name": current });
    if let Some(Verdict::Replace(next)) = gateway::local(EVENT, data.to_string())
        && let Ok(reply) = serde_json::from_str::<Json>(&next)
        && reply["channelId"] == data["channelId"]
        && let Some(text) = reply["name"].as_str()
        && !text.is_empty()
        && text.len() <= 1024
        && text != current
        && let Some(replacement) = allocate(text)
    {
        unsafe {
            name.write(replacement);
            SharedString::release(words);
        }
        gateway::emit(EVENT, &next);
    }
}

pub fn install(image: &Image) -> String {
    let sites = match locate(image) {
        Ok(sites) => sites,
        Err(error) => return format!("CleanChannelName: {error}"),
    };
    if SITES.set(sites).is_err() {
        return "CleanChannelName: already installed".into();
    }
    let sites = SITES.get().unwrap();
    for site in [sites.open, sites.reset] {
        if let Err(error) =
            hook::replace_direct_call(image, site, sites.lookup, channel as *const () as usize, || Ok(()))
        {
            return format!("CleanChannelName: {error}");
        }
    }
    "CleanChannelName: channel settings ready".into()
}

#[test]
fn restores_only_the_settings_owner_of_a_shared_name() {
    let mut old = [2usize, 1, usize::from_le_bytes(*b"general\0")];
    let mut new = [1usize, 1, usize::from_le_bytes(*b"#general")];
    let before = gateway::before(gateway::Owner::new(), EVENT, |_, data| {
        assert_eq!(
            serde_json::from_str::<Json>(data).unwrap(),
            json!({"channelId":"42","name":"general"})
        );
        Verdict::Replace(json!({"channelId":"42","name":"#general"}).to_string())
    });
    let mut copy = [2usize, 42, old.as_mut_ptr() as usize, 7];
    let out = copy.as_mut_ptr().cast();
    // SAFETY: both test strings have a two-word Arc header and stay live through the swap.
    unsafe {
        restore(out, 16, 42, |_| panic!("missing channel"));
        copy[0] = 0;
        restore(out, 16, 43, |_| panic!("different channel"));
        restore(out, 16, 42, |_| None);
        assert_eq!(old[0], 2);
        restore(out, 16, 42, |text| {
            assert_eq!(text, "#general");
            Some([new.as_mut_ptr() as usize, text.len()])
        });
    }
    gateway::remove(before);
    assert_eq!(copy, [0, 42, new.as_ptr() as usize, 8]);
    assert_eq!(old[0], 1);
}

#[test]
fn locates_settings_channel_copies() {
    use crate::utils::pins::{Offset, Pins};
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let sites = locate(&image).unwrap();
    let mut pins = Pins::open(&image, "clean_channel_name");
    pins.address("open", sites.open);
    pins.address("reset", sites.reset);
    pins.address("lookup", sites.lookup);
    pins.pin("name_offset", Offset(sites.name));
}

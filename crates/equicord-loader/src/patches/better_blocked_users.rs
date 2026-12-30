use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::functions_referencing;
use crate::api::{settings_model, state};
use crate::plugin_api::badges::full_profile;
use crate::utils::arguments;
use crate::utils::flow::{self, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::Image;
use crate::utils::ops::{Op, Target};

const BLOCKED: u8 = 0;
const NO_PROMPT: u8 = 2;
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static POPOUT_RELATIONSHIP: AtomicUsize = AtomicUsize::new(0);

fn prompt_reads(image: &Image, entry: usize, view: u8) -> Vec<(usize, usize)> {
    let mut reads = Vec::new();
    let Some((start, end)) = image.function_bounds(entry) else {
        return reads;
    };
    let mut call = None;
    flow::walk::<()>(image, start, end, |ins, state| {
        if let Op::Call(Target::Direct(target)) = ins.op {
            call = (state.argument(0) == Value::Argument(view)).then_some((ins.at, target));
        }
        if let Op::Branch(_) = ins.op
            && let Some((site, target)) = call
            && let Some(test) = state.test(ins)
            && test.size == 1
            && !test.and
            && test.lhs == Value::Returned(Some(target))
            && test.rhs == Value::Constant(u64::from(NO_PROMPT))
        {
            reads.push((site, target));
        }
        ControlFlow::Continue(())
    });
    reads
}

fn locate(image: &Image, render: usize) -> Option<(usize, usize)> {
    let blocked = functions_referencing(image, b"VIEW_BLOCKED_PROFILE");
    let ignored = functions_referencing(image, b"VIEW_IGNORED_PROFILE");
    let handlers: Vec<_> = blocked
        .intersection(&ignored)
        .flat_map(|&entry| prompt_reads(image, entry, 0))
        .collect();
    let reads: Vec<_> = prompt_reads(image, render, 0)
        .into_iter()
        .filter(|(_, target)| handlers.iter().any(|(_, reader)| reader == target))
        .collect();
    let [read] = reads[..] else { return None };
    arguments::forwards(image, read.1, 1).ok()?;
    Some(read)
}

fn relationship_reads(image: &Image, entry: usize, view: u8, user_offset: usize) -> Vec<(usize, usize)> {
    let mut reads = Vec::new();
    let Some((start, end)) = image.function_bounds(entry) else {
        return reads;
    };
    let user = Value::Loaded {
        from: flow::Holder::Argument(view),
        offset: user_offset as i64,
        size: 8,
    };
    flow::walk::<()>(image, start, end, |ins, state| {
        if let Op::Call(Target::Direct(target)) = ins.op
            && state.argument(1) == user
        {
            reads.push((ins.at, target));
        }
        ControlFlow::Continue(())
    });
    reads
}

fn locate_popout(image: &Image, user_offset: usize) -> Option<(usize, usize)> {
    let gates = functions_referencing(image, b"restricted-profile-gate");
    if gates.len() != 1 {
        return None;
    }
    let render = *gates.first()?;
    let popout: Vec<_> = functions_referencing(image, b"profile popout shown")
        .into_iter()
        .flat_map(|entry| prompt_reads(image, entry, 1))
        .collect();
    let shared: Vec<_> = prompt_reads(image, render, 5)
        .into_iter()
        .filter(|(_, reader)| popout.iter().any(|(_, target)| target == reader))
        .collect();
    let [(_, prompt)] = shared[..] else { return None };
    let [read] = relationship_reads(image, prompt, 0, user_offset)[..] else {
        return None;
    };
    if !relationship_reads(image, render, 5, user_offset)
        .iter()
        .any(|&(_, target)| target == read.1)
    {
        return None;
    }
    arguments::forwards(image, read.1, 2).ok()?;
    Some(read)
}

fn profile_prompt(kind: u8, user: Option<u64>) -> u8 {
    if kind == BLOCKED
        && settings_model::get_or("plugins.BetterBlockedUsers.enabled", false)
        && let Some(user) = user
        && state::query("relationship", &user.to_string(), "")["type"] == 2
    {
        return NO_PROMPT;
    }
    kind
}

extern "C-unwind" fn read_prompt(view: usize) -> u8 {
    // SAFETY: the render and Show Profile handlers pass the view and test the returned byte.
    let original: extern "C-unwind" fn(usize) -> u8 = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    profile_prompt(original(view), full_profile::rendered_user())
}

pub fn install(image: &Image, render: usize) -> Result<(), String> {
    let (site, reader) = locate(image, render).ok_or("full profile prompt unavailable")?;
    ORIGINAL.store(reader, Ordering::Release);
    replace_direct_call(image, site, reader, read_prompt as *const () as usize, || Ok(()))
}

extern "C-unwind" fn popout_relationship(store: usize, user: u64) -> u8 {
    // SAFETY: both profile paths pass the store and card user ID and compare the returned byte.
    let original: extern "C-unwind" fn(usize, u64) -> u8 =
        unsafe { std::mem::transmute(POPOUT_RELATIONSHIP.load(Ordering::Acquire)) };
    profile_prompt(original(store, user), Some(user))
}

pub fn install_popout(image: &Image, user_offset: usize) -> Result<(), String> {
    let (site, reader) = locate_popout(image, user_offset).ok_or("popout profile prompt unavailable")?;
    POPOUT_RELATIONSHIP.store(reader, Ordering::Release);
    replace_direct_call(
        image,
        site,
        reader,
        popout_relationship as *const () as usize,
        || Ok(()),
    )
}

#[test]
fn better_blocked_users_only_skips_the_prompt_for_our_blocks() {
    let _lock = settings_model::tests::LOCK.lock().unwrap_or_else(|e| e.into_inner());
    state::reset();
    let enabled = "plugins.BetterBlockedUsers.enabled";
    state::ingest(
        "READY",
        r#"{"user":{"id":"100"},"relationships":[{"id":"200","type":2},{"id":"300","type":1}]}"#,
    );
    settings_model::set(enabled, false);
    assert_eq!(profile_prompt(0, Some(200)), 0);
    settings_model::set(enabled, true);
    assert_eq!(profile_prompt(0, Some(200)), 2);
    assert_eq!(profile_prompt(1, Some(200)), 1);
    assert_eq!(profile_prompt(2, Some(200)), 2);
    assert_eq!(profile_prompt(0, Some(300)), 0);
    assert_eq!(profile_prompt(0, None), 0);
    state::ingest("RELATIONSHIP_REMOVE", r#"{"id":"200"}"#);
    assert_eq!(profile_prompt(0, Some(200)), 0);
    settings_model::remove(enabled);
    state::reset();
}

#[test]
fn better_blocked_users_locates_the_profile_prompts() {
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let render = full_profile::locate(&image).unwrap().render;
    let (site, reader) = locate(&image, render).expect("full profile prompt");
    let card = crate::plugin_api::profile_sections::locate_profile_bodies(&image).unwrap();
    let (popout, relationship) = locate_popout(&image, card.card_user).expect("popout prompt");
    assert_eq!(locate_popout(&image, card.card_user + 8), None);
    let mut pins = crate::utils::pins::Pins::open(&image, "better_blocked_users");
    pins.address("prompt", reader);
    pins.address("render_call", site);
    pins.address("popout_call", popout);
    pins.address("popout_relationship", relationship);
}

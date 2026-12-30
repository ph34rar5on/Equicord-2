use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::locate::{caller_functions, functions_referencing};
use crate::api::{settings_model, state};
use crate::components::gpui::Gpui;
use crate::plugin_api::notifications;
use crate::plugins::natives;
use crate::utils::arguments;
use crate::utils::flow::{self, Value};
use crate::utils::image::{Callees, Image};
use crate::utils::ops::Op;

fn locate(image: &Image) -> Result<usize, String> {
    let mut targets = Vec::new();
    for action in functions_referencing(image, b"voice::OpenGoLive") {
        for caller in caller_functions(image, action) {
            let Some((_, end)) = image.function_bounds(caller) else {
                continue;
            };
            flow::walk::<()>(image, caller, end, |ins, state| {
                if matches!(ins.op, Op::Call(_))
                    && state.argument(0) == Value::Constant(1)
                    && state.argument(1) == Value::Argument(0)
                    && state.argument(2) == Value::Argument(1)
                    && image
                        .branches(ins.at, ins.next(), Callees::CALLS)
                        .iter()
                        .any(|(_, callee)| *callee == action)
                {
                    targets.push(caller);
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            });
        }
    }
    let [target] = targets[..] else {
        return Err("Go Live window action not unique".into());
    };
    arguments::forwards(image, target, 2).map_err(|e| e.describe("Go Live"))?;
    Ok(target)
}

static OPEN: OnceLock<usize> = OnceLock::new();
static PENDING: Mutex<Option<(String, Instant)>> = Mutex::new(None);

pub fn install(image: &Image) -> String {
    let target = match locate(image) {
        Ok(target) => target,
        Err(error) => return format!("InstantScreenshare: {error}"),
    };
    let _ = OPEN.set(target);
    natives::register("openGoLive", |args| {
        let channel = args[0].as_str().ok_or("Expected a voice channel")?;
        let Ok(mut pending) = PENDING.lock() else {
            return Ok(false.into());
        };
        *pending = Some((channel.to_owned(), Instant::now()));
        drop(pending);
        notifications::wake();
        Ok(true.into())
    });
    "InstantScreenshare: ready".into()
}

fn take_request() -> bool {
    let Some((channel, queued)) = PENDING.try_lock().ok().and_then(|mut pending| pending.take()) else {
        return false;
    };
    if queued.elapsed() > Duration::from_secs(5) || !settings_model::get_or("plugins.InstantScreenshare.enabled", false)
    {
        return false;
    }
    let me = state::query("me", "", "");
    let Some(id) = me["id"].as_str() else { return false };
    let voice = state::query("voiceState", id, "");
    voice["channel_id"] == channel && voice["self_stream"] != true
}

pub(super) unsafe fn dispatch(window: *mut c_void, app: *mut c_void) {
    if window as usize != Gpui::main_window() || window.is_null() || app.is_null() || !take_request() {
        return;
    }
    let Some(&target) = OPEN.get() else { return };
    type Open = unsafe extern "C-unwind" fn(*mut c_void, *mut c_void);
    // SAFETY: the two-argument wrapper forwards the live Window and App to OpenGoLive.
    unsafe { std::mem::transmute::<usize, Open>(target)(window, app) }
}

#[test]
fn instant_screenshare_rechecks_voice_before_opening_once() {
    let _lock = settings_model::tests::LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let enabled = "plugins.InstantScreenshare.enabled";
    state::reset();
    state::ingest("READY", r#"{"user":{"id":"100","username":"me"}}"#);
    state::ingest("VOICE_STATE_UPDATE", r#"{"user_id":"100","channel_id":"2"}"#);
    settings_model::set(enabled, true);
    for (channel, age, expected) in [("1", 0, false), ("2", 6, false), ("2", 0, true)] {
        *PENDING.lock().unwrap() = Some((channel.into(), Instant::now() - Duration::from_secs(age)));
        assert_eq!(take_request(), expected);
        assert!(!take_request());
    }
    *PENDING.lock().unwrap() = Some(("2".into(), Instant::now()));
    state::ingest(
        "VOICE_STATE_UPDATE",
        r#"{"user_id":"100","channel_id":"2","self_stream":true}"#,
    );
    assert!(!take_request());
    *PENDING.lock().unwrap() = Some(("2".into(), Instant::now()));
    state::ingest("VOICE_STATE_UPDATE", r#"{"user_id":"100","channel_id":null}"#);
    assert!(!take_request());
    settings_model::remove(enabled);
    state::reset();
}

#[test]
fn instant_screenshare_locates_go_live() {
    use crate::utils::pins::{Address, Pins};
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let target = locate(&image).unwrap();
    let mut pins = Pins::open(&image, "instant_screenshare");
    pins.pin("open_go_live", Some(Address(target - image.base)));
}

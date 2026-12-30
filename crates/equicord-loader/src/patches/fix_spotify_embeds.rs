use std::ffi::c_void;
use std::ops::ControlFlow;
use std::panic::catch_unwind;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{OUTSIDE_DIRECT_AND_SLOT_CALLS, functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::components::gpui;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::{Op, Target};

const ADD_SCRIPT_SLOT_BYTES: usize = 27 * 8;
const EXEC_SCRIPT_SLOT_BYTES: usize = 29 * 8;

static ADD_DOC_SCRIPT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static NAV_COMPLETED_TRAMP: AtomicUsize = AtomicUsize::new(0);
static ADD_SCRIPT_SLOT: AtomicUsize = AtomicUsize::new(0);
static EXEC_SCRIPT_SLOT: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixSpotifyEmbedsTargets {
    pub add_document_script: usize,
    pub navigation_completed: usize,
    pub add_script_slot: usize,
    pub execute_script_slot: usize,
}

fn com_vtable_slot_in_callee(image: &Image, func: usize, expected_slot: usize) -> Option<usize> {
    let (start, end) = image.function_bounds(func)?;
    let mut found = None;
    for callee in image.callees(func, OUTSIDE_DIRECT_AND_SLOT_CALLS) {
        let Some((cs, ce)) = image.function_bounds(callee) else {
            continue;
        };
        if !(0x28..=0xc0).contains(&(ce - cs)) {
            continue;
        }
        let mut slot = None;
        flow::walk::<()>(image, cs, ce, |insn, _| {
            if let Op::Load { mem, size: 8, .. } = insn.op
                && mem.accessed() == expected_slot as i64
            {
                slot = Some(expected_slot);
            }
            ControlFlow::Continue(())
        });
        if let Some(offset) = slot {
            // Confirm `func` passes its third argument (`&ICoreWebView2`) as arg 0 to this COM wrapper.
            let passes_webview = flow::walk(image, start, end, |insn, state| {
                if let Op::Call(Target::Direct(target)) = insn.op
                    && target == callee
                    && state.argument(0) == Value::Argument(2)
                {
                    return ControlFlow::Break(true);
                }
                ControlFlow::Continue(())
            }) == Some(true);
            if passes_webview {
                found = Some(offset);
                break;
            }
        }
    }
    found
}

pub fn locate_fix_spotify_embeds(image: &Image) -> Result<FixSpotifyEmbedsTargets, String> {
    let add_fns: Vec<usize> = functions_referencing(image, b"webview: document script not added")
        .into_iter()
        .collect();
    let [add_document_script] = add_fns[..] else {
        return Err(format!(
            "webview add_document_script not unique ({} matches)",
            add_fns.len()
        ));
    };
    let eval_fns: Vec<usize> = functions_referencing(image, b"webview: evaluate failed")
        .into_iter()
        .collect();
    let [evaluate] = eval_fns[..] else {
        return Err(format!("webview evaluate not unique ({} matches)", eval_fns.len()));
    };
    let nav_fns: Vec<usize> = functions_referencing(image, b"webview: navigation completed")
        .into_iter()
        .collect();
    let [navigation_completed] = nav_fns[..] else {
        return Err(format!(
            "webview navigation_completed not unique ({} matches)",
            nav_fns.len()
        ));
    };

    let add_script_slot = com_vtable_slot_in_callee(image, add_document_script, ADD_SCRIPT_SLOT_BYTES)
        .ok_or("ICoreWebView2::AddScriptToExecuteOnDocumentCreated vtable slot not verified")?;
    let execute_script_slot = com_vtable_slot_in_callee(image, evaluate, EXEC_SCRIPT_SLOT_BYTES)
        .ok_or("ICoreWebView2::ExecuteScript vtable slot not verified")?;

    Ok(FixSpotifyEmbedsTargets {
        add_document_script: x86_entry(image, add_document_script, 3)?,
        navigation_completed: x86_entry(image, navigation_completed, 3)?,
        add_script_slot,
        execute_script_slot,
    })
}

fn spotify_volume_script(volume_percent: f64) -> Vec<u16> {
    let volume = (volume_percent.clamp(0.0, 100.0) / 100.0).clamp(0.0, 1.0);
    let js = format!(
        concat!(
            "(()=>{{",
            "if(!location.href.startsWith(\"https://open.spotify.com/embed/\"))return;",
            "globalThis._eqSpotifyVolume={volume:.4};",
            "if(globalThis._eqSpotifyPatched)return;",
            "globalThis._eqSpotifyPatched=true;",
            "const play=Audio.prototype.play;",
            "Audio.prototype.play=function(){{this.volume=globalThis._eqSpotifyVolume;return play.apply(this,arguments);}};",
            "}})();"
        ),
        volume = volume
    );
    js.encode_utf16().chain(std::iter::once(0)).collect()
}

fn configured_volume_script() -> Option<Vec<u16>> {
    catch_unwind(|| {
        if !gpui::is_ready() || !settings_model::get_or("plugins.FixSpotifyEmbeds.enabled", false) {
            return None;
        }
        let volume = settings_model::value("plugins.FixSpotifyEmbeds.volume")
            .and_then(|v| v.as_f64())
            .unwrap_or(10.0);
        Some(spotify_volume_script(volume))
    })
    .ok()
    .flatten()
}

/// Calls a 3-argument `ICoreWebView2` COM method `(this, pcwstr, handler_opt)` by verified vtable byte offset.
unsafe fn invoke_webview_script_method(com_ptr: *mut c_void, slot_bytes: usize, script: &[u16]) {
    if com_ptr.is_null() || slot_bytes == 0 || !slot_bytes.is_multiple_of(size_of::<usize>()) {
        return;
    }
    type WebViewScriptMethod = unsafe extern "system" fn(*mut c_void, *const u16, *mut c_void) -> i32;
    // SAFETY: `com_ptr` is a live `ICoreWebView2*` on the WebView2 UI thread, and `slot_bytes` was
    // verified against Phoenix's own `webview2-com` COM call sites.
    unsafe {
        let vtable = *(com_ptr as *const *const usize);
        if vtable.is_null() {
            return;
        }
        let method_addr = *vtable.add(slot_bytes / size_of::<usize>());
        if method_addr == 0 {
            return;
        }
        let method: WebViewScriptMethod = std::mem::transmute(method_addr);
        let _ = method(com_ptr, script.as_ptr(), std::ptr::null_mut());
    }
}

extern "C-unwind" fn add_document_script_detour(utf16_ptr: usize, utf16_cap: usize, webview_ref: *const *mut c_void) {
    // SAFETY: set before patching, and `locate_fix_spotify_embeds` verified the 3 arguments.
    let original: extern "C-unwind" fn(usize, usize, *const *mut c_void) =
        unsafe { std::mem::transmute(ADD_DOC_SCRIPT_TRAMP.load(Ordering::Acquire)) };
    original(utf16_ptr, utf16_cap, webview_ref);
    if webview_ref.is_null() {
        return;
    }
    let Some(script) = configured_volume_script() else {
        return;
    };
    let slot = ADD_SCRIPT_SLOT.load(Ordering::Relaxed);
    // SAFETY: `webview_ref` is `&ICoreWebView2` still live on the WebView2 UI thread.
    let com_ptr = unsafe { *webview_ref };
    unsafe { invoke_webview_script_method(com_ptr, slot, &script) };
}

extern "C" fn on_navigation_completed(sender: *mut c_void) {
    if sender.is_null() {
        return;
    }
    let Some(script) = configured_volume_script() else {
        return;
    };
    let slot = EXEC_SCRIPT_SLOT.load(Ordering::Relaxed);
    // SAFETY: `sender` is the live `ICoreWebView2*` argument before Phoenix consumes it.
    unsafe { invoke_webview_script_method(sender, slot, &script) };
}

#[unsafe(naked)]
unsafe extern "C" fn navigation_completed_entry() {
    // ASM: save all 3 Win64 arguments, run our helper on `r8` (ICoreWebView2*), restore, and tail-jump
    // to preserve `navigation_completed`'s exact return convention.
    core::arch::naked_asm!(
        "sub rsp, 0x48",
        "mov [rsp + 0x20], rcx",
        "mov [rsp + 0x28], rdx",
        "mov [rsp + 0x30], r8",
        "mov rcx, r8",
        "call {hook}",
        "mov rcx, [rsp + 0x20]",
        "mov rdx, [rsp + 0x28]",
        "mov r8, [rsp + 0x30]",
        "add rsp, 0x48",
        "jmp qword ptr [rip + {tramp}]",
        hook = sym on_navigation_completed,
        tramp = sym NAV_COMPLETED_TRAMP,
    );
}

pub fn install(image: &Image) -> String {
    let targets = match locate_fix_spotify_embeds(image) {
        Ok(targets) => targets,
        Err(err) => return format!("FixSpotifyEmbeds: {err}"),
    };
    ADD_SCRIPT_SLOT.store(targets.add_script_slot, Ordering::Relaxed);
    EXEC_SCRIPT_SLOT.store(targets.execute_script_slot, Ordering::Relaxed);
    // SAFETY: both targets are verified 3-arg Win64 WebView2 UI-thread functions and the hooks
    // forward all arguments and return values unchanged.
    match unsafe {
        Hook::install_all(&[
            (
                targets.add_document_script,
                add_document_script_detour as *const () as usize,
                &ADD_DOC_SCRIPT_TRAMP,
            ),
            (
                targets.navigation_completed,
                navigation_completed_entry as *const () as usize,
                &NAV_COMPLETED_TRAMP,
            ),
        ])
    } {
        Ok(()) => format!(
            "FixSpotifyEmbeds: hooked add_document_script at {:#x} and navigation_completed at {:#x}",
            targets.add_document_script - image.base,
            targets.navigation_completed - image.base,
        ),
        Err((idx, err)) => format!("FixSpotifyEmbeds: hook {idx} failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_script_clamps_and_targets_spotify_embeds() {
        let low = String::from_utf16_lossy(spotify_volume_script(-5.0).split_last().unwrap().1);
        assert!(low.contains("https://open.spotify.com/embed/"));
        assert!(low.contains("_eqSpotifyVolume=0.0000"));

        let mid = String::from_utf16_lossy(spotify_volume_script(10.0).split_last().unwrap().1);
        assert!(mid.contains("_eqSpotifyVolume=0.1000"));
        assert!(mid.contains("Audio.prototype.play"));

        let high = String::from_utf16_lossy(spotify_volume_script(250.0).split_last().unwrap().1);
        assert!(high.contains("_eqSpotifyVolume=1.0000"));
    }

    #[test]
    #[cfg(feature = "quickjs")]
    fn spotify_embed_volume_applies_only_to_audio_when_play_starts() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            let script = |volume| String::from_utf16(spotify_volume_script(volume).split_last().unwrap().1).unwrap();
            ctx.eval::<(), _>(
                r#"
                const location = { href: "https://open.spotify.com/track/test" };
                class HTMLMediaElement {
                    volume = 1;
                    play(value) { return this.volume * value; }
                }
                class Audio extends HTMLMediaElement {}
                const audio = new Audio();
                const video = new HTMLMediaElement();
                "#,
            )
            .unwrap();
            ctx.eval::<(), _>(script(10.0)).unwrap();
            assert_eq!(ctx.eval::<f64, _>("audio.play(2)").unwrap(), 2.0);
            ctx.eval::<(), _>("location.href = 'https://open.spotify.com/embed/track/test';")
                .unwrap();
            ctx.eval::<(), _>(script(25.0)).unwrap();
            assert_eq!(ctx.eval::<f64, _>("audio.volume").unwrap(), 1.0);
            assert_eq!(ctx.eval::<f64, _>("audio.play(2)").unwrap(), 0.5);
            ctx.eval::<(), _>("const wrapped = Audio.prototype.play;").unwrap();
            ctx.eval::<(), _>(script(75.0)).unwrap();
            assert!(ctx.eval::<bool, _>("wrapped === Audio.prototype.play").unwrap());
            assert_eq!(ctx.eval::<f64, _>("audio.play(2)").unwrap(), 1.5);
            assert_eq!(ctx.eval::<f64, _>("video.play(2)").unwrap(), 2.0);
        });
    }

    #[test]
    fn locates_webview_spotify_embed_hooks() {
        let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
            return;
        };
        let targets = locate_fix_spotify_embeds(&image).expect("EQUICORD_TEST_PE");
        assert!(targets.add_document_script > image.base);
        assert!(targets.navigation_completed > image.base);
        assert_eq!(targets.add_script_slot, ADD_SCRIPT_SLOT_BYTES);
        assert_eq!(targets.execute_script_slot, EXEC_SCRIPT_SLOT_BYTES);
    }
}

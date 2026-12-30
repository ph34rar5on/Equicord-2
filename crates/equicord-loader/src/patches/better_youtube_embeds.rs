use std::ops::ControlFlow;
use std::sync::OnceLock;

use super::locate::{OUTSIDE_DIRECT_AND_SLOT_CALLS, functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::utils::arguments;
use crate::utils::flow::{self, Value};
use crate::utils::image::Image;
#[cfg(target_os = "macos")]
use crate::utils::intern::Interner;
use crate::utils::{hook, ops::Op};

static PLAYER: OnceLock<(usize, [String; 3])> = OnceLock::new();
const FILTER: &str = include_str!("../../../../plugins/betterYoutubeEmbeds/player.js");

fn locate(image: &Image) -> Result<(usize, usize, &str), String> {
    let output = flow::output_register(arguments::abi(image).map_err(|err| err.describe("media player"))?);
    // x86 passes the output pointer as the first argument, arm64 leaves it out of the arguments.
    let shift = usize::from(!image.arm64);
    let mut matches = Vec::new();
    for start in functions_referencing(image, b"(function () {") {
        let Some((_, end)) = image.function_bounds(start) else {
            continue;
        };
        let calls = image.branches(start, end, OUTSIDE_DIRECT_AND_SLOT_CALLS);
        flow::walk::<()>(image, start, end, |ins, state| {
            if matches!(ins.op, Op::Call(_))
                && let (Value::Stack(_), Value::Stack(_), Value::Address(addr), Value::Constant(len)) = (
                    state.value(output),
                    state.argument(shift),
                    state.argument(1 + shift),
                    state.argument(2 + shift),
                )
                && len <= 65536
                && let Some(script) = image.read(addr, len as usize).and_then(|s| str::from_utf8(s).ok())
                && script.contains("youtube-nocookie")
                && script.contains("discordEmbedDiag")
                && script.trim_end().ends_with("})();")
                && let Some(&(_, target)) = calls.iter().find(|(at, _)| *at == ins.at)
            {
                matches.push((ins.at, target, script));
            }
            ControlFlow::Continue(())
        });
    }
    let [(site, target, script)] = matches[..] else {
        return Err(format!("found {} media player script calls", matches.len()));
    };
    Ok((site, x86_entry(image, target, 4)?, script))
}

fn original(target: usize, out: usize, builder: usize, data: *const u8, len: usize) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: the verified call moves the builder into the output and borrows a static script slice.
        let add: extern "C-unwind" fn(usize, usize, *const u8, usize) -> usize = unsafe { std::mem::transmute(target) };
        add(out, builder, data, len)
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: as on x86, with the output in x8.
        unsafe {
            crate::utils::arm64::call_sret(target, out as *mut u8, [builder, data as usize, len, 0, 0, 0, 0, 0]);
        }
        out
    }
}

/// The player script with the Spotify volume after it. Windows adds that one through its own webview hooks.
#[cfg(target_os = "macos")]
fn with_spotify(script: &str) -> Option<&'static str> {
    // The builder borrows the script for good, so each one is kept once.
    static SCRIPTS: Interner = Interner::new("player scripts", 256, 4 << 20);
    let volume = super::spotify_volume::configured()?;
    SCRIPTS.get(&format!("{script}\n;{volume}")).ok()
}

extern "C-unwind" fn add_script(out: usize, builder: usize, data: *const u8, len: usize) -> usize {
    let (target, scripts) = PLAYER.get().expect("installed media player");
    let mut script = None;
    if settings_model::get_or("plugins.BetterYouTubeEmbeds.enabled", false) {
        let ads = settings_model::get_or("plugins.BetterYouTubeEmbeds.blockAds", true);
        let recovery = settings_model::get_or("plugins.BetterYouTubeEmbeds.fixBlockedEmbeds", true);
        script = match (ads, recovery) {
            (true, true) => Some(scripts[0].as_str()),
            (true, false) => Some(scripts[1].as_str()),
            (false, true) => Some(scripts[2].as_str()),
            (false, false) => None,
        };
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: the only call this replaces passes its own static script.
        let own = || unsafe { str::from_utf8_unchecked(std::slice::from_raw_parts(data, len)) };
        script = with_spotify(script.unwrap_or_else(own)).or(script);
    }
    let (data, len) = script.map_or((data, len), |script| (script.as_ptr(), script.len()));
    original(*target, out, builder, data, len)
}

// ASM: the output pointer arrives in x8, which Rust cannot name.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
extern "C-unwind" fn add_script_entry() {
    core::arch::naked_asm!(
        "mov x3, x2",
        "mov x2, x1",
        "mov x1, x0",
        "mov x0, x8",
        "b {}",
        sym add_script,
    );
}

pub fn install(image: &Image) -> String {
    let (site, target, script) = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("BetterYouTubeEmbeds: {err}"),
    };
    let scripts = [(true, true), (true, false), (false, true)]
        .map(|(ads, recovery)| format!("{script}\n;{FILTER}({ads},{recovery});"));
    #[cfg(target_arch = "x86_64")]
    let entry = add_script as *const () as usize;
    #[cfg(target_arch = "aarch64")]
    let entry = add_script_entry as *const () as usize;
    match hook::replace_direct_call(image, site, target, entry, || {
        PLAYER
            .set((target, scripts))
            .map_err(|_| "player script already installed")
    }) {
        Ok(()) => format!("BetterYouTubeEmbeds: player script at {:#x}", site - image.base),
        Err(err) => format!("BetterYouTubeEmbeds: {err}"),
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn player_script_forwards_the_builder_and_respects_independent_switches() {
    extern "C-unwind" fn capture(out: usize, builder: usize, data: *const u8, len: usize) -> usize {
        assert_eq!((out, builder), (5, 9));
        for script in &PLAYER.get().unwrap().1 {
            if data == script.as_ptr() {
                assert_eq!(len, script.len());
                return len;
            }
        }
        assert_eq!((data, len), (std::ptr::null(), 0));
        0
    }

    let _lock = settings_model::tests::LOCK
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    PLAYER
        .set((capture as *const () as usize, ["abc".into(), "ab".into(), "a".into()]))
        .unwrap();
    let keys = [
        "plugins.BetterYouTubeEmbeds.enabled",
        "plugins.BetterYouTubeEmbeds.blockAds",
        "plugins.BetterYouTubeEmbeds.fixBlockedEmbeds",
    ];
    let saved = keys.map(settings_model::value);
    for (flags, expected) in [
        ([false, true, true], 0),
        ([true, false, false], 0),
        ([true, false, true], 1),
        ([true, true, false], 2),
        ([true, true, true], 3),
    ] {
        for (key, flag) in keys.into_iter().zip(flags) {
            settings_model::set(key, flag);
        }
        assert_eq!(add_script(5, 9, std::ptr::null(), 0), expected);
    }
    for (key, value) in keys.into_iter().zip(saved) {
        settings_model::write_quiet(key, value);
    }
}

#[test]
fn locates_media_player_script() {
    for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let (site, target, _) = locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
        let mut pins = crate::utils::pins::Pins::open(&image, "better_youtube_embeds");
        pins.address("player", site);
        pins.address("add_script", target);
    }
}

use std::ops::ControlFlow;
use std::sync::OnceLock;

use super::locate::{OUTSIDE_DIRECT_AND_SLOT_CALLS, functions_referencing, x86_entry};
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::image::Image;
use crate::utils::{hook, ops::Op};

type AddScript = extern "C-unwind" fn(usize, usize, *const u8, usize) -> usize;
static PLAYER: OnceLock<(AddScript, [String; 3])> = OnceLock::new();
const FILTER: &str = include_str!("../../../../plugins/betterYoutubeEmbeds/player.js");

fn locate(image: &Image) -> Result<(usize, usize, &str), String> {
    let mut matches = Vec::new();
    for start in functions_referencing(image, b"(function () {") {
        let Some((_, end)) = image.function_bounds(start) else {
            continue;
        };
        let calls = image.branches(start, end, OUTSIDE_DIRECT_AND_SLOT_CALLS);
        flow::walk::<()>(image, start, end, |ins, state| {
            if matches!(ins.op, Op::Call(_))
                && let (Value::Stack(_), Value::Stack(_), Value::Address(addr), Value::Constant(len)) = (
                    state.argument(0),
                    state.argument(1),
                    state.argument(2),
                    state.argument(3),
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

extern "C-unwind" fn add_script(out: usize, builder: usize, data: *const u8, len: usize) -> usize {
    let (original, scripts) = PLAYER.get().expect("installed media player");
    if settings_model::get_or("plugins.BetterYouTubeEmbeds.enabled", false) {
        let ads = settings_model::get_or("plugins.BetterYouTubeEmbeds.blockAds", true);
        let recovery = settings_model::get_or("plugins.BetterYouTubeEmbeds.fixBlockedEmbeds", true);
        let script = match (ads, recovery) {
            (true, true) => &scripts[0],
            (true, false) => &scripts[1],
            (false, true) => &scripts[2],
            (false, false) => return original(out, builder, data, len),
        };
        return original(out, builder, script.as_ptr(), script.len());
    }
    original(out, builder, data, len)
}

pub fn install(image: &Image) -> String {
    let (site, target, script) = match locate(image) {
        Ok(found) => found,
        Err(err) => return format!("BetterYouTubeEmbeds: {err}"),
    };
    let scripts = [(true, true), (true, false), (false, true)]
        .map(|(ads, recovery)| format!("{script}\n;{FILTER}({ads},{recovery});"));
    match hook::replace_direct_call(image, site, target, add_script as *const () as usize, || {
        // SAFETY: the verified call moves the builder into the output and borrows a static script slice.
        let original = unsafe { std::mem::transmute::<usize, AddScript>(target) };
        PLAYER
            .set((original, scripts))
            .map_err(|_| "player script already installed")
    }) {
        Ok(()) => format!("BetterYouTubeEmbeds: player script at {:#x}", site - image.base),
        Err(err) => format!("BetterYouTubeEmbeds: {err}"),
    }
}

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
    PLAYER.set((capture, ["abc".into(), "ab".into(), "a".into()])).unwrap();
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
    for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let (site, target, _) = locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
        let mut pins = crate::utils::pins::Pins::open(&image, "better_youtube_embeds");
        pins.address("player", site);
        pins.address("add_script", target);
    }
}

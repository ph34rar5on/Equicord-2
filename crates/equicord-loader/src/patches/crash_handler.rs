use std::ops::ControlFlow;
use std::sync::OnceLock;

use super::locate::{functions_referencing, x86_entry};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::Image;

type Render = extern "C-unwind" fn(usize, u8, usize, usize) -> usize;
static ORIGINAL: OnceLock<Render> = OnceLock::new();

fn locate(image: &Image) -> Result<(usize, usize), String> {
    let mut renderers = functions_referencing(image, b"ERRORS_UNEXPECTED_CRASH");
    for label in [b"ERRORS_STORE_CRASH".as_slice(), b"ui-crash-reload"] {
        let matches = functions_referencing(image, label);
        renderers.retain(|at| matches.contains(at));
    }
    let [render] = renderers.into_iter().collect::<Vec<_>>()[..] else {
        return Err("crash screen renderer is not unique".into());
    };
    let mut sites = image.callers(render).into_iter().filter(|&at| {
        let Some(start) = image.function_start(at) else {
            return false;
        };
        flow::walk(image, start, at + 5, |ins, state| {
            if ins.at != at {
                return ControlFlow::Continue(());
            }
            let input = Holder::Argument(1);
            ControlFlow::Break(
                matches!(state.argument(0), Value::Stack(_))
                    && state.argument(1)
                        == Value::Loaded {
                            from: input,
                            offset: 8,
                            size: 1,
                        }
                    && state.argument(2)
                        == Value::Loaded {
                            from: input,
                            offset: 0,
                            size: 8,
                        }
                    && state.argument(3) == Value::Argument(3),
            )
        }) == Some(true)
    });
    let site = sites
        .next()
        .filter(|_| sites.next().is_none())
        .ok_or("missing client crash screen call")?;
    Ok((site, x86_entry(image, render, 4)?))
}

extern "C-unwind" fn render(out: usize, store: u8, reload: usize, cx: usize) -> usize {
    if store == 0 && crate::plugins::is_enabled("CrashHandler", false, true) {
        crate::bridge::dispatch_event("equicord:ui-crash", serde_json::Value::Null);
    }
    ORIGINAL.get().unwrap()(out, store, reload, cx)
}

pub fn install(image: &Image) -> String {
    let (site, target) = match locate(image) {
        Ok(pair) => pair,
        Err(err) => return format!("CrashHandler: {err}"),
    };
    match replace_direct_call(image, site, target, render as *const () as usize, || {
        // SAFETY: the client call forwards four verified arguments and returns the output pointer.
        let original = unsafe { std::mem::transmute::<usize, Render>(target) };
        ORIGINAL.set(original).map_err(|_| "already installed")
    }) {
        Ok(()) => "CrashHandler: client crash screen".into(),
        Err(err) => format!("CrashHandler: {err}"),
    }
}

#[test]
fn locates_crash_handler() {
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let (site, render) = locate(&image).unwrap();
    let mut pins = crate::utils::pins::Pins::open(&image, "crash_handler");
    pins.address("render", render);
    pins.address("client_call", site);
}

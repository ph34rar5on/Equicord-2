use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::panic::catch_unwind;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::{OUTSIDE_DIRECT_AND_SLOT_CALLS, x86_entry};
use crate::api::settings_model;
use crate::components::gpui;
#[cfg(target_arch = "aarch64")]
use crate::utils::arm64;
use crate::utils::flow::{self, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::Op;

static JOIN_URL_TRAMP: AtomicUsize = AtomicUsize::new(0);

fn is_join_url(image: &Image, func: usize) -> bool {
    let Some((start, end)) = image.function_bounds(func) else {
        return false;
    };
    if !(0x40..=0x280).contains(&(end - start)) {
        return false;
    }
    let base_arg = u8::from(!image.arm64);
    flow::walk(image, start, end, |insn, state| {
        if matches!(insn.op, Op::Call(_))
            && state.argument(0) == Value::Argument(base_arg)
            && state.argument(1) == Value::Argument(base_arg + 1)
            && state.argument(2) == Value::Constant(u64::from(b'/'))
        {
            return ControlFlow::Break(true);
        }
        ControlFlow::Continue(())
    }) == Some(true)
}

pub fn locate_normalize_message_links(image: &Image) -> Result<usize, String> {
    let link_fns: BTreeSet<usize> = image
        .functions_in_file(b"ops/links.rs")
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    if link_fns.is_empty() {
        return Err("ops/links.rs functions not found".to_owned());
    }

    let mut matches = BTreeSet::new();
    for func in link_fns {
        for callee in image.callees(func, OUTSIDE_DIRECT_AND_SLOT_CALLS) {
            if is_join_url(image, callee) {
                matches.insert(callee);
            }
        }
    }

    let found: Vec<usize> = matches.into_iter().collect();
    let [join_url] = found[..] else {
        return Err(format!("join_url not unique ({} matches)", found.len()));
    };
    x86_entry(image, join_url, 5)
}

fn normalize_channel_base_url(base: &str, path: &str) -> Option<&'static str> {
    if !path.starts_with("/channels/") && !path.starts_with("channels/") {
        return None;
    }
    let trimmed = base.trim_end_matches('/');
    if trimmed.eq_ignore_ascii_case("https://canary.discord.com")
        || trimmed.eq_ignore_ascii_case("https://ptb.discord.com")
    {
        return Some("https://discord.com");
    }
    if trimmed.eq_ignore_ascii_case("http://canary.discord.com")
        || trimmed.eq_ignore_ascii_case("http://ptb.discord.com")
    {
        return Some("http://discord.com");
    }
    None
}

fn rewrite_base(base_ptr: *const u8, base_len: usize, path_ptr: *const u8, path_len: usize) -> (*const u8, usize) {
    if base_ptr.is_null() || path_ptr.is_null() || base_len == 0 || path_len == 0 {
        return (base_ptr, base_len);
    }
    let enabled =
        catch_unwind(|| gpui::is_ready() && settings_model::get_or("plugins.NormalizeMessageLinks.enabled", false))
            .unwrap_or(false);
    if !enabled {
        return (base_ptr, base_len);
    }
    // SAFETY: Phoenix passes live `&str` slices for both `base` and `path`.
    let (Ok(base), Ok(path)) = (
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(base_ptr, base_len) }),
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(path_ptr, path_len) }),
    ) else {
        return (base_ptr, base_len);
    };
    match normalize_channel_base_url(base, path) {
        Some(normalized) => (normalized.as_ptr(), normalized.len()),
        None => (base_ptr, base_len),
    }
}

#[cfg(not(target_arch = "aarch64"))]
extern "C-unwind" fn join_url_detour(
    out: usize,
    base_ptr: *const u8,
    base_len: usize,
    path_ptr: *const u8,
    path_len: usize,
) -> usize {
    let (base_ptr, base_len) = rewrite_base(base_ptr, base_len, path_ptr, path_len);
    // SAFETY: set before patching, and `locate_normalize_message_links` verified the 5-arg signature.
    let original: extern "C-unwind" fn(usize, *const u8, usize, *const u8, usize) -> usize =
        unsafe { std::mem::transmute(JOIN_URL_TRAMP.load(Ordering::Acquire)) };
    original(out, base_ptr, base_len, path_ptr, path_len)
}

#[cfg(target_arch = "aarch64")]
extern "C-unwind" fn join_url_detour_arm64(
    base_ptr: *const u8,
    base_len: usize,
    path_ptr: *const u8,
    path_len: usize,
    sret_out: *mut u8,
) {
    let (base_ptr, base_len) = rewrite_base(base_ptr, base_len, path_ptr, path_len);
    let tramp = JOIN_URL_TRAMP.load(Ordering::Acquire);
    // SAFETY: set before patching; `join_url` returns `String` via `x8` sret.
    unsafe {
        arm64::call_sret(
            tramp,
            sret_out,
            [base_ptr as usize, base_len, path_ptr as usize, path_len, 0, 0, 0, 0],
        );
    }
}

#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn join_url_entry_arm64() {
    core::arch::naked_asm!(
        "mov x4, x8",
        "b {}",
        sym join_url_detour_arm64,
    );
}

pub fn install(image: &Image) -> String {
    let target = match locate_normalize_message_links(image) {
        Ok(target) => target,
        Err(err) => return format!("NormalizeMessageLinks: {err}"),
    };
    #[cfg(not(target_arch = "aarch64"))]
    let detour = join_url_detour as *const () as usize;
    #[cfg(target_arch = "aarch64")]
    let detour = join_url_entry_arm64 as *const () as usize;
    // SAFETY: `target` is Phoenix's `join_url` helper and the detour preserves all arguments and return value.
    match unsafe { Hook::install(target, detour, &JOIN_URL_TRAMP) } {
        Ok(handle) => {
            std::mem::forget(handle);
            format!("NormalizeMessageLinks: hooked join_url at {:#x}", target - image.base)
        }
        Err(err) => format!("NormalizeMessageLinks: hook failed: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_canary_and_ptb_channel_links_only() {
        assert_eq!(
            normalize_channel_base_url("https://canary.discord.com", "/channels/1/2/3"),
            Some("https://discord.com")
        );
        assert_eq!(
            normalize_channel_base_url("https://ptb.discord.com/", "/channels/@me/2/3"),
            Some("https://discord.com")
        );
        assert_eq!(
            normalize_channel_base_url("https://discord.com", "/channels/1/2/3"),
            None
        );
        assert_eq!(
            normalize_channel_base_url("https://canary.discord.com", "/invite/abc"),
            None
        );
    }

    #[test]
    fn locates_join_url() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let target = locate_normalize_message_links(&image).expect(variable);
            assert!(target > image.base, "{variable}: invalid join_url");
        }
    }
}

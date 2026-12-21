use std::collections::{BTreeSet, HashSet};
use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

use super::locate::{functions_referencing, unique_caller_of};
use crate::api::{settings_model, styles};
use crate::utils::flow::{self, Holder, Test, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Image, Slots};
use crate::utils::intern::{Interner, PoolFull};
use crate::utils::ops::{Compared, Cond, Condition, Op, Operand, Reg, Target};

const MOST_FONT_FAMILIES: usize = 32;
const MOST_FONT_FAMILY_BYTES: usize = 128;

static RESOLVE_FONT_TRAMP: AtomicUsize = AtomicUsize::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static FONT_LOADER_FAMILY: AtomicPtr<&'static str> = AtomicPtr::new(std::ptr::null_mut());
static FONT_LOADER_CODE_FAMILY: AtomicPtr<&'static str> = AtomicPtr::new(std::ptr::null_mut());
static FAMILY_NAMES: Interner = Interner::new(
    "font families",
    MOST_FONT_FAMILIES,
    MOST_FONT_FAMILIES * MOST_FONT_FAMILY_BYTES,
);
static FONT_FAMILIES: Mutex<Vec<&'static &'static str>> = Mutex::new(Vec::new());
static FONT_REGISTERED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static FONT_ADD_FONTS: AtomicUsize = AtomicUsize::new(0);
static FONT_ALLOC: AtomicUsize = AtomicUsize::new(0);
static FONT_PENDING: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
static FONT_PENDING_READY: AtomicBool = AtomicBool::new(false);
static TEXT_SYSTEM: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

fn hookable(image: &Image, target: usize) -> Result<(), String> {
    crate::utils::arguments::forwards(image, target, 2).map_err(|refusal| refusal.describe("FontLoader: hook target"))
}

fn unique_scalar_resolver(
    image: &Image,
    candidates: impl IntoIterator<Item = (usize, usize)>,
    miss: usize,
) -> Result<usize, String> {
    let hits: BTreeSet<_> = candidates
        .into_iter()
        .filter(|&bounds| scalar_font_resolver(image, bounds, miss))
        .map(|(start, _)| start)
        .collect();
    let [only] = hits.iter().copied().collect::<Vec<_>>()[..] else {
        return Err(format!(
            "TextSystem::resolve_font scalar result not unique ({} matches)",
            hits.len()
        ));
    };
    Ok(only)
}

fn scalar_font_resolver(image: &Image, bounds: (usize, usize), miss: usize) -> bool {
    let mut result = None;
    let mut tag = None;
    let mut checked = None;
    let mut payload = false;
    flow::walk_with_output(image, bounds.0, bounds.1, |insn, state| {
        if (0..31).map(Reg).any(|reg| {
            insn.reads & reg.bit() != 0
                && matches!(
                    state.value(reg),
                    Value::Output
                        | Value::Offset {
                            from: Holder::Output,
                            ..
                        }
                        | Value::Loaded {
                            from: Holder::Output,
                            ..
                        }
                )
        }) {
            return ControlFlow::Break(false);
        }
        if checked.is_some_and(|error| insn.at >= error) {
            result = None;
            checked = None;
            payload = false;
        }
        if let Op::Call(Target::Direct(callee)) = insn.op
            && callee == miss
            && state.argument(1) == Value::Argument(0)
            && state.argument(2) == Value::Argument(1)
            && let Value::Stack(at) = state.argument(0)
            && let Value::Stack(frame) = state.value(Reg::SP)
            && at >= frame
            && at <= -16
        {
            result = Some(at);
            tag = None;
            checked = None;
            payload = false;
            return ControlFlow::Continue(());
        }
        if let Op::Load {
            dst,
            mem,
            size,
            pair: None,
        } = insn.op
            && let (Some(result), Value::Stack(at)) = (result, state.address(mem, 0))
        {
            if at == result && size == 4 {
                tag = Some(dst);
                checked = None;
                return ControlFlow::Continue(());
            }
            if checked.is_some() && at == result + 8 && size == 8 && dst == Reg(0) {
                payload = true;
                return ControlFlow::Continue(());
            }
        }
        if let Op::Branch(target) = insn.op
            && target > insn.at
            && target < bounds.1
            && matches!(
                insn.condition,
                Some(Condition::Compared(
                    Compared {
                        lhs: Operand::Reg(reg),
                        rhs: Operand::Imm(1),
                        and: true,
                        size: 4,
                    },
                    Cond::Equal,
                )) if Some(reg) == tag
            )
        {
            checked = Some(target);
        } else if matches!(insn.op, Op::Branch(_)) {
            result = None;
            checked = None;
            payload = false;
        }
        if matches!(insn.op, Op::Return) && payload {
            return ControlFlow::Break(true);
        }
        if insn.writes & Reg(0).bit() != 0 || matches!(insn.op, Op::Call(_) | Op::Jump(_)) {
            payload = false;
        }
        if matches!(insn.op, Op::Call(_) | Op::Jump(_) | Op::Return | Op::Trap) {
            result = None;
            tag = None;
            checked = None;
        }
        if tag.is_some_and(|reg| insn.writes & reg.bit() != 0) {
            tag = None;
        }
        ControlFlow::Continue(())
    })
    .unwrap_or(false)
}

pub fn locate_font_loader(image: &Image) -> Result<usize, String> {
    let ts_fns = functions_referencing(image, b"gpui::text_system");
    if ts_fns.is_empty() {
        return Err("gpui::text_system not found".to_owned());
    }
    if image.arm64 {
        let misses: Vec<_> = functions_referencing(image, b"\x14failed to load font ")
            .intersection(&ts_fns)
            .copied()
            .collect();
        let [miss] = misses[..] else {
            return Err(format!("font cache miss not unique ({} matches)", misses.len()));
        };
        return unique_scalar_resolver(
            image,
            image
                .callers(miss)
                .into_iter()
                .filter_map(|site| image.function_start(site))
                .filter_map(|caller| image.function_bounds(caller)),
            miss,
        );
    }
    let slow = ts_fns
        .iter()
        .filter_map(|&f| image.function_bounds(f).map(|(s, e)| (e - s, f)))
        .min_by_key(|&(sz, _)| sz)
        .map(|(_, f)| f)
        .ok_or_else(|| "gpui::text_system missing bounds".to_owned())?;
    match unique_caller_of(image, slow, "TextSystem::resolve_font") {
        Err(_)
            if ts_fns.iter().filter(|&&f| f != slow).any(|&f| {
                image
                    .function_bounds(f)
                    .is_some_and(|(s, e)| image.calls_in(s, e).iter().any(|&(_, callee)| callee == slow))
            }) =>
        {
            Ok(slow)
        }
        found => found,
    }
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub struct FontRegistration {
    pub add_fonts: usize,
    pub alloc: usize,
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub fn locate_font_registration(image: &Image) -> Result<FontRegistration, String> {
    let sites: Vec<usize> = image
        .find(b"mana-gpui: failed to register a font")
        .into_iter()
        .flat_map(|at| image.lea_refs(at))
        .collect();
    let functions: Vec<usize> = sites
        .iter()
        .filter_map(|&site| image.function_start(site))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let (&[register], Some(&message)) = (&functions[..], sites.iter().min()) else {
        return Err(format!("font registration not unique ({} matches)", functions.len()));
    };
    let mut call = None;
    let mut checked = Vec::new();
    flow::walk::<()>(image, register, message, |insn, state| {
        if let Op::Call(target) = insn.op {
            let target = match target {
                Target::Direct(at) => Some(at),
                Target::Slot(slot) => image.slot(slot, Slots::InCode),
                Target::Register(_) | Target::Memory(_) => None,
            };
            let sized = state.argument(0) == Value::Constant(0x18) && state.argument(1) == Value::Constant(8);
            call = target.map(|target| (insn.at, target, sized));
        } else if let Some(Test {
            lhs: Value::Returned(Some(callee)),
            rhs: Value::Constant(0),
            and: false,
            size: 8,
            ..
        }) = state.test(insn)
            && let Some(found) = call.take_if(|&mut (_, target, _)| target == callee)
        {
            checked.push(found);
        }
        ControlFlow::Continue(())
    });
    let [.., (alloc_at, alloc, sized), (_, add_fonts, _)] = checked[..] else {
        return Err("TextSystem::add_fonts call not found".to_owned());
    };
    if !sized {
        return Err(format!("font list allocation at {alloc_at:#x} changed"));
    }
    Ok(FontRegistration { add_fonts, alloc })
}

#[cfg(target_os = "macos")]
mod coretext_fonts {
    use std::ffi::c_void;
    use std::path::Path;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: *const c_void,
            buffer: *const u8,
            buf_len: isize,
            is_directory: u8,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        fn CTFontManagerRegisterFontsForURL(font_url: *const c_void, scope: u32, error: *mut *const c_void) -> u8;
    }

    pub fn register_font_file(path: &Path) -> bool {
        let Some(s) = path.to_str() else {
            return false;
        };
        let bytes = s.as_bytes();
        // SAFETY: `bytes` is a valid UTF-8 filesystem path; scope 1 = kCTFontManagerScopeProcess.
        unsafe {
            let url =
                CFURLCreateFromFileSystemRepresentation(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize, 0);
            if url.is_null() {
                return false;
            }
            let ok = CTFontManagerRegisterFontsForURL(url, 1, std::ptr::null_mut()) != 0;
            CFRelease(url);
            ok
        }
    }
}

/// Why a font family is not handed to Phoenix.
#[derive(Debug, PartialEq)]
enum FamilyRefused {
    TooLong,
    Full(PoolFull),
}

fn publish_font_family(slot: &AtomicPtr<&'static str>, family: &str) -> Result<(), FamilyRefused> {
    if family.len() > MOST_FONT_FAMILY_BYTES {
        crate::log(&format!(
            "font_loader: the family name is {} bytes, longer than the {MOST_FONT_FAMILY_BYTES} kept, pick a shorter one",
            family.len()
        ));
        return Err(FamilyRefused::TooLong);
    }
    let name = FAMILY_NAMES.get(family).map_err(FamilyRefused::Full)?;
    let mut families = FONT_FAMILIES.lock().unwrap_or_else(|e| e.into_inner());
    let cell = match families.iter().find(|&&&known| std::ptr::eq(known, name)) {
        Some(&cell) => cell,
        None => {
            let cell: &'static &'static str = Box::leak(Box::new(name));
            families.push(cell);
            cell
        }
    };
    slot.store((cell as *const &'static str).cast_mut(), Ordering::Release);
    Ok(())
}

fn ensure_google_font_registered(family: String) {
    {
        let mut guard = FONT_REGISTERED.lock().unwrap_or_else(|e| e.into_inner());
        let set = guard.get_or_insert_with(HashSet::new);
        if !set.insert(family.clone()) {
            return;
        }
    }
    std::thread::spawn(move || {
        let dir = crate::home().join("fonts").join(
            family
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<String>(),
        );
        let _ = std::fs::create_dir_all(&dir);
        let mut ttf_files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "ttf" || e == "otf"))
            .collect();
        if ttf_files.is_empty() {
            let encoded: String = family
                .bytes()
                .map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
                    b' ' => "+".to_owned(),
                    _ => format!("%{:02X}", b),
                })
                .collect();
            let css_url =
                format!("https://fonts.googleapis.com/css2?family={encoded}:wght@400;500;600;700&display=swap");
            #[cfg(target_os = "macos")]
            let css = {
                // Classic Safari UA instructs Google Fonts CSS2 to serve direct .ttf URLs.
                let Ok(out) = std::process::Command::new("/usr/bin/curl")
                    .args([
                        "-sL",
                        "--max-time",
                        "8",
                        "-A",
                        "Mozilla/5.0 (Macintosh; U; Intel Mac OS X 10_6_8; en-us) AppleWebKit/533.21.1",
                        &css_url,
                    ])
                    .output()
                else {
                    return;
                };
                if !out.status.success() {
                    return;
                }
                out.stdout
            };
            // Phoenix's HTTP client refuses requests until Discord is ready.
            #[cfg(not(target_os = "macos"))]
            let Some(css) = (0..20).find_map(|attempt| {
                if attempt > 0 {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                }
                crate::api::rest::download_https(&css_url)
            }) else {
                return;
            };
            let css = String::from_utf8_lossy(&css);
            let mut idx = 0usize;
            for part in css.split("url(").skip(1) {
                let Some(end) = part.find(')') else { continue };
                let url = part[..end].trim().trim_matches(|c| c == '\'' || c == '"');
                if !url.starts_with("https://fonts.gstatic.com/") || (!url.ends_with(".ttf") && !url.ends_with(".otf"))
                {
                    continue;
                }
                let ext = if url.ends_with(".otf") { "otf" } else { "ttf" };
                let dest = dir.join(format!("face-{idx}.{ext}"));
                idx += 1;
                #[cfg(target_os = "macos")]
                let saved = std::process::Command::new("/usr/bin/curl")
                    .args(["-sL", "--max-time", "10", "-o"])
                    .arg(&dest)
                    .arg(url)
                    .status()
                    .is_ok_and(|st| st.success());
                #[cfg(not(target_os = "macos"))]
                let saved =
                    crate::api::rest::download_https(url).is_some_and(|bytes| std::fs::write(&dest, bytes).is_ok());
                if saved && dest.metadata().is_ok_and(|m| m.len() > 1024) {
                    ttf_files.push(dest);
                }
                if idx >= 6 {
                    break;
                }
            }
        }
        #[cfg(target_os = "macos")]
        for file in ttf_files {
            let _ = coretext_fonts::register_font_file(&file);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let fonts: Vec<Vec<u8>> = ttf_files.iter().filter_map(|file| std::fs::read(file).ok()).collect();
            if !fonts.is_empty() {
                FONT_PENDING.lock().unwrap_or_else(|e| e.into_inner()).extend(fonts);
                FONT_PENDING_READY.store(true, Ordering::Release);
            }
        }
    });
}

// The FontLoader plugin is the user's own choice, so it wins over a theme's fonts.
fn sync_font_loader_state() {
    let theme = styles::active_palette_for_mode(styles::host_light_mode());
    let plugin = settings_model::get_or("plugins.FontLoader.enabled", false)
        .then(|| settings_model::value("plugins.FontLoader.selectedFont"))
        .flatten()
        .and_then(|v| v.as_str().map(str::trim).map(str::to_owned))
        .filter(|family| !family.is_empty());
    let on_code = settings_model::get_or("plugins.FontLoader.applyOnCodeBlocks", false);
    let code = plugin.clone().filter(|_| on_code).or(theme.font_code);
    let slots = [&FONT_LOADER_FAMILY, &FONT_LOADER_CODE_FAMILY];
    let before = slots.map(|slot| slot.load(Ordering::Acquire));
    for (slot, family) in [
        (&FONT_LOADER_FAMILY, plugin.or(theme.font_ui)),
        (&FONT_LOADER_CODE_FAMILY, code),
    ] {
        match family {
            Some(family) if publish_font_family(slot, &family).is_ok() => ensure_google_font_registered(family),
            _ => slot.store(std::ptr::null_mut(), Ordering::Release),
        }
    }
    let (text_system, add_fonts) = (
        TEXT_SYSTEM.load(Ordering::Acquire),
        FONT_ADD_FONTS.load(Ordering::Acquire),
    );
    if before == slots.map(|slot| slot.load(Ordering::Acquire)) || text_system.is_null() || add_fonts == 0 {
        return;
    }
    // Windows keep the font ids they resolved until add_fonts bumps the text system's generation.
    // SAFETY: `add_fonts` is `TextSystem::add_fonts(&self, Vec<Cow<'static, [u8]>>)`, which takes its locks
    // itself, and an empty Vec owns no buffer. `text_system` is the `&TextSystem` resolve_font was called with,
    // which lives as long as the app.
    unsafe {
        let add_fonts: extern "C" fn(*const c_void, *mut [usize; 3]) -> *mut c_void = std::mem::transmute(add_fonts);
        add_fonts(text_system, &mut [0, 8, 0]);
    }
}

pub fn theme_changed() {
    if INSTALLED.load(Ordering::Acquire) {
        sync_font_loader_state();
    }
}

fn on_font_loader_setting_change(path: &str) {
    if path.starts_with("plugins.FontLoader.") {
        sync_font_loader_state();
    }
}

fn read_gpui_shared_str(raw: &[u8; 24]) -> Option<&str> {
    let tag = raw[0];
    if tag <= 23 {
        std::str::from_utf8(&raw[1..1 + usize::from(tag)]).ok()
    } else if tag == 24 {
        let ptr = usize::from_le_bytes(raw[8..16].try_into().ok()?);
        let len = usize::from_le_bytes(raw[16..24].try_into().ok()?);
        if ptr == 0 || len > 512 {
            return None;
        }
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr as *const u8, len) }).ok()
    } else {
        let arc = usize::from_le_bytes(raw[8..16].try_into().ok()?);
        let len = usize::from_le_bytes(raw[16..24].try_into().ok()?);
        if arc == 0 || len > 512 {
            return None;
        }
        std::str::from_utf8(unsafe { std::slice::from_raw_parts((arc + 16) as *const u8, len) }).ok()
    }
}

extern "C" fn resolve_font_detour(text_system: *const c_void, font: *const [u8; 48]) -> usize {
    let orig = RESOLVE_FONT_TRAMP.load(Ordering::Acquire);
    let f: extern "C" fn(*const c_void, *const [u8; 48]) -> usize = unsafe { std::mem::transmute(orig) };
    TEXT_SYSTEM.store(text_system.cast_mut(), Ordering::Release);
    let (add_fonts, alloc) = (
        FONT_ADD_FONTS.load(Ordering::Acquire),
        FONT_ALLOC.load(Ordering::Acquire),
    );
    if add_fonts != 0 && alloc != 0 && FONT_PENDING_READY.swap(false, Ordering::AcqRel) {
        let mut fonts = std::mem::take(&mut *FONT_PENDING.lock().unwrap_or_else(|e| e.into_inner()));
        fonts.retain(|bytes| !bytes.is_empty());
        // SAFETY: both were located in the function where Phoenix registers its own fonts: `alloc` is its
        // `__rust_alloc(size, align)`, `add_fonts` is `TextSystem::add_fonts(&self, Vec<Cow<'static, [u8]>>)`
        // taking the Vec by pointer and returning a null error on success. Every buffer it takes ownership
        // of comes from Phoenix's allocator, and `text_system` is the `&TextSystem` resolve_font was called with.
        unsafe {
            let alloc: extern "C" fn(usize, usize) -> *mut u8 = std::mem::transmute(alloc);
            let add_fonts: extern "C" fn(*const c_void, *mut [usize; 3]) -> *mut c_void =
                std::mem::transmute(add_fonts);
            let list = if fonts.is_empty() {
                std::ptr::null_mut()
            } else {
                alloc(fonts.len() * 24, 8).cast::<[usize; 3]>()
            };
            if !list.is_null() {
                let mut count = 0;
                for bytes in &fonts {
                    let data = alloc(bytes.len(), 1);
                    if !data.is_null() {
                        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
                        list.add(count).write([bytes.len(), data as usize, bytes.len()]);
                        count += 1;
                    }
                }
                let mut owned = [fonts.len(), list as usize, count];
                add_fonts(text_system, &mut owned);
            }
        }
    }
    let overridden = !crate::components::theme_engine::stock_overlay()
        && [&FONT_LOADER_FAMILY, &FONT_LOADER_CODE_FAMILY]
            .iter()
            .any(|slot| !slot.load(Ordering::Acquire).is_null());
    if overridden && !font.is_null() {
        // SAFETY: `font` is the `&Font` resolve_font was called with.
        let bytes = unsafe { *font };
        let family_bytes: [u8; 24] = bytes[0..24].try_into().unwrap();
        let slot = read_gpui_shared_str(&family_bytes).and_then(|fam| {
            if fam.eq_ignore_ascii_case("gg sans") {
                Some(&FONT_LOADER_FAMILY)
            } else if fam.eq_ignore_ascii_case("gg sans mono") || fam.eq_ignore_ascii_case("monospace") {
                Some(&FONT_LOADER_CODE_FAMILY)
            } else {
                None
            }
        });
        let family = slot.map_or(std::ptr::null_mut(), |slot| slot.load(Ordering::Acquire));
        if !family.is_null() {
            // SAFETY: a family slot points to an immutable leaked `&'static str` published with Release.
            let target_family: &'static str = unsafe { *family };
            let ptr = target_family.as_ptr() as usize;
            let len = target_family.len();
            // Stack-local bitwise copy of `Font` with `SharedString::Static` family.
            // Never dropped here so borrowed `Arc`s at +0x18/+0x20 keep exact refcounts.
            let mut patched = bytes;
            patched[0..8].fill(0);
            patched[0] = 24; // SharedString::Static
            patched[8..16].copy_from_slice(&ptr.to_le_bytes());
            patched[16..24].copy_from_slice(&len.to_le_bytes());
            return f(text_system, &patched);
        }
    }
    f(text_system, font)
}

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    match locate_font_loader(image).and_then(|target| {
        hookable(image, target)?;
        Ok(target)
    }) {
        Ok(target) => {
            INSTALLED.store(true, Ordering::Release);
            sync_font_loader_state();
            settings_model::on_change(on_font_loader_setting_change);
            match unsafe { Hook::install(target, resolve_font_detour as *const () as usize, &RESOLVE_FONT_TRAMP) } {
                Ok(h) => {
                    std::mem::forget(h);
                    format!(
                        "FontLoader: hooked TextSystem::resolve_font at {:#x}",
                        target - image.base
                    )
                }
                Err(e) => format!("FontLoader: hook failed: {e}"),
            }
        }
        Err(e) => format!("FontLoader: {e}"),
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    match locate_font_loader(image) {
        Ok(target) => match hookable(image, target) {
            Ok(()) => {
                let registration = locate_font_registration(image).map(|found| {
                    FONT_ADD_FONTS.store(found.add_fonts, Ordering::Release);
                    FONT_ALLOC.store(found.alloc, Ordering::Release);
                    format!(
                        "downloaded fonts go through TextSystem::add_fonts at {:#x}",
                        found.add_fonts - image.base
                    )
                });
                INSTALLED.store(true, Ordering::Release);
                sync_font_loader_state();
                settings_model::on_change(on_font_loader_setting_change);
                // SAFETY: resolve_font takes (&TextSystem, &Font), the detour forwards both.
                match unsafe { Hook::install(target, resolve_font_detour as *const () as usize, &RESOLVE_FONT_TRAMP) } {
                    Ok(h) => {
                        std::mem::forget(h);
                        format!(
                            "FontLoader: hooked TextSystem::resolve_font at {:#x}, {}",
                            target - image.base,
                            registration.unwrap_or_else(|e| format!("only installed fonts work: {e}"))
                        )
                    }
                    Err(e) => format!("FontLoader: hook failed: {e}"),
                }
            }
            Err(refusal) => refusal,
        },
        Err(e) => format!("FontLoader: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolver_fixture(words: &[u32]) -> (Vec<u8>, Image, (usize, usize), usize) {
        let code = 0x40;
        let body_bytes = 4 * words.len();
        let mut memory = vec![0; code + 2 * body_bytes + 4];
        for copy in 0..2 {
            for (index, &word) in words.iter().enumerate() {
                let at = code + copy * body_bytes + 4 * index;
                let word = if index == 4 {
                    // ASM: bl to the shared cache-miss fixture after both wrappers.
                    0x9400_0000 | ((code + 2 * body_bytes - at) / 4) as u32
                } else {
                    word
                };
                memory[at..at + 4].copy_from_slice(&word.to_le_bytes());
            }
        }
        memory[code + 2 * body_bytes..].copy_from_slice(&0xd420_0000u32.to_le_bytes());
        let mut image = Image::new(memory.as_ptr() as usize, memory.len());
        image.arm64 = true;
        let start = image.base + code;
        let end = start + 4 * words.len();
        (memory, image, (start, end), start + 2 * body_bytes)
    }

    fn scalar_resolver_words() -> Vec<u32> {
        // ASM: sub sp, sp, #32; mov x2, x1; mov x1, x0; mov x0, sp; bl miss;
        // ldr w8, [sp]; tbz w8, #0, error; ldr x0, [sp, #8]; add sp, sp, #32; ret; error: brk #0.
        vec![
            0xd100_83ff,
            0xaa01_03e2,
            0xaa00_03e1,
            0x9100_03e0,
            0x9400_0007,
            0xb940_03e8,
            0x3600_0088,
            0xf940_07e0,
            0x9100_83ff,
            0xd65f_03c0,
            0xd420_0000,
        ]
    }

    #[test]
    fn the_resolver_checks_the_cache_miss_result_and_returns_its_font_id() {
        let (_memory, image, bounds, miss) = resolver_fixture(&scalar_resolver_words());
        assert!(scalar_font_resolver(&image, bounds, miss));
    }

    #[test]
    fn a_result_returning_wrapper_cannot_be_hooked_as_a_scalar_resolver() {
        let mut words = scalar_resolver_words();
        // ASM: mov x0, x8, forwarding the hidden return pointer.
        words[3] = 0xaa08_03e0;
        let (_memory, image, bounds, miss) = resolver_fixture(&words);
        assert!(!scalar_font_resolver(&image, bounds, miss));
    }

    #[test]
    fn the_cache_miss_must_receive_the_original_font_argument() {
        let mut words = scalar_resolver_words();
        // ASM: mov x2, x3.
        words[1] = 0xaa03_03e2;
        let (_memory, image, bounds, miss) = resolver_fixture(&words);
        assert!(!scalar_font_resolver(&image, bounds, miss));
    }

    #[test]
    fn a_payload_return_without_a_success_tag_check_is_refused() {
        let mut words = scalar_resolver_words();
        // ASM: nop.
        words[6] = 0xd503_201f;
        let (_memory, image, bounds, miss) = resolver_fixture(&words);
        assert!(!scalar_font_resolver(&image, bounds, miss));
    }

    #[test]
    fn checking_another_result_bit_does_not_prove_success() {
        let mut words = scalar_resolver_words();
        // ASM: tbz w8, #1, error.
        words[6] = 0x3608_0088;
        let (_memory, image, bounds, miss) = resolver_fixture(&words);
        assert!(!scalar_font_resolver(&image, bounds, miss));
    }

    #[test]
    fn returning_an_unrelated_stack_word_is_not_a_font_id() {
        let mut words = scalar_resolver_words();
        // ASM: ldr x0, [sp, #16].
        words[7] = 0xf940_0be0;
        let (_memory, image, bounds, miss) = resolver_fixture(&words);
        assert!(!scalar_font_resolver(&image, bounds, miss));
    }

    #[test]
    fn two_verified_scalar_resolvers_are_refused_as_ambiguous() {
        let (_memory, image, bounds, miss) = resolver_fixture(&scalar_resolver_words());
        let other = (bounds.1, miss);
        assert!(scalar_font_resolver(&image, other, miss));
        assert_eq!(
            unique_scalar_resolver(&image, [bounds, other], miss),
            Err("TextSystem::resolve_font scalar result not unique (2 matches)".to_owned())
        );
    }

    #[test]
    fn a_result_pointer_below_the_reserved_frame_is_refused() {
        let mut words = scalar_resolver_words();
        // ASM: sub x0, sp, #16.
        words[3] = 0xd100_43e0;
        let (_memory, image, bounds, miss) = resolver_fixture(&words);
        assert!(!scalar_font_resolver(&image, bounds, miss));
    }

    #[test]
    fn an_intervening_call_invalidates_the_cache_miss_result() {
        let mut words = scalar_resolver_words();
        // ASM: bl to another callee in place of the tag load.
        words[5] = 0x9400_0006;
        let (_memory, image, bounds, miss) = resolver_fixture(&words);
        assert!(!scalar_font_resolver(&image, bounds, miss));
    }

    #[test]
    fn changing_the_font_reuses_one_cell_per_family_up_to_the_cap() {
        assert_eq!(publish_font_family(&FONT_LOADER_FAMILY, "nobody sans"), Ok(()));
        let first = FONT_LOADER_FAMILY.load(Ordering::Acquire);
        for index in 0..1000 {
            let _ = publish_font_family(&FONT_LOADER_FAMILY, &format!("nobody sans {index}"));
        }
        assert_eq!(publish_font_family(&FONT_LOADER_FAMILY, "nobody sans"), Ok(()));
        assert_eq!(FONT_LOADER_FAMILY.load(Ordering::Acquire), first);
        assert_eq!(
            publish_font_family(&FONT_LOADER_FAMILY, "nobody serif"),
            Err(FamilyRefused::Full(PoolFull))
        );
        assert_eq!(FONT_FAMILIES.lock().unwrap().len(), MOST_FONT_FAMILIES);
    }

    #[test]
    fn a_family_name_that_is_too_long_is_refused_as_too_long() {
        let name = "n".repeat(MOST_FONT_FAMILY_BYTES + 1);
        assert_eq!(
            publish_font_family(&FONT_LOADER_FAMILY, &name),
            Err(FamilyRefused::TooLong)
        );
    }

    #[test]
    fn locates_the_x86_sites() {
        use crate::utils::pins::{Address, Pins};
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            if image.arm64 {
                continue;
            }
            let at = |address: usize| Address(address - image.base);
            let mut pins = Pins::open(&image, "font_loader");
            let resolve_font =
                locate_font_loader(&image).and_then(|target| super::super::locate::x86_entry(&image, target, 2));
            pins.pin("resolve_font", resolve_font.ok().map(at));
            let fonts = locate_font_registration(&image).ok();
            pins.pin("add_fonts", fonts.map(|t| at(t.add_fonts)));
            pins.pin("alloc", fonts.map(|t| at(t.alloc)));
        }
    }

    #[test]
    fn locates_the_arm64_hooks() {
        let Some((_mem, image)) = crate::utils::image::testing::load("EQUICORD_TEST_MACHO") else {
            return;
        };
        let font_loader = locate_font_loader(&image).expect("FontLoader");
        hookable(&image, font_loader).expect("FontLoader argument forwarding");
        assert!(font_loader > image.base);
        crate::utils::pins::Pins::open(&image, "font_loader").address("resolve_font", font_loader);
    }
}

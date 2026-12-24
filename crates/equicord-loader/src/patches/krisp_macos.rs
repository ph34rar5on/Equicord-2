// Installing Equicord re-signs Discord.app with an ad-hoc signature, so the app
// no longer carries "Developer ID Application: Discord, Inc. (53Q6R32WPB)".
// Discord's voice engine (libdiscord_media_core.dylib) gates Krisp on a host
// signature check and logs, when it fails:
//
//   krisp: host not verified as signed by Discord, Krisp is not enabled
//
// and falls back to Standard noise suppression. The check calls the macOS
// Security API `SecStaticCodeCheckValidity` on the host app bundle against a
// Discord Developer-ID code requirement; an ad-hoc signature returns
// errSecCSReqFailed. The engine library imports that function through a single
// non-lazy `__got` slot and calls it from one site, so we rebind that slot to a
// detour that reports errSecSuccess. The engine then reads "host is signed by
// Discord" and loads Krisp. Nothing else in the library calls the function, and
// the app's own update-signature verification lives in the host executable, not
// here, so it is untouched. This mirrors the Windows `krisp` shim.

use crate::utils::image::Image;

const SYMBOL: &[u8] = b"_SecStaticCodeCheckValidity";

// The `__got` slot through which libdiscord_media_core.dylib calls the macOS
// code-signing check, or None when the library doesn't import it.
pub fn locate_host_check(image: &Image) -> Option<usize> {
    image.macho_got_symbol(SYMBOL)
}

#[cfg(target_os = "macos")]
mod install {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::locate_host_check;
    use crate::utils::image::Image;
    use crate::utils::sys;

    // The dylib's LC_ID_DYLIB install name ends with this.
    const MEDIA_CORE: &[u8] = b"libdiscord_media_core.dylib";

    static PATCHED: AtomicBool = AtomicBool::new(false);

    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const LC_SEGMENT_64: u32 = 0x19;
    const LC_ID_DYLIB: u32 = 0xd;

    #[repr(C)]
    struct MachHeader64 {
        magic: u32,
        cputype: i32,
        cpusubtype: i32,
        filetype: u32,
        ncmds: u32,
        sizeofcmds: u32,
        flags: u32,
        reserved: u32,
    }

    unsafe extern "C" {
        fn _dyld_register_func_for_add_image(callback: extern "C" fn(*const MachHeader64, isize));
    }

    // errSecSuccess. SecStaticCodeCheckValidity(SecStaticCodeRef, SecCSFlags, SecRequirementRef)
    // -> OSStatus; the engine's host check treats a zero result as "signed by Discord".
    extern "C" fn host_check_passes(_code: *const c_void, _flags: u32, _requirement: *const c_void) -> i32 {
        0
    }

    // Whether this image's LC_ID_DYLIB install name ends with `libdiscord_media_core.dylib`,
    // and the mapped span [base, base + size) of its non-__PAGEZERO segments.
    //
    // # Safety
    //
    // `header` must be a mapped Mach-O header with its load commands laid out right after it.
    unsafe fn media_core_span(header: *const MachHeader64) -> Option<(usize, usize)> {
        // SAFETY: the caller guarantees a mapped header with `ncmds`/`sizeofcmds` load commands.
        let (ncmds, sizeofcmds) = unsafe { ((*header).ncmds as usize, (*header).sizeofcmds as usize) };
        let base = header as usize;
        let cmds = (header as *const u8).wrapping_add(std::mem::size_of::<MachHeader64>());
        let mut offset = 0usize;
        let (mut lo, mut hi) = (usize::MAX, 0usize);
        let mut is_media_core = false;
        for _ in 0..ncmds {
            if sizeofcmds.saturating_sub(offset) < 8 {
                break;
            }
            let cmd_ptr = cmds.wrapping_add(offset);
            // SAFETY: cmd_ptr lies within the mapped load-command region.
            let [cmd, cmdsize_u32] = unsafe { std::ptr::read_unaligned(cmd_ptr as *const [u32; 2]) };
            let cmdsize = cmdsize_u32 as usize;
            if cmdsize < 8 || cmdsize > sizeofcmds - offset {
                break;
            }
            if cmd == LC_ID_DYLIB && cmdsize >= 16 {
                // SAFETY: the name offset sits at +8 within this command.
                let name_off = unsafe { std::ptr::read_unaligned(cmd_ptr.wrapping_add(8) as *const u32) } as usize;
                if name_off < cmdsize {
                    let max = cmdsize - name_off;
                    // SAFETY: the name is a NUL-terminated C string inside the command.
                    let name = unsafe { std::slice::from_raw_parts(cmd_ptr.wrapping_add(name_off), max) };
                    let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(max)];
                    is_media_core = name.ends_with(MEDIA_CORE);
                }
            }
            if cmd == LC_SEGMENT_64 && cmdsize >= 0x48 {
                // SAFETY: a segment command of at least 0x48 bytes holds segname/vmaddr/vmsize here.
                let segname = unsafe { std::slice::from_raw_parts(cmd_ptr.wrapping_add(8), 10) };
                if segname != b"__PAGEZERO" {
                    // SAFETY: vmaddr at +0x18, vmsize at +0x20 within this segment command.
                    let vmaddr = unsafe { std::ptr::read_unaligned(cmd_ptr.wrapping_add(0x18) as *const u64) } as usize;
                    let vmsize = unsafe { std::ptr::read_unaligned(cmd_ptr.wrapping_add(0x20) as *const u64) } as usize;
                    lo = lo.min(vmaddr);
                    if let Some(end) = vmaddr.checked_add(vmsize) {
                        hi = hi.max(end);
                    }
                }
            }
            offset += cmdsize;
        }
        // Segment vmaddrs are image-relative (the slide is already in `base`), so the span
        // is anchored at the mapped base and reaches hi - lo, covering __LINKEDIT.
        (is_media_core && hi > lo).then_some((base, hi - lo))
    }

    extern "C" fn on_add_image(header: *const MachHeader64, _slide: isize) {
        if header.is_null() || PATCHED.load(Ordering::Acquire) {
            return;
        }
        // SAFETY: dyld passes a valid mapped Mach-O header for each added image.
        if unsafe { (*header).magic } != MH_MAGIC_64 {
            return;
        }
        // SAFETY: the header and its load commands are mapped; `media_core_span` only reads them.
        let Some((base, size)) = (unsafe { media_core_span(header) }) else {
            return;
        };
        let image = Image::loaded(base, size);
        let Some(slot) = locate_host_check(&image) else {
            crate::log("krisp(macos): libdiscord_media_core.dylib has no SecStaticCodeCheckValidity slot");
            return;
        };
        let detour = (host_check_passes as *const () as usize).to_le_bytes();
        // SAFETY: `slot` is the 8-byte non-lazy __got pointer for the symbol in this image.
        if unsafe { sys::write_code(slot, &detour) } {
            PATCHED.store(true, Ordering::Release);
            crate::log(&format!(
                "krisp(macos): host signature check neutralized at {:#x}",
                slot - base
            ));
        } else {
            crate::log("krisp(macos): could not write the host-check slot");
        }
    }

    // Krisp is a stock Discord feature that the re-signing install breaks, so, like the
    // Windows shim, this runs unconditionally rather than behind a plugin toggle. dyld
    // calls `on_add_image` now for each loaded image and later for each one it adds,
    // including libdiscord_media_core.dylib when the voice engine loads it.
    pub fn install() -> String {
        // SAFETY: a valid `extern "C"` callback registered for the life of the process.
        unsafe { _dyld_register_func_for_add_image(on_add_image) };
        if PATCHED.load(Ordering::Acquire) {
            "krisp(macos): host signature check neutralized".to_owned()
        } else {
            "krisp(macos): watching for libdiscord_media_core.dylib".to_owned()
        }
    }
}

#[cfg(target_os = "macos")]
pub use install::install;

#[cfg(test)]
mod tests {
    use super::*;

    // Confirms the loader finds the single non-lazy __got slot that the voice engine calls
    // SecStaticCodeCheckValidity through, which is the slot `install` rebinds live. Point
    // EQUICORD_TEST_MEDIA_CORE at a copy of libdiscord_media_core.dylib from the app bundle's
    // Contents/Frameworks; the test skips when it is unset.
    #[test]
    fn finds_the_host_check_slot_in_the_media_engine() {
        let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_MEDIA_CORE") else {
            return;
        };
        let slot = locate_host_check(&image)
            .expect("libdiscord_media_core.dylib should import SecStaticCodeCheckValidity through a __got slot");
        assert!(
            slot > image.base,
            "the slot resolves to a mapped address inside the image"
        );
    }
}

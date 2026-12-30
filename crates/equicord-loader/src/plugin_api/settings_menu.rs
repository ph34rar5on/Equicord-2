use std::cell::Cell;
use std::mem::{MaybeUninit, transmute};
use std::ops::ControlFlow;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{LEYLINE, Leyline, LeylineRow, OUTSIDE_CODE_CALLS, RawVecMenuEntry, read_shared_string};
use crate::api::{SharedString, settings_model};
use crate::components::gpui;
use crate::utils::arguments;
use crate::utils::flow::{self, Value};
use crate::utils::hook::{Hook, replace_direct_call};
use crate::utils::image::Image;
use crate::utils::ops::{self, Op, Operand};
use crate::utils::sys::is_plausible_ptr;

struct Targets {
    menu: usize,
    site: usize,
    sections: usize,
    row_size: usize,
}

fn locate(image: &Image) -> Result<Targets, String> {
    let anchor = gpui::anchor(image, b"UserSettingsMenu")?;
    let (menu, end) = image.function_bounds(anchor).ok_or("settings menu missing")?;
    // The output pointer is an argument on x86 only.
    let output = usize::from(!image.arm64);
    arguments::forwards(image, menu, 8 + output).map_err(|err| err.describe("settings menu"))?;
    let tables: Vec<_> = image
        .find(b"USER_SETTINGS_USER_SECTION")
        .into_iter()
        .flat_map(|key| image.pointer_refs(key))
        .filter(|&slot| image.read_uint(slot + 8, 8) == Some(b"USER_SETTINGS_USER_SECTION".len()))
        .filter_map(|slot| slot.checked_sub(8))
        .flat_map(|start| image.lea_refs(start))
        .filter_map(|site| image.function_start(site))
        .collect();
    let builders: Vec<_> = image
        .branches_of(menu, OUTSIDE_CODE_CALLS)
        .into_iter()
        .filter(|&(site, target)| site < anchor && tables.contains(&target))
        .collect();
    let [(site, sections)] = builders[..] else {
        return Err(format!(
            "expected one settings section builder, found {} of {}",
            builders.len(),
            tables.len()
        ));
    };
    arguments::forwards(image, sections, 1 + output).map_err(|err| err.describe("settings sections"))?;
    let code = ops::code(image, site, end);
    let mut stride = false;
    let mut items = false;
    for ins in code.windows(2) {
        if matches!(ins[0].op, Op::ShiftLeft { by: 6, .. } | Op::Index { shift: 6, .. }) {
            stride = true;
        }
        if let [Op::Load { mem: a, size: 8, .. }, Op::Load { mem: b, size: 8, .. }] = [ins[0].op, ins[1].op]
            && a.base == b.base
            && a.base.is_some()
            && a.offset == 48
            && b.offset == 56
        {
            items = true;
        }
        if let Op::Load {
            pair: Some(_),
            mem,
            size: 8,
            ..
        } = ins[0].op
            && mem.base.is_some()
            && mem.offset == 48
        {
            items = true;
        }
    }
    if !stride || !items {
        return Err(format!(
            "settings section layout changed: stride={stride} pages={items}"
        ));
    }
    let mut sizes = [0; 2];
    for (_, callee) in image.branches_of(menu, OUTSIDE_CODE_CALLS) {
        let Some((start, end)) = image.function_bounds(callee) else {
            continue;
        };
        if end - start > 256 {
            continue;
        }
        let mut kind = None;
        if image.arm64 {
            // Both constants reach the store and the multiply through a register.
            flow::walk::<()>(image, start, end, |ins, state| {
                match ins.op {
                    Op::Store { src, size: 8, .. } => {
                        if let Value::Constant(tag @ (4 | 5)) = state.operand(src) {
                            kind = Some(tag as usize - 4);
                        }
                    }
                    Op::Multiply { by, .. } => {
                        if let (Some(index), Value::Constant(bytes)) = (kind, state.operand(by)) {
                            sizes[index] = bytes as usize;
                        }
                    }
                    _ => {}
                }
                ControlFlow::Continue(())
            });
            continue;
        }
        for ins in ops::code(image, start, end) {
            match ins.op {
                Op::Store {
                    src: Operand::Imm(tag @ (4 | 5)),
                    size: 8,
                    ..
                } => kind = Some(tag as usize - 4),
                Op::Multiply {
                    by: Operand::Imm(bytes),
                    ..
                } => {
                    let Some(index) = kind else { continue };
                    sizes[index] = bytes as usize;
                }
                _ => {}
            }
        }
    }
    if sizes[0] == 0 || sizes[0] != sizes[1] {
        return Err(format!("settings separator and title sizes changed: {sizes:?}"));
    }
    Ok(Targets {
        menu,
        site,
        sections,
        row_size: sizes[0],
    })
}

static MENU: AtomicUsize = AtomicUsize::new(0);
static SECTIONS: AtomicUsize = AtomicUsize::new(0);
const PREFIX: &str = "equicord-settings-";

#[repr(C)]
struct Section {
    title: usize,
    message: [MaybeUninit<usize>; 4],
    pages: RawVecMenuEntry,
}

struct Group {
    titled: bool,
    visible: bool,
    logout: bool,
}

struct Opening {
    selected: Option<usize>,
    groups: Vec<Group>,
}

thread_local! {
    static OPENING: Cell<Option<Opening>> = const { Cell::new(None) };
}

impl Opening {
    unsafe fn filter(&mut self, sections: &mut [Section]) {
        if sections.is_empty() || sections.len() > 12 || self.selected.is_some_and(|index| index >= sections.len()) {
            return;
        }
        for (index, section) in sections.iter().enumerate() {
            let pages = &section.pages;
            if pages.len == 0 || pages.len > pages.cap || pages.cap > 128 || !is_plausible_ptr(pages.ptr as usize) {
                return;
            }
            // SAFETY: the section builder owns a byte vector of visible pages, with Log Out last.
            let ids = unsafe { std::slice::from_raw_parts(pages.ptr, pages.len) };
            let logout = index + 1 == sections.len();
            if ids.ends_with(&[u8::MAX]) != logout || ids[..ids.len() - usize::from(logout)].contains(&u8::MAX) {
                return;
            }
        }
        let last = sections.len() - 1;
        for (index, section) in sections.iter_mut().enumerate() {
            let logout = index == last;
            let pages = &mut section.pages;
            let count = pages.len - usize::from(logout);
            self.groups.push(Group {
                titled: section.title != 0,
                visible: count != 0,
                logout,
            });
            if self.selected.is_some() {
                section.title = 0;
                pages.len = if self.selected == Some(index) { count } else { 0 };
            } else if logout {
                // SAFETY: the nonempty final vector owns the checked Log Out slot.
                unsafe { pages.ptr.write(u8::MAX) };
                pages.len = 1;
            } else {
                pages.len = 0;
            }
        }
    }

    unsafe fn organize(&self, rows: &mut RawVecMenuEntry, leyline: &Leyline, flag: usize) {
        if self.groups.is_empty()
            || rows.len < self.groups.len()
            || rows.len > rows.cap
            || rows.len > 128
            || !is_plausible_ptr(rows.ptr as usize)
        {
            return;
        }
        let size = leyline.size;
        let at = |index: usize| rows.ptr.wrapping_add(index * size);
        // SAFETY: only initialized row indices are read and the tag is the first word.
        let tag = |index| unsafe { at(index).cast::<u64>().read_unaligned() };
        if self.selected.is_some() {
            let start = (0..rows.len).find(|&i| tag(i) != 4).unwrap_or(rows.len);
            let end = (start..rows.len).rfind(|&i| tag(i) != 4).map_or(start, |i| i + 1);
            // SAFETY: only separators are discarded. The remaining rows move together, including their callbacks.
            unsafe { ptr::copy(at(start), rows.ptr, (end - start) * size) };
            rows.len = end - start;
            return;
        }
        let mut expected = 0;
        for group in &self.groups {
            if expected >= rows.len || tag(expected) != 4 {
                return;
            }
            expected += 1;
            if group.titled {
                if expected >= rows.len || tag(expected) != 5 {
                    return;
                }
                expected += 1;
            }
        }
        if expected >= rows.len || matches!(tag(expected), 4 | 5) {
            return;
        }
        let mut read = 0;
        let mut write = 0;
        for (index, group) in self.groups.iter().enumerate() {
            read += 1;
            let label = if group.titled {
                // SAFETY: the title row owns its SharedString following the tag. The new item copies the text.
                let name = unsafe {
                    let title = at(read).add(8);
                    let label = read_shared_string(title);
                    if title.read() == crate::api::ARC_TAG {
                        SharedString::release(title.cast::<[usize; 3]>().read_unaligned());
                    }
                    label
                };
                read += 1;
                name
            } else {
                None
            };
            if !group.visible {
                continue;
            }
            let label = label.as_deref().unwrap_or(if index == 0 {
                "Profiles"
            } else if group.logout {
                "Miscellaneous"
            } else {
                "User Settings"
            });
            let id = format!("{PREFIX}{index}");
            // SAFETY: the Leyline constructor fills one row from two borrowed strings, in a consumed separator slot.
            unsafe {
                leyline.write_row(at(write), &id, label);
                at(write).add(flag).write(1);
            }
            write += 1;
        }
        // SAFETY: Log Out precedes optional Playgrounds rows. Move it after them without duplicating ownership.
        unsafe {
            let mut logout = MaybeUninit::<LeylineRow>::uninit();
            ptr::copy_nonoverlapping(at(read), logout.as_mut_ptr().cast(), size);
            let extra = rows.len - read - 1;
            ptr::copy(at(read + 1), at(write), extra * size);
            ptr::copy_nonoverlapping(logout.as_ptr().cast(), at(write + extra), size);
            rows.len = write + extra + 1;
        }
    }
}

extern "C-unwind" fn sections(context: usize) -> RawVecMenuEntry {
    // SAFETY: locate verifies the section factory and its argument besides the output vector.
    let original: extern "C-unwind" fn(usize) -> RawVecMenuEntry =
        unsafe { transmute(SECTIONS.load(Ordering::Acquire)) };
    let list = original(context);
    if let Some(mut opening) = OPENING.take() {
        if list.len <= list.cap && list.len <= 12 && is_plausible_ptr(list.ptr as usize) {
            // SAFETY: the factory just initialized this vector and the menu has not borrowed its records yet.
            unsafe { opening.filter(std::slice::from_raw_parts_mut(list.ptr.cast(), list.len)) };
        }
        OPENING.set(Some(opening));
    }
    list
}

/// Calls Phoenix's builder with the output pointer first.
///
/// # Safety
///
/// The arguments are those the builder was called with, or a path that outlives the call.
#[cfg(target_arch = "x86_64")]
unsafe fn build(args: [usize; 9]) -> usize {
    type Menu = extern "C-unwind" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize) -> usize;
    let [out, state, playgrounds, count, user, actions, path, len, app] = args;
    // SAFETY: the builder forwards its output pointer, captured settings, optional submenu path and app.
    let original: Menu = unsafe { transmute(MENU.load(Ordering::Acquire)) };
    original(out, state, playgrounds, count, user, actions, path, len, app)
}

/// Calls Phoenix's builder, which takes the output pointer in x8.
///
/// # Safety
///
/// The arguments are those the builder was called with, or a path that outlives the call.
#[cfg(target_arch = "aarch64")]
unsafe fn build(args: [usize; 9]) -> usize {
    let [out, rest @ ..] = args;
    // SAFETY: the trampoline keeps the builder's ABI.
    unsafe { crate::utils::arm64::call_sret(MENU.load(Ordering::Acquire), out as *mut u8, rest) };
    out
}

// The size of the menu is not known here, so x8 goes on as the first argument of `menu` and the app on the stack.
// ASM: Rust cannot name x8 without returning a type of the right size.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C-unwind" fn menu_entry() {
    core::arch::naked_asm!(
        ".cfi_startproc",
        "stp x29, x30, [sp, #-16]!",
        ".cfi_def_cfa_offset 16",
        ".cfi_offset w30, -8",
        ".cfi_offset w29, -16",
        "mov x29, sp",
        "sub sp, sp, #16",
        ".cfi_def_cfa w29, 16",
        "str x7, [sp]",
        "mov x7, x6",
        "mov x6, x5",
        "mov x5, x4",
        "mov x4, x3",
        "mov x3, x2",
        "mov x2, x1",
        "mov x1, x0",
        "mov x0, x8",
        "bl {}",
        "mov sp, x29",
        "ldp x29, x30, [sp], #16",
        "ret",
        ".cfi_endproc",
        sym menu,
    );
}

fn section_path(path: &[u8]) -> Option<(usize, Option<&[u8]>)> {
    let mut parts = path.strip_prefix(PREFIX.as_bytes())?.splitn(2, |&byte| byte == b'/');
    let index = std::str::from_utf8(parts.next()?).ok()?.parse().ok()?;
    Some((index, parts.next()))
}

extern "C-unwind" fn menu(
    out: usize,
    state: usize,
    playgrounds: usize,
    count: usize,
    user: usize,
    actions: usize,
    path: usize,
    len: usize,
    app: usize,
) -> usize {
    // SAFETY: the arguments are the builder's own.
    let unchanged = || unsafe { build([out, state, playgrounds, count, user, actions, path, len, app]) };
    let enabled = settings_model::get_or("plugins.BetterSettings.enabled", false)
        && settings_model::get_or("plugins.BetterSettings.organizeMenu", true);
    let Some((leyline, flag)) = LEYLINE
        .get()
        .filter(|_| enabled)
        .and_then(|rows| Some((rows, rows.submenu_flag?)))
    else {
        return unchanged();
    };
    let mut selected = None;
    if path != 0 {
        // SAFETY: the builder receives a borrowed UTF-8 path only for a submenu.
        let bytes = unsafe { std::slice::from_raw_parts(path as *const u8, len) };
        let Some((index, child)) = section_path(bytes) else {
            return unchanged();
        };
        selected = Some(index);
        if let Some(child) = child {
            let (path, len) = (child.as_ptr() as usize, child.len());
            // SAFETY: only the path changed, to the end of the builder's own path.
            return unsafe { build([out, state, playgrounds, count, user, actions, path, len, app]) };
        }
    }
    let previous = OPENING.replace(Some(Opening {
        selected,
        groups: Vec::new(),
    }));
    let count = if selected.is_some() { 0 } else { count };
    // SAFETY: as above, without a path the builder makes the root menu.
    let result = unsafe { build([out, state, playgrounds, count, user, actions, 0, 0, app]) };
    if let Some(opening) = OPENING.replace(previous) {
        // SAFETY: the finished settings menu starts with its owned vector of Leyline rows.
        unsafe { opening.organize(&mut *(out as *mut RawVecMenuEntry), leyline, flag) };
    }
    result
}

pub(super) fn install(image: &Image) -> Result<usize, String> {
    let targets = locate(image)?;
    if LEYLINE.get().is_none_or(|layout| layout.size != targets.row_size) {
        return Err("settings rows differ from the server menu".into());
    }
    replace_direct_call(
        image,
        targets.site,
        targets.sections,
        sections as *const () as usize,
        || {
            SECTIONS.store(targets.sections, Ordering::Release);
            Ok(())
        },
    )?;
    #[cfg(target_arch = "x86_64")]
    let entry = menu as *const () as usize;
    #[cfg(target_arch = "aarch64")]
    let entry = menu_entry as *const () as usize;
    // SAFETY: the settings menu entry and the forwarded argument count were checked by locate.
    let hook = unsafe { Hook::install(targets.menu, entry, &MENU) }?;
    std::mem::forget(hook);
    Ok(targets.menu)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    #[test]
    fn native_submenu_paths_keep_their_remaining_segments() {
        assert_eq!(section_path(b"settings-logout"), None);
        assert_eq!(section_path(b"equicord-settings-x"), None);
        assert_eq!(section_path(b"equicord-settings-2"), Some((2, None)));
        assert_eq!(
            section_path(b"equicord-settings-3/appearance/theme"),
            Some((3, Some(b"appearance/theme".as_slice())))
        );
    }

    #[test]
    fn section_rows_keep_native_pages_and_logout_at_the_root() {
        extern "C" fn new(id: *const u8, len: usize, label: *const u8, bytes: usize) -> LeylineRow {
            let mut row = LeylineRow([0; super::super::LEYLINE_ROW_LIMIT]);
            // SAFETY: the fixture reserves 64 bytes for each string.
            unsafe {
                ptr::copy_nonoverlapping(id, row.0.as_mut_ptr(), len.min(64));
                ptr::copy_nonoverlapping(label, row.0.as_mut_ptr().add(64), bytes.min(64));
            }
            row
        }
        let layout = Leyline {
            row_new: new as *const () as usize,
            size: size_of::<LeylineRow>(),
            grow: 0,
            danger: 0,
            check: None,
            submenu_flag: Some(128),
            submenu_rows: None,
        };
        for selected in [None, Some(1), Some(2)] {
            let mut ids = [vec![0u8], vec![11, 17], vec![19, 255]];
            let mut sections: Vec<_> = ids
                .iter_mut()
                .enumerate()
                .map(|(i, pages)| Section {
                    title: usize::from(i == 1),
                    message: [MaybeUninit::uninit(); 4],
                    pages: RawVecMenuEntry {
                        cap: pages.capacity(),
                        ptr: pages.as_mut_ptr(),
                        len: pages.len(),
                    },
                })
                .collect();
            let mut opening = Opening {
                selected,
                groups: Vec::new(),
            };
            // SAFETY: the page vectors live through the render and own the listed bytes.
            unsafe { opening.filter(&mut sections) };
            let lengths: Vec<_> = sections.iter().map(|s| s.pages.len).collect();
            let tags = match selected {
                None => {
                    assert_eq!(lengths, [0, 0, 1]);
                    assert_eq!(ids[2][0], 255);
                    vec![4, 4, 5, 4, 90, 4, 91]
                }
                Some(1) => {
                    assert_eq!(lengths, [0, 2, 0]);
                    vec![4, 4, 11, 17, 4]
                }
                Some(_) => {
                    assert_eq!(lengths, [0, 0, 1]);
                    assert_eq!(ids[2][0], 19);
                    vec![4, 4, 4, 19]
                }
            };
            let mut data: Vec<_> = tags
                .into_iter()
                .map(|tag| {
                    let mut row = LeylineRow([0; super::super::LEYLINE_ROW_LIMIT]);
                    row.0[0] = tag;
                    if tag == 5 {
                        row.0[8] = 7;
                        row.0[9..16].copy_from_slice("Geräte".as_bytes());
                    }
                    row
                })
                .collect();
            let mut rows = RawVecMenuEntry {
                cap: data.capacity(),
                ptr: data.as_mut_ptr().cast(),
                len: data.len(),
            };
            // SAFETY: the fixture uses full rows and the constructor above.
            unsafe { opening.organize(&mut rows, &layout, 128) };
            let result = &data[..rows.len];
            if selected.is_none() {
                assert_eq!(rows.len, 6);
                for (i, row) in result[..3].iter().enumerate() {
                    assert!(row.0.starts_with(format!("{PREFIX}{i}").as_bytes()));
                    assert_eq!(row.0[128], 1);
                }
                assert_eq!(&result[1].0[64..71], "Geräte".as_bytes());
                assert_eq!([result[3].0[0], result[4].0[0], result[5].0[0]], [4, 91, 90]);
            } else {
                let pages: Vec<_> = result.iter().map(|row| row.0[0]).collect();
                assert_eq!(pages, if selected == Some(1) { vec![11, 17] } else { vec![19] });
            }
        }
    }

    #[test]
    fn logout_alone_does_not_create_a_section_and_unknown_layouts_stay_untouched() {
        let mut ids = vec![17u8, 25];
        let mut section = Section {
            title: 0,
            message: [MaybeUninit::uninit(); 4],
            pages: RawVecMenuEntry {
                cap: ids.capacity(),
                ptr: ids.as_mut_ptr(),
                len: ids.len(),
            },
        };
        let mut opening = Opening {
            selected: None,
            groups: Vec::new(),
        };
        // SAFETY: the backing vector stays allocated for both passes.
        unsafe {
            opening.filter(std::slice::from_mut(&mut section));
            assert!(opening.groups.is_empty());
            assert_eq!(section.pages.len, 2);
            assert_eq!(ids, [17, 25]);
            ids[0] = 255;
            section.pages.len = 1;
            opening.filter(std::slice::from_mut(&mut section));
        }
        assert_eq!(opening.groups.len(), 1);
        assert!(!opening.groups[0].visible);
    }

    #[test]
    fn locates_settings_menu_sections() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let targets = locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
            let mut pins = Pins::open(&image, "better_settings");
            pins.address("menu", targets.menu);
            pins.address("sections_call", targets.site);
            pins.address("sections", targets.sections);
            pins.pin("row_size", crate::utils::pins::Size(targets.row_size));
        }
    }
}

//! Finds and hooks the native expression picker on Apple silicon.

use std::{collections::BTreeSet, ops::ControlFlow};

use super::{Div, Image, Routes, arguments, one, references};
use crate::utils::{
    arguments::Abi,
    arm64::{self, Ins},
    flow::{self, Holder, Value},
    image::{Callees, Slots},
    ops::{Cond, Op, Target},
};

const ANY_ELEMENT: i64 = 32;
const CLICK_CAPTURE: usize = 48;
const CLICK_DEPTH: usize = 4;
const MAX_ISLANDS: usize = 4;

fn ins(image: &Image, at: usize) -> Option<Ins> {
    let word = image.read(at, 4)?.try_into().ok()?;
    Some(arm64::decode(u32::from_le_bytes(word), at))
}

/// The function a call lands in once the linker's branch islands are followed.
fn landing(image: &Image, mut target: usize) -> usize {
    for _ in 0..MAX_ISLANDS {
        match ins(image, target) {
            Some(Ins::B(next)) => target = next,
            _ => break,
        }
    }
    target
}

fn calls(image: &Image, function: usize) -> Vec<(usize, usize)> {
    image.branches_of(function, Callees::OUTSIDE_DIRECT)
}

/// The calls in `function` that write its own return value.
fn returned_calls(image: &Image, function: usize) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    if let Some((start, end)) = image.function_bounds(function) {
        flow::walk_with_output::<()>(image, start, end, |insn, state| {
            if let Op::Call(Target::Direct(target)) = insn.op
                && state.value(flow::output_register(Abi::Arm64)) == Value::Output
            {
                found.push((insn.at, target));
            }
            ControlFlow::Continue(())
        });
    }
    found
}

fn output_offset(value: Value) -> Option<i64> {
    match value {
        Value::Output => Some(0),
        Value::Offset {
            from: Holder::Output,
            offset,
        } => Some(offset),
        _ => None,
    }
}

/// Whether `target` moves the Div its first argument points to into an AnyElement: the element's vtable is the
/// third word written, and the vtable's type holds a whole Div.
fn converts_div(image: &Image, target: usize) -> bool {
    let Some((start, end)) = image.function_bounds(landing(image, target)) else {
        return false;
    };
    let last_word = size_of::<Div>() as i64 - 8;
    let mut reads_div = false;
    flow::walk_with_output(image, start, end, |insn, state| {
        match insn.op {
            // The pointer to the Div is lost to the walk when it sits out a thread local lookup in x9.
            Op::Load { mem, size: 8, .. } => reads_div |= mem.accessed() == last_word,
            Op::Store { mem, src, size: 8, .. } if output_offset(state.address(mem, 0)) == Some(16) => {
                if let Value::Address(vtable) = state.operand(src) {
                    let holds_div = image
                        .read_uint(vtable + 8, 8)
                        .is_some_and(|size| (size_of::<Div>()..=size_of::<Div>() + 512).contains(&size));
                    return ControlFlow::Break(reads_div && holds_div);
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    })
    .unwrap_or(false)
}

/// Whether `target` is `Div::child` for an AnyElement: it moves the 32 bytes its second argument points to and
/// returns the Div its first argument points to.
fn adds_any_element(image: &Image, target: usize) -> bool {
    let start = landing(image, target);
    let Some((start, end)) = image.function_bounds(start).filter(|&(from, _)| from == start) else {
        return false;
    };
    let moves_element = |callee| {
        let at = landing(image, callee);
        let pair = |word: usize| ins(image, at + word * 4);
        matches!(
            (pair(0), pair(1), pair(2)),
            (
                Some(Ins::LoadPair { rt, rt2, rn: 0, offset: 0, size: 16, .. }),
                Some(Ins::StorePair { rt: high, rt2: low, rn: 8, offset: 0, size: 16, .. }),
                Some(Ins::Ret),
            ) if (rt, rt2) == (high, low)
        )
    };
    let last_word = size_of::<Div>() as i64 - 8;
    let mut called = false;
    let mut moved = false;
    flow::walk_with_output(image, start, end, |insn, state| {
        match insn.op {
            Op::Call(Target::Direct(callee)) if !called => {
                called = true;
                moved = state.argument(0) == Value::Argument(1) && moves_element(callee);
            }
            Op::Store { mem, src, size: 8, .. } if output_offset(state.address(mem, 0)) == Some(last_word) => {
                let whole = state.operand(src)
                    == Value::Loaded {
                        from: Holder::Argument(0),
                        offset: last_word,
                        size: 8,
                    };
                return ControlFlow::Break(moved && whole);
            }
            _ => {}
        }
        ControlFlow::Continue(())
    })
    .unwrap_or(false)
}

/// The tab click handler nearest to `navigation`, by the vtable of its boxed closure.
fn locate_click(image: &Image, navigation: usize) -> Result<usize, String> {
    let mut seen = BTreeSet::from([navigation]);
    let mut level = vec![navigation];
    for _ in 0..CLICK_DEPTH {
        level = level
            .into_iter()
            .flat_map(|function| calls(image, function))
            .map(|(_, target)| landing(image, target))
            .filter(|&target| seen.insert(target))
            .collect();
        let handlers: BTreeSet<_> = level
            .iter()
            .filter_map(|&function| image.function_bounds(function))
            .flat_map(|(start, end)| flow::addresses(image, start, end))
            .filter_map(|(_, vtable)| click_handler(image, vtable))
            .collect();
        if !handlers.is_empty() {
            return one(handlers.into_iter(), "native expression tab click not unique");
        }
    }
    Err("native expression tab click unavailable".into())
}

fn click_handler(image: &Image, vtable: usize) -> Option<usize> {
    if image.read_uint(vtable + 8, 8)? != CLICK_CAPTURE || image.read_uint(vtable + 16, 8)? != 8 {
        return None;
    }
    let method = |slot: usize| image.slot(vtable + slot * 8, Slots::InImage);
    let (once, by_mut, by_ref) = (method(3)?, method(4)?, method(5)?);
    let callees = |function| {
        calls(image, function)
            .into_iter()
            .map(|(_, target)| landing(image, target))
            .collect::<BTreeSet<_>>()
    };
    (by_mut == by_ref
        && image.function_start(by_ref) == Some(by_ref)
        && (callees(once).contains(&by_ref) || !callees(once).is_disjoint(&callees(by_ref)))
        && arguments::forwards(image, by_ref, 4).is_ok())
    .then_some(by_ref)
}

/// Whether everything `root` itself writes through its return pointer fits an optional AnyElement.
fn returns_any_element(image: &Image, root: usize) -> bool {
    let Some((start, end)) = image.function_bounds(root) else {
        return false;
    };
    let mut writes = false;
    let outside = flow::walk_with_output(image, start, end, |insn, state| {
        if let Op::Store { mem, size, pair, .. } = insn.op
            && let Some(offset) = output_offset(state.address(mem, 0))
        {
            writes = true;
            let written = i64::from(size) * if pair.is_some() { 2 } else { 1 };
            if offset < 0 || offset + written > ANY_ELEMENT {
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    });
    writes && outside.is_none()
}

pub(super) fn locate(image: &Image) -> Result<Routes, String> {
    let functions = |marker: &[u8]| {
        references(image, marker)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect::<BTreeSet<_>>()
    };
    let callees = |function| {
        calls(image, function)
            .into_iter()
            .map(|(_, target)| target)
            .collect::<BTreeSet<_>>()
    };
    let caller = |function, reason| {
        one(
            image
                .call_refs(function)
                .into_iter()
                .filter_map(|site| Some((site, image.function_start(site)?))),
            reason,
        )
    };
    let append_after = |function, from: usize, reason| {
        one(
            calls(image, function)
                .into_iter()
                .filter(|&(site, target)| site > from && adds_any_element(image, target)),
            reason,
        )
    };

    let named = functions(b"expression-picker-nav");
    let refreshed = &functions(b"expression-picker-refresh-tab-bg") & &functions(b"expression-picker-refresh-tab-text");
    let nav = one(
        named.intersection(&refreshed).copied(),
        "refreshed expression navigation unavailable",
    )?;
    let tabs = one(
        returned_calls(image, nav)
            .into_iter()
            .filter(|&(_, target)| converts_div(image, target)),
        "refreshed expression navigation Div conversion unavailable",
    )?;
    let stock_click = locate_click(image, nav)?;
    let (_, wrapper) = caller(nav, "expression tab caller unavailable")?;
    let (panel_fn, anchor) = one(
        references(image, b"expression-picker-panel")
            .into_iter()
            .filter_map(|site| {
                let start = image.function_start(site)?;
                (start == wrapper || callees(start).contains(&wrapper)).then_some((start, site))
            }),
        "composer expression panel unavailable",
    )?;
    let panel = append_after(panel_fn, anchor, "expression panel content wrapper unavailable")?;

    let categories = functions(b"expression-picker-tabsExpression Picker Categories");
    let (compact_nav, compact_tabs) = one(
        named
            .iter()
            .filter(|&&entry| entry != nav && categories.contains(&entry))
            .filter_map(|&entry| {
                let conversion = calls(image, entry).into_iter().filter(|&(_, target)| target == tabs.1);
                Some((entry, one(conversion, "").ok()?))
            }),
        "compact expression navigation unavailable",
    )?;
    let compact_click = locate_click(image, compact_nav)?;
    let (compact_site, compact_fn) = caller(compact_nav, "compact expression panel unavailable")?;
    let compact_panel = append_after(compact_fn, compact_site, "compact expression panel append unavailable")?;

    let (_, root_fn) = caller(compact_fn, "expression picker root unavailable")?;
    if !callees(root_fn).contains(&panel_fn) {
        return Err("expression picker root does not render both layouts".into());
    }
    if !returns_any_element(image, root_fn) {
        return Err("expression picker root returns an unsupported element".into());
    }
    arguments::forwards(image, root_fn, 4).map_err(|err| err.describe("root"))?;
    let (root_site, _) = caller(root_fn, "expression picker root caller unavailable")?;
    Ok(Routes {
        tabs,
        panel,
        nested: true,
        root: (root_site, root_fn),
        stock_click,
        compact_tabs,
        compact_panel,
        compact_click,
    })
}

/// The emoji view, which draws its own navigation in Leyline.
struct EmojiView {
    /// The call that fills the tab row, and the function it calls.
    row: (usize, usize),
    /// The picker's own number for its GIF tab.
    gifs: u64,
}

/// The number the picker compares its tab with before it names the GIF panel.
fn gif_tab(image: &Image) -> Result<u64, String> {
    let label = references(image, b"gif-picker-tab-panel");
    let numbers: BTreeSet<_> = label
        .into_iter()
        .filter_map(|site| {
            let (start, end) = image.function_bounds(site)?;
            let mut nearest = None;
            flow::walk::<()>(image, start, end, |insn, state| {
                if let Op::Branch(target) = insn.op
                    && target <= site
                    && let Some(test) = state.test(insn)
                    && test.cond == Cond::Equal
                    && let Value::Constant(number) = test.rhs
                {
                    nearest = nearest.max(Some((target, number)));
                }
                ControlFlow::Continue(())
            });
            nearest.map(|(_, number)| number)
        })
        .collect();
    one(numbers.into_iter(), "GIF tab number unavailable")
}

/// Whether `click` updates the weak entity 16 bytes into its capture, with the window and app it was given.
fn updates_captured_view(image: &Image, click: usize) -> bool {
    let Some((start, end)) = image.function_bounds(click) else {
        return false;
    };
    flow::walk(image, start, end, |insn, state| {
        if !matches!(insn.op, Op::Call(_)) {
            return ControlFlow::Continue(());
        }
        ControlFlow::Break(
            state.argument(0)
                == Value::Offset {
                    from: Holder::Argument(0),
                    offset: 16,
                }
                && state.argument(1) == Value::Argument(2)
                && state.argument(2) == Value::Argument(3),
        )
    })
    .unwrap_or(false)
}

fn locate_emoji_view(image: &Image, routes: &Routes) -> Result<EmojiView, String> {
    let functions = |marker: &[u8]| {
        references(image, marker)
            .into_iter()
            .filter_map(|site| image.function_start(site))
            .collect::<BTreeSet<_>>()
    };
    let nav = one(
        (&functions(b"expression-picker-nav") & &functions(b"picker-tabsexpression-picker-tabs")).into_iter(),
        "emoji view navigation unavailable",
    )?;
    let (start, end) = image
        .function_bounds(nav)
        .ok_or("emoji view navigation bounds missing")?;
    let mut rows = BTreeSet::new();
    flow::walk::<()>(image, start, end, |insn, state| {
        if let Op::Call(_) = insn.op
            && let Value::Returned(Some(row)) = state.argument(1)
        {
            rows.insert(row);
        }
        ControlFlow::Continue(())
    });
    let row = one(
        calls(image, nav)
            .into_iter()
            .filter(|(_, target)| rows.contains(target)),
        "emoji view tab row unavailable",
    )?;
    arguments::forwards(image, row.1, 2).map_err(|err| err.describe("emoji view tab row"))?;
    if !updates_captured_view(image, routes.stock_click) {
        return Err("expression tab click does not update its captured view".into());
    }
    Ok(EmojiView {
        row,
        gifs: gif_tab(image)?,
    })
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) use hooks::install;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod hooks {
    use std::{
        cell::Cell,
        ffi::c_void,
        sync::{OnceLock, atomic::Ordering::Relaxed},
    };

    use super::super::{
        ACTIVE, COMPACT_CLICK, COMPACT_GRID_WIDTH, Div, GRID_WIDTH, Gpui, HOVERED, Hook, Image, OPEN, READY, Routes,
        SLOT, STOCK_CLICK, StockClick, TRACE_PICKER, add_tab, extensions, gpui, in_picker, on_click, on_compact_click,
        on_stock_click, panel_content, redraw_on_app, replace_direct_call, selected_entry, tab, trace_picker,
    };
    use crate::plugin_api::message_decorations;

    /// GPUI's AnyElement. It and a Div are over 16 bytes, so both are returned through x8 as in the native code.
    #[repr(C)]
    struct AnyElement([u64; 4]);

    type Root = unsafe extern "C-unwind" fn(usize, usize, *mut c_void, *const *mut c_void) -> AnyElement;
    type Tabs = unsafe extern "C-unwind" fn(*mut Div) -> AnyElement;
    type Panel = unsafe extern "C-unwind" fn(*mut Div, *mut [u64; 4]) -> Div;
    type EmojiRow = unsafe extern "C-unwind" fn(usize, *const c_void) -> usize;

    static ROOT: OnceLock<Root> = OnceLock::new();
    static TABS: OnceLock<Tabs> = OnceLock::new();
    static COMPACT_TABS: OnceLock<Tabs> = OnceLock::new();
    static PANEL: OnceLock<Panel> = OnceLock::new();
    static COMPACT_PANEL: OnceLock<Panel> = OnceLock::new();
    static EMOJI_ROW: OnceLock<EmojiRow> = OnceLock::new();
    static GIF_TAB: OnceLock<u64> = OnceLock::new();

    thread_local! {
        /// The context the picker was last drawn in. Its view owns the emoji view, so it is alive while a tab in
        /// there is drawn or clicked.
        static PICKER: Cell<Option<PickerContext>> = const { Cell::new(None) };
    }

    #[derive(Clone, Copy)]
    #[repr(C)]
    struct PickerContext {
        app: *mut c_void,
        view: [usize; 4],
    }

    /// What the picker's own tab click captures.
    #[repr(C)]
    struct TabCapture {
        tab: u64,
        index: u64,
        view: [usize; 4],
    }

    unsafe extern "C-unwind" fn render_root(
        view: usize,
        input: usize,
        window: *mut c_void,
        context: *const *mut c_void,
    ) -> AnyElement {
        let original = ROOT.get().expect("expression root installed before use");
        // SAFETY: a GPUI context is its app followed by the weak entity of the view being rendered.
        PICKER.set(Some(unsafe { context.cast::<PickerContext>().read() }));
        // SAFETY: the native arguments are forwarded unchanged.
        unsafe { in_picker(window, context, || original(view, input, window, context)) }
    }

    unsafe fn convert(original: &OnceLock<Tabs>, row: *mut Div) -> AnyElement {
        let original = original.get().expect("expression tab conversion installed before use");
        // SAFETY: the native conversion consumes one Div, the navigation or the one that took it over.
        unsafe {
            let mut tabs = add_tab(row);
            original(tabs.as_mut().map_or(row, std::ptr::from_mut))
        }
    }

    unsafe extern "C-unwind" fn render_tabs(row: *mut Div) -> AnyElement {
        // SAFETY: the call site passes its completed navigation.
        unsafe { convert(&TABS, row) }
    }

    unsafe extern "C-unwind" fn render_compact_tabs(row: *mut Div) -> AnyElement {
        // SAFETY: the call site passes its completed navigation.
        unsafe { convert(&COMPACT_TABS, row) }
    }

    unsafe extern "C-unwind" fn render_panel(parent: *mut Div, child: *mut [u64; 4]) -> Div {
        trace_picker(4, "content");
        let original = PANEL.get().expect("expression panel installed before use");
        // SAFETY: the native append consumes one AnyElement, the stock content or the one that took it over.
        unsafe {
            let mut content = panel_content(child, GRID_WIDTH);
            original(parent, content.as_mut().map_or(child, std::ptr::from_mut))
        }
    }

    unsafe extern "C-unwind" fn render_compact_panel(parent: *mut Div, child: *mut [u64; 4]) -> Div {
        trace_picker(8, "compact content");
        let original = COMPACT_PANEL
            .get()
            .expect("compact expression panel installed before use");
        // SAFETY: the native append consumes one AnyElement, the stock content or the one that took it over.
        unsafe {
            let mut content = panel_content(child, COMPACT_GRID_WIDTH);
            original(parent, content.as_mut().map_or(child, std::ptr::from_mut))
        }
    }

    unsafe extern "C-unwind" fn render_emoji_tabs(row: usize, tabs: *const c_void) -> usize {
        trace_picker(16, "emoji navigation");
        let original = EMOJI_ROW.get().expect("emoji view tab row installed before use");
        // SAFETY: the native arguments are forwarded unchanged.
        let row = unsafe { original(row, tabs) };
        if !READY.load(Relaxed) || !extensions::has_visible_slot(SLOT) || !gpui::is_ready() {
            return row;
        }
        // The emoji view only shows once the plugin's tab has been left.
        ACTIVE.store(false, Relaxed);
        message_decorations::append_drawn(row, emoji_tab)
    }

    fn emoji_tab(g: &Gpui) -> Div {
        let Some(entry) = selected_entry() else { return g.div() };
        let app = PICKER.get().map_or(std::ptr::null_mut(), |context| context.app);
        g.attach_window_click(tab(g, &entry, false, app), OPEN, open_from_emoji)
    }

    /// Opens the plugin's tab over the GIF tab, since the emoji view has no panel to put it in.
    fn open_from_emoji(action: &'static str, window: *mut c_void, app: *mut c_void) {
        let (Some(PickerContext { view, .. }), Some(&gifs)) = (PICKER.get(), GIF_TAB.get()) else {
            return;
        };
        let capture = TabCapture {
            tab: gifs,
            index: 0,
            view,
        };
        let event = [0usize; 16];
        HOVERED.store(0, Relaxed);
        // SAFETY: locate matched the handler to this capture. It only borrows it, and does not read the event.
        unsafe {
            let select = std::mem::transmute::<usize, StockClick>(STOCK_CLICK.load(Relaxed));
            select(
                &raw const capture as usize,
                event.as_ptr() as usize,
                window as usize,
                app,
            );
        }
        on_click(action);
        redraw_on_app(app);
    }

    /// Points the call at `site` to `detour`, once the function it called is kept in `original`.
    ///
    /// # Safety
    /// `T` is the type of the function at `target`, and `detour` has it too.
    unsafe fn replace<T: Copy>(
        image: &Image,
        (site, target): (usize, usize),
        detour: *const (),
        original: &OnceLock<T>,
    ) -> Result<(), String> {
        const { assert!(size_of::<T>() == size_of::<usize>()) };
        replace_direct_call(image, site, target, detour as usize, || {
            // SAFETY: the caller vouches for the type, and a function pointer is one word.
            let function = unsafe { std::mem::transmute_copy::<usize, T>(&target) };
            original
                .set(function)
                .map_err(|_| "expression picker already installed")
        })?;
        Ok(())
    }

    pub(in super::super) fn install(image: &Image) -> Result<Routes, String> {
        let routes = super::locate(image)?;
        // This reads the click handler, so it has to come before the hook that rewrites it.
        let emoji = super::locate_emoji_view(image, &routes);
        // SAFETY: locate matched each target to the type of its original and detour. The detours only forward
        // until READY is set.
        unsafe {
            replace(image, routes.tabs, render_tabs as *const (), &TABS)?;
            replace(image, routes.panel, render_panel as *const (), &PANEL)?;
            replace(
                image,
                routes.compact_tabs,
                render_compact_tabs as *const (),
                &COMPACT_TABS,
            )?;
            replace(
                image,
                routes.compact_panel,
                render_compact_panel as *const (),
                &COMPACT_PANEL,
            )?;
            replace(image, routes.root, render_root as *const (), &ROOT)?;
            Hook::install(routes.stock_click, on_stock_click as *const () as usize, &STOCK_CLICK)?;
            Hook::install(
                routes.compact_click,
                on_compact_click as *const () as usize,
                &COMPACT_CLICK,
            )?;
        }
        match emoji {
            Ok(emoji) => {
                let _ = GIF_TAB.set(emoji.gifs);
                // SAFETY: locate matched the row to a function of two words that returns one.
                unsafe { replace(image, emoji.row, render_emoji_tabs as *const (), &EMOJI_ROW)? };
                crate::log(&format!(
                    "expression_picker: emoji view tabs at {:#x}",
                    emoji.row.0 - image.base
                ));
            }
            Err(error) => crate::log(&format!("expression_picker: no plugin tab in the emoji view: {error}")),
        }
        TRACE_PICKER.store(std::env::var_os("EQUICORD_TRACE_PICKER").is_some(), Relaxed);
        READY.store(true, Relaxed);
        Ok(routes)
    }
}

#[cfg(test)]
#[test]
fn locates_the_picker_on_apple_silicon() {
    use crate::utils::{image::testing::load, pins::Pins};

    let Some((_memory, image)) = load("EQUICORD_TEST_MACHO") else {
        return;
    };
    let routes = locate(&image).expect("expression picker");
    let mut pins = Pins::open(&image, "expression_picker");
    pins.address("tabs", routes.tabs.0);
    pins.address("panel", routes.panel.0);
    pins.address("root", routes.root.0);
    pins.address("stock_click", routes.stock_click);
    pins.address("compact_tabs", routes.compact_tabs.0);
    pins.address("compact_panel", routes.compact_panel.0);
    pins.address("compact_click", routes.compact_click);
    let emoji = locate_emoji_view(&image, &routes).expect("emoji view");
    pins.address("emoji_row", emoji.row.0);
    assert_eq!(emoji.gifs, 3);
}

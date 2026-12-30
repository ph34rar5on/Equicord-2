use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use iced_x86::{Mnemonic, Register};

use crate::components::gpui::surface_hooks;
use crate::patches::locate::{functions_referencing, x86_code, x86_entry};
use crate::utils::flow::{self, Value};
use crate::utils::hook;
use crate::utils::image::{Callees, Image, Slots};

struct Sites {
    blur: usize,
    append: usize,
    tiles: [usize; 2],
    paint: usize,
    filter: usize,
    radius: usize,
}

fn locate(image: &Image) -> Result<Sites, String> {
    let refs = |label: &[u8]| image.find(label).into_iter().flat_map(|at| image.lea_refs(at));
    let mut setters = Vec::new();
    for (label, amount) in [(b"blur(4px)".as_slice(), 4_f32), (b"blur(16px)", 16_f32)] {
        for site in refs(label) {
            let Some(start) = image.function_start(site) else {
                continue;
            };
            let body = x86_code(image, start, site);
            let Some(i) = body.iter().rposition(|ins| ins.mnemonic() == Mnemonic::Call) else {
                continue;
            };
            if i >= 2
                && body[i - 2].mnemonic() == Mnemonic::Movss
                && body[i - 2].op0_register() == Register::XMM1
                && body[i - 2].is_ip_rel_memory_operand()
                && image.read_uint(body[i - 2].ip_rel_memory_address() as usize, 4) == Some(amount.to_bits() as usize)
                && body[i - 1].op0_register() == Register::RCX
                && body[i - 1].op1_register() == Register::RAX
                && let Some(target) = image.branch_target(&body[i], Slots::InImage)
            {
                setters.push((target, amount));
            }
        }
    }
    let [(blur, 4.0), (other, 16.0)] = setters[..] else {
        return Err("missing blur examples".into());
    };
    if blur != other {
        return Err("blur examples disagree".into());
    }
    let covers = functions_referencing(image, b"spoiler-cover")
        .into_iter()
        .filter(|&func| image.callees(func, Callees::CALLS).contains(&blur))
        .collect::<BTreeSet<_>>();
    let mut tiles = Vec::new();
    for site in refs(b"mosaic-item-hover") {
        let Some((start, end)) = image.function_bounds(site) else {
            continue;
        };
        if !covers.contains(&start) && !image.callees(start, Callees::CALLS).iter().any(|f| covers.contains(f)) {
            continue;
        }
        let code = x86_code(image, site, end);
        for seq in code
            .windows(3)
            .filter(|seq| seq[2].mnemonic() == Mnemonic::Call)
            .take(4)
        {
            if seq[0].mnemonic() == Mnemonic::Mov
                && seq[0].op0_register() == Register::RCX
                && seq[1].mnemonic() == Mnemonic::Mov
                && seq[1].op0_register() == Register::RDX
                && seq[1].op1_register() == Register::RAX
                && let Some(target) = image.branch_target(&seq[2], Slots::InImage)
            {
                tiles.push((seq[2].ip() as usize, target));
            }
        }
    }
    tiles.sort_unstable();
    let [(first, append), (second, other)] = tiles[..] else {
        return Err(format!("found {} media tiles", tiles.len()));
    };
    if append != other || first == second {
        return Err("media tiles disagree".into());
    }
    let mut filters = BTreeSet::new();
    for owner in functions_referencing(image, b"mana_gpui::components::render_effects::Effected") {
        for func in image.callees(owner, Callees::CALLS) {
            for (site, target) in image.branches_of(func, Callees::CALLS) {
                let loads = x86_code(image, target, target + 224)
                    .into_iter()
                    .filter(|ins| {
                        ins.memory_base() == Register::R8
                            && matches!(ins.mnemonic(), Mnemonic::Movss | Mnemonic::Movsd)
                            && ins.op0_register().is_xmm()
                    })
                    .map(|ins| (ins.mnemonic(), ins.memory_displacement64() as usize))
                    .collect::<Vec<_>>();
                if let [
                    (Mnemonic::Movss, a),
                    (Mnemonic::Movss, b),
                    (Mnemonic::Movsd, c),
                    (Mnemonic::Movss, d),
                    ..,
                ] = loads[..]
                    && a < 256
                    && b == a + 4
                    && c == a + 8
                    && d == a + 16
                {
                    filters.insert((site, target, b));
                }
            }
        }
    }
    let [(paint, filter, radius)] = filters.into_iter().collect::<Vec<_>>()[..] else {
        return Err("effect paint call not unique".into());
    };
    let (start, end) = image.function_bounds(paint).ok_or("effect paint caller missing")?;
    let args = flow::walk(image, start, end, |ins, state| {
        if ins.at != paint {
            return ControlFlow::Continue(());
        }
        ControlFlow::Break([
            state.argument(0),
            state.argument(1),
            state.argument(2),
            state.argument(3),
        ])
    });
    if !matches!(
        args,
        Some([Value::Argument(6), Value::Argument(3), Value::Stack(_), Value::Stack(_)])
    ) {
        return Err("unverified effect arguments".into());
    }
    Ok(Sites {
        blur: x86_entry(image, blur, 2)?,
        append: x86_entry(image, append, 2)?,
        tiles: [first, second],
        paint,
        filter: x86_entry(image, filter, 4)?,
        radius,
    })
}

static SITES: OnceLock<Sites> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);
const TILE_BLUR: f32 = f32::from_bits(10_f32.to_bits() + 1);

#[derive(Default)]
struct Hover {
    window: usize,
    point: Option<[f32; 2]>,
    tiles: Vec<Tile>,
}

struct Tile {
    bounds: [f32; 4],
    changed: Instant,
    from: f32,
    hovered: bool,
}

impl Tile {
    fn contains(&self, point: Option<[f32; 2]>) -> bool {
        let [x, y, w, h] = self.bounds;
        point.is_some_and(|[px, py]| (x..x + w).contains(&px) && (y..y + h).contains(&py))
    }

    fn blur_factor(&self, now: Instant) -> f32 {
        let elapsed = now.duration_since(self.changed).as_secs_f32() / 0.2;
        let target = if self.hovered { 0.0 } else { 1.0 };
        if elapsed >= 1.0 || self.from == target {
            return target;
        }
        let mut t = elapsed;
        for _ in 0..5 {
            let x = t * (0.75 + t * (t - 0.75));
            t = (t - (x - elapsed) / (0.75 + t * (3.0 * t - 1.5))).clamp(0.0, 1.0);
        }
        let ease = t * (0.3 + t * (2.4 - 1.7 * t));
        self.from + (target - self.from) * ease
    }

    fn update(&mut self, point: Option<[f32; 2]>, now: Instant) -> bool {
        let hovered = self.contains(point);
        if hovered == self.hovered {
            return false;
        }
        self.from = self.blur_factor(now);
        self.changed = now;
        self.hovered = hovered;
        true
    }
}

thread_local! {
    static HOVER: RefCell<Hover> = RefCell::default();
}

pub(crate) fn pointer(window: usize, point: Option<[f32; 2]>) {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    let redraw = HOVER.with_borrow_mut(|state| {
        if state.window != window {
            state.window = window;
            state.tiles.clear();
        }
        state.point = point;
        let now = Instant::now();
        let mut changed = false;
        for tile in &mut state.tiles {
            changed |= tile.update(point, now);
        }
        changed
    });
    if redraw {
        surface_hooks::redraw_surfaces();
    }
}

extern "C-unwind" fn append(parent: usize, child: usize) -> usize {
    let sites = SITES.get().unwrap();
    // SAFETY: both tile calls pass a pair of Leyline handles and return the parent.
    let original: extern "C-unwind" fn(usize, usize) -> usize = unsafe { std::mem::transmute(sites.append) };
    let parent = original(parent, child);
    if !READY.load(Ordering::Acquire) || super::active_blur() == 0.0 {
        return parent;
    }
    // SAFETY: the two effect examples pass the owned builder in RCX and pixels in XMM1.
    let blur: extern "C-unwind" fn(usize, f32) -> usize = unsafe { std::mem::transmute(sites.blur) };
    blur(parent, TILE_BLUR)
}

unsafe extern "C-unwind" fn paint(window: usize, bounds: *const [f32; 4], params: *mut u8, draw: usize) -> usize {
    let sites = SITES.get().unwrap();
    // SAFETY: the filter loads the second scalar from its caller's stack parameters.
    let radius = unsafe { params.add(sites.radius).cast::<f32>() };
    if READY.load(Ordering::Acquire) && unsafe { radius.read_unaligned() } == TILE_BLUR {
        // SAFETY: the filter receives the GPUI origin and size in RDX.
        let bounds = unsafe { bounds.read_unaligned() };
        let (factor, animating) = HOVER.with_borrow_mut(|state| {
            if state.window != window {
                *state = Hover {
                    window,
                    ..Default::default()
                };
            }
            let now = Instant::now();
            let point = state.point;
            let tile = if let Some(i) = state.tiles.iter().position(|t| t.bounds == bounds) {
                state.tiles.remove(i)
            } else {
                if state.tiles.len() >= 128 {
                    state.tiles.remove(0);
                }
                Tile {
                    bounds,
                    changed: now,
                    from: 1.0,
                    hovered: false,
                }
            };
            state.tiles.push(tile);
            let tile = state.tiles.last_mut().unwrap();
            tile.update(point, now);
            let factor = tile.blur_factor(now);
            (factor, factor != if tile.hovered { 0.0 } else { 1.0 })
        });
        if animating {
            surface_hooks::redraw_surfaces();
        }
        // SAFETY: only the tagged wrapper's local paint parameters are changed.
        unsafe { radius.write_unaligned(super::active_blur() * factor) };
    }
    // SAFETY: this call forwards the original filter's four arguments unchanged.
    let original: unsafe extern "C-unwind" fn(usize, *const [f32; 4], *mut u8, usize) -> usize =
        unsafe { std::mem::transmute(sites.filter) };
    unsafe { original(window, bounds, params, draw) }
}

pub(super) fn install(image: &Image) -> Result<(), String> {
    if !surface_hooks::uses_native_collapse_hover() {
        return Err("window pointer unavailable".into());
    }
    SITES.set(locate(image)?).map_err(|_| "media sites already set")?;
    let sites = SITES.get().unwrap();
    hook::replace_direct_call(image, sites.paint, sites.filter, paint as *const () as usize, || Ok(()))?;
    for site in sites.tiles {
        hook::replace_direct_call(image, site, sites.append, append as *const () as usize, || Ok(()))?;
    }
    READY.store(true, Ordering::Release);
    crate::plugins::natives::register("mediaHoverBlur", |_| Ok(true.into()));
    Ok(())
}

#[test]
fn native_blur_changes_only_the_tagged_tile() {
    use crate::api::settings_model;
    extern "C-unwind" fn add(parent: usize, child: usize) -> usize {
        parent + child
    }
    extern "C-unwind" fn set_radius(parent: usize, radius: f32) -> usize {
        assert_eq!(parent, 42);
        radius.to_bits() as usize
    }
    extern "C-unwind" fn draw(window: usize, _: *const [f32; 4], _: *mut u8, callback: usize) -> usize {
        assert_eq!(window, 5);
        callback
    }
    let _lock = settings_model::tests::LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert!(
        SITES
            .set(Sites {
                blur: set_radius as *const () as usize,
                append: add as *const () as usize,
                tiles: [0; 2],
                paint: 0,
                filter: draw as *const () as usize,
                radius: 4,
            })
            .is_ok()
    );
    let enabled = "plugins.BlurNSFW.enabled";
    let all = "plugins.BlurNSFW.blurAllChannels";
    let amount = "plugins.BlurNSFW.blurAmount";
    let saved = [enabled, all, amount].map(|key| (key, settings_model::value(key)));
    settings_model::set(enabled, true);
    settings_model::set(all, true);
    settings_model::put(amount, 6.5.into());
    assert_eq!(append(40, 2), 42);
    READY.store(true, Ordering::Release);
    let tag = f32::from_bits(append(40, 2) as u32);
    assert_eq!(tag, TILE_BLUR);
    for (before, after) in [(tag, 6.5), (10.0, 10.0), (16.0, 16.0), (0.0, 0.0)] {
        let mut effect = [1.0_f32, before, 1.0];
        // SAFETY: the test filter borrows these bounds and three scalars only for the call.
        let result = unsafe { paint(5, &[1.0, 2.0, 3.0, 4.0], effect.as_mut_ptr().cast(), 99) };
        assert_eq!(result, 99);
        assert_eq!(effect, [1.0, after, 1.0]);
    }
    settings_model::put(amount, 0.into());
    assert_eq!(append(40, 2), 42);
    READY.store(false, Ordering::Release);
    for (key, value) in saved {
        if let Some(value) = value {
            settings_model::put(key, value);
        } else {
            settings_model::remove(key);
        }
    }
}

#[test]
fn hover_reverses_mid_transition_and_restores_the_radius() {
    use std::time::Duration;
    let now = Instant::now();
    let mut tile = Tile {
        bounds: [5.0, 10.0, 20.0, 8.0],
        changed: now,
        from: 1.0,
        hovered: false,
    };
    assert!(!tile.update(Some([25.0, 11.0]), now));
    assert!(tile.update(Some([6.0, 11.0]), now));
    let half = now + Duration::from_millis(100);
    let factor = tile.blur_factor(half);
    assert!((factor - 0.1976).abs() < 0.001);
    assert!(tile.update(None, half));
    assert_eq!(factor, tile.blur_factor(half));
    let end = half + Duration::from_millis(200);
    assert_eq!(tile.blur_factor(end), 1.0);
    assert!(tile.update(Some([5.0, 10.0]), end));
    assert_eq!(tile.blur_factor(end + Duration::from_millis(200)), 0.0);
}

#[test]
fn locates_media_effects() {
    use crate::utils::pins::{Address, Pins};
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let sites = locate(&image).unwrap();
    let mut pins = Pins::open(&image, "blur_nsfw_media");
    for (key, address) in [
        ("blur", sites.blur),
        ("append", sites.append),
        ("first_tile", sites.tiles[0]),
        ("second_tile", sites.tiles[1]),
        ("paint", sites.paint),
        ("filter", sites.filter),
    ] {
        pins.pin(key, Address(address - image.base));
    }
    pins.pin("radius_offset", crate::utils::pins::Offset(sites.radius));
}

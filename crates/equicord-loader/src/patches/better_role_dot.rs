use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use super::clickable_roles::{ROLE_DOT, make_clickable};
use super::declared::{self, Patched, Site};
use super::locate::functions_referencing;
use crate::api::settings_model;
use crate::plugin_api::extensions;
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Test, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Cond, Op};

static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static MEMBER: AtomicUsize = AtomicUsize::new(0);
static STYLES: OnceLock<Mutex<Patched>> = OnceLock::new();
const ENABLED: &str = "plugins.BetterRoleDot.enabled";
const BOTH: &str = "plugins.BetterRoleDot.bothStyles";

#[cfg(target_arch = "x86_64")]
fn member_dot_builder(image: &Image, push: usize) -> Result<usize, String> {
    use crate::utils::image::Slots;
    use crate::utils::ops::Target;
    let mut parents = std::collections::BTreeSet::new();
    for (row, _) in super::force_owner_crown::member_row_calls(image)? {
        for caller in image.callees(row, Callees::CODE_CALLS) {
            parents.insert(caller);
            if image.function_bounds(caller).is_some_and(|(s, e)| e - s < 128) {
                parents.extend(image.callees(caller, Callees::CODE_CALLS));
            }
        }
    }
    let mut candidates = std::collections::BTreeMap::new();
    for parent in parents {
        let Some((start, end)) = image.function_bounds(parent) else {
            continue;
        };
        let mut color = None;
        let mut role = false;
        flow::walk::<()>(image, start, end, |ins, state| {
            if let Op::Call(target) = ins.op {
                if let Value::Address(at) = state.argument(2)
                    && image.read(at, 4) == Some(b"role")
                    && state.argument(3) == Value::Constant(4)
                {
                    role = true;
                }
                if let Value::Offset {
                    from: Holder::Argument(1),
                    offset: 48,
                } = state.argument(0)
                {
                    color = match target {
                        Target::Direct(at) => Some(at),
                        Target::Slot(slot) => image.slot(slot, Slots::InCode),
                        _ => None,
                    };
                }
            }
            ControlFlow::Continue(())
        });
        if role && let Some(target) = color {
            *candidates.entry(target).or_insert(0) += 1;
        }
    }
    let [(target, count)] = candidates.into_iter().collect::<Vec<_>>()[..] else {
        return Err("member dot builder not unique".into());
    };
    if count < 2 || !image.callees(target, Callees::CODE_CALLS).contains(&push) {
        return Err(format!("unexpected member dot builder ({count} callers)"));
    }
    arguments::forwards(
        image,
        target,
        if matches!(arguments::abi(image), Ok(arguments::Abi::Win64)) {
            6
        } else {
            5
        },
    )
    .map_err(|err| err.describe("member role dot"))?;
    Ok(target)
}

fn styles(image: &Image, row: usize) -> Result<Patched, String> {
    let mut matches = [Vec::new(), Vec::new()];
    for outer in std::iter::once(row).chain(image.callees(row, Callees::CODE_CALLS)) {
        for wrapper in image.callees(outer, Callees::CODE_CALLS) {
            let Some((start, end)) = image.function_bounds(wrapper) else {
                continue;
            };
            if end - start > 200 {
                continue;
            }
            let [settings, selector] = image.callees(wrapper, Callees::CODE_CALLS)[..] else {
                continue;
            };
            let Some((start, end)) = image.function_bounds(selector) else {
                continue;
            };
            if end - start > 150 {
                continue;
            }
            let mut tests = Vec::new();
            let mut call = None;
            flow::walk_with_output::<()>(image, start, end, |ins, state| {
                if matches!(ins.op, Op::Call(_)) {
                    call = Some(ins.at);
                }
                if let Op::Branch(to) = ins.op
                    && let Some(test) = state.test(ins)
                {
                    tests.push((test, *ins, to));
                }
                ControlFlow::Continue(())
            });
            let [
                (
                    Test {
                        lhs: Value::Argument(1),
                        rhs: Value::Constant(1),
                        cond: Cond::NotEqual,
                        ..
                    },
                    _,
                    absent,
                ),
                (
                    Test {
                        lhs: Value::Argument(2),
                        rhs: Value::Constant(0),
                        cond: Cond::Equal,
                        ..
                    },
                    _,
                    empty,
                ),
                (
                    Test {
                        lhs:
                            Value::Loaded {
                                from: Holder::Argument(0),
                                offset,
                                size: 1,
                            },
                        rhs: Value::Constant(style @ 0..=1),
                        cond: Cond::NotEqual,
                        ..
                    },
                    gate,
                    skip,
                ),
            ] = tests[..]
            else {
                continue;
            };
            if absent > empty
                || absent <= gate.next()
                || skip != empty
                || gate.next() >= skip
                || skip >= end
                || (style == 0) != (outer == row)
            {
                continue;
            }
            if !call.is_some_and(|at| (gate.next()..absent).contains(&at)) {
                continue;
            }
            let Some(&convert) = image.callees(selector, Callees::CODE_CALLS).first() else {
                continue;
            };
            matches[style as usize].push((settings, convert, offset, gate.at, gate.len));
        }
    }
    let mut sites = Vec::new();
    let mut common = None;
    for mut candidates in matches {
        candidates.sort_unstable();
        candidates.dedup();
        let [(settings, convert, offset, addr, len)] = candidates[..] else {
            return Err(format!("role style selector not unique ({} matches)", candidates.len()));
        };
        if common
            .replace((settings, convert, offset))
            .is_some_and(|prev| prev != (settings, convert, offset))
        {
            return Err("role styles use different color settings".into());
        }
        let replace = match (image.arm64, len) {
            (true, 4) => crate::utils::arm64::NOP.to_le_bytes().to_vec(),
            (false, 2 | 6) => vec![0x90; len],
            _ => return Err("unexpected role style branch".into()),
        };
        let original = image.read(addr, len).ok_or("missing role style branch")?.to_vec();
        sites.push(Site {
            addr,
            original,
            replace,
        });
    }
    Ok(Patched {
        plugin: "BetterRoleDot".into(),
        sites,
        applied: false,
    })
}

fn apply(key: &str) {
    if !matches!(key, ENABLED | BOTH) {
        return;
    }
    let Some(styles) = STYLES.get() else { return };
    let mut styles = styles.lock().unwrap_or_else(|err| err.into_inner());
    let show = settings_model::get_or(ENABLED, false) && settings_model::get_or(BOTH, false);
    if let Err(err) = declared::write(&mut styles, show) {
        crate::log(&format!("BetterRoleDot: {err}"));
    }
}

fn locate(image: &Image, pill: usize) -> Result<usize, String> {
    let dots = functions_referencing(image, b"\x13role-pill-gradient-\xc0");
    if dots.len() != 1 {
        return Err(format!("expected one role dot, found {}", dots.len()));
    }
    let dot = *dots.first().unwrap();
    let site = image.only_caller(dot).ok_or("role dot call not unique")?;
    let (start, end) = image.function_bounds(site).ok_or("role dot caller missing")?;
    if start != pill {
        return Err("role dot outside profile role pill".into());
    }
    arguments::forwards(image, dot, 3).map_err(|err| err.describe("role dot"))?;
    let verified = flow::walk(image, start, end, |ins, state| {
        if ins.at != site {
            return ControlFlow::Continue(());
        }
        ControlFlow::Break(matches!(state.argument(0), Value::Returned(_)) && state.argument(2) == Value::Argument(2))
    });
    if verified != Some(true) {
        return Err("role dot does not receive the profile role".into());
    }
    Ok(dot)
}

#[cfg(target_arch = "x86_64")]
extern "C-unwind" fn member_dot(
    color: *const [f32; 4],
    stops: usize,
    count: usize,
    size: f32,
    draw: usize,
    context: usize,
) -> usize {
    // SAFETY: both role renderers pass their borrowed HSLA to this six-argument element builder.
    let original: extern "C-unwind" fn(*const [f32; 4], usize, usize, f32, usize, usize) -> usize =
        unsafe { std::mem::transmute(MEMBER.load(Ordering::Acquire)) };
    let mut dot = original(color, stops, count, size, draw, context);
    if dot == 0 || color.is_null() || !settings_model::get_or(ENABLED, false) {
        return dot;
    }
    // SAFETY: the borrowed color is live until the renderer returns.
    let [h, s, l, _] = unsafe { color.read_unaligned() };
    let rgb = crate::components::theme_engine::hsl_to_rgba_u32(h * 360.0, s, l, 255) >> 8;
    if let Some(native) = super::better_activities::native() {
        // SAFETY: the builder returns an owned leyline element.
        dot = unsafe { native.styled(dot, |style| style.put(style.layout.mouse_cursor, 5u8)) };
    }
    make_clickable(&mut dot, &ROLE_DOT, || [0, rgb as usize]);
    dot
}

extern "C-unwind" fn profile_dot(node: usize, gradient: usize, role: *const u64) -> usize {
    // SAFETY: install checks the three arguments and the profile pill's borrowed role pointer.
    let original: extern "C-unwind" fn(usize, usize, *const u64) -> usize =
        unsafe { std::mem::transmute(TRAMPOLINE.load(Ordering::Acquire)) };
    let mut dot = original(node, gradient, role);
    if dot == 0
        || role.is_null()
        || !settings_model::get_or(ENABLED, false)
        || !(settings_model::get_or("plugins.BetterRoleDot.copyRoleColorInProfilePopout", false)
            || settings_model::get_or(BOTH, false))
    {
        return dot;
    }
    let guild = extensions::live_context().guild_id;
    // SAFETY: the pill borrows the same role for its ID formatter, with the snowflake first.
    let role = unsafe { role.read() };
    if extensions::is_snowflake(guild) && extensions::is_snowflake(role) {
        if let Some(native) = super::better_activities::native() {
            // SAFETY: the profile pill passes ownership of its dot through this hook.
            dot = unsafe { native.styled(dot, |style| style.put(style.layout.mouse_cursor, 5u8)) };
        }
        make_clickable(&mut dot, &ROLE_DOT, || [guild as usize, role as usize]);
    }
    dot
}

pub(super) fn install(image: &Image, pill: usize, row: usize) -> Result<Hook, String> {
    #[cfg(target_arch = "x86_64")]
    if let Some(native) = super::better_activities::native()
        && let Err(err) = member_dot_builder(image, native.push_element).and_then(|target| {
            // SAFETY: member_dot_builder checks the color argument, forwarded slots and native element composition.
            unsafe { Hook::install(target, member_dot as *const () as usize, &MEMBER) }
        })
    {
        crate::log(&format!("BetterRoleDot: {err}"));
    }
    match styles(image, row) {
        Ok(patch) => {
            if STYLES.set(Mutex::new(patch)).is_ok() {
                settings_model::on_change(apply);
                apply(ENABLED);
            }
        }
        Err(err) => crate::log(&format!("BetterRoleDot: {err}")),
    }
    let dot = locate(image, pill)?;
    // SAFETY: locate verified the only call passes the element, gradient flag and role.
    unsafe { Hook::install(dot, profile_dot as *const () as usize, &TRAMPOLINE) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::image::testing::load;
    use crate::utils::pins::Pins;

    #[test]
    fn locates_role_style_branches() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = load(variable) else {
                continue;
            };
            let row = *functions_referencing(&image, b"member-group-host").first().unwrap();
            let mut pins = Pins::open(&image, "better_role_dot");
            #[cfg(target_arch = "x86_64")]
            if !image.arm64 {
                let native = crate::patches::better_activities::locate(&image).unwrap();
                pins.address(
                    "member_dot",
                    member_dot_builder(&image, native[0].push_element).unwrap(),
                );
            }
            let patch = styles(&image, row).unwrap_or_else(|err| panic!("{variable}: {err}"));
            for (site, key) in patch.sites.iter().zip(["name_style", "dot_style"]) {
                pins.address(key, site.addr);
                assert_eq!(site.original.len(), site.replace.len());
                assert_ne!(site.original, site.replace);
            }
            let pills = functions_referencing(&image, b"\rprofile-role-\xc0");
            assert_eq!(pills.len(), 1);
            let dot = locate(&image, *pills.first().unwrap()).unwrap_or_else(|err| panic!("{variable}: {err}"));
            pins.address("profile_dot", dot);
        }
    }
}

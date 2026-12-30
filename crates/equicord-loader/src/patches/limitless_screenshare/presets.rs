use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::api::settings_model;
use crate::components::gpui;
use crate::patches::gateway;
use crate::patches::locate::{functions_referencing, x86_entry};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::Image;
use crate::utils::ops::{Op, Target};

const FPS: [u32; 3] = [15, 30, 60];
const RESOLUTIONS: [u32; 5] = [480, 720, 1080, 1440, 0];

#[repr(C)]
#[derive(Clone, Copy)]
struct Choices<const N: usize> {
    context: [*const (); 4],
    start: usize,
    end: usize,
    values: [u32; N],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Menu {
    fps: Choices<3>,
    resolutions: Choices<5>,
}

fn locate(image: &Image) -> Result<usize, String> {
    let mut collectors = BTreeSet::new();
    for owner in functions_referencing(image, b"useStreamSettingsItems") {
        let Some((start, end)) = image.function_bounds(owner) else {
            continue;
        };
        flow::walk::<()>(image, start, end, |ins, state| {
            if let Op::Call(Target::Direct(target)) = ins.op
                && state.argument(0) == Value::Argument(0)
                && let Value::Stack(base) = state.argument(1)
                && image.callers(target) == [ins.at]
                && let Value::Static(sizes) = state.pointee(Value::Stack(base + 112))
                && RESOLUTIONS[..4]
                    .iter()
                    .enumerate()
                    .all(|(i, &size)| image.read_uint(sizes + i * 4, 4) == Some(size as usize))
                && [
                    (32, 0),
                    (40, 3),
                    (48, 15 | (30 << 32)),
                    (56, 60),
                    (96, 0),
                    (104, 5),
                    (128, 0),
                ]
                .into_iter()
                .all(|(offset, n)| state.pointee(Value::Stack(base + offset)) == Value::Constant(n))
                && [0, 8, 16, 24, 64, 72, 80, 88]
                    .into_iter()
                    .all(|offset| matches!(state.pointee(Value::Stack(base + offset)), Value::Stack(_)))
            {
                collectors.insert(target);
            }
            ControlFlow::Continue(())
        });
    }
    let [collector] = collectors.into_iter().collect::<Vec<_>>()[..] else {
        return Err("stream preset collector not unique".into());
    };
    let (start, end) = image
        .function_bounds(collector)
        .ok_or("missing stream preset collector")?;
    let mut candidates = BTreeSet::new();
    let mut output = BTreeSet::new();
    flow::walk::<()>(image, start, end, |ins, state| {
        if let Op::Store { mem, size, .. } = ins.op
            && mem.base.is_some_and(|base| state.value(base) == Value::Argument(0))
        {
            output.insert((mem.offset, size));
        }
        if let Op::Call(Target::Direct(target)) = ins.op
            && matches!(state.argument(0), Value::Stack(_))
            && state.argument(1) == Value::Argument(1)
            && image.callers(target) == [ins.at]
        {
            candidates.insert(target);
        }
        ControlFlow::Continue(())
    });
    if output != BTreeSet::from([(0, 16), (16, 8)]) {
        return Err("unknown stream preset vector".into());
    }
    let [target] = candidates.into_iter().collect::<Vec<_>>()[..] else {
        return Err("stream menu builder not unique".into());
    };
    let (start, end) = image.function_bounds(target).ok_or("missing stream menu builder")?;
    let mut fields = BTreeSet::new();
    let mut reserves = false;
    flow::walk::<()>(image, start, end, |ins, state| {
        if let Op::Load { mem, size: 8, .. } = ins.op
            && mem.base.is_some_and(|base| state.value(base) == Value::Argument(1))
        {
            fields.insert(mem.offset);
        }
        if let Op::Call(Target::Direct(_)) = ins.op
            && state.argument(0) == Value::Argument(0)
            && state.argument(1)
                == (Value::Loaded {
                    from: Holder::Argument(0),
                    offset: 16,
                    size: 8,
                })
            && state.argument(3) == Value::Constant(4)
            && state.argument(4) == Value::Constant(20)
        {
            reserves = true;
        }
        ControlFlow::Continue(())
    });
    if !reserves
        || ![0, 8, 16, 24, 40, 64, 72, 80, 88, 104]
            .iter()
            .all(|offset| fields.contains(offset))
    {
        return Err("unknown stream menu layout".into());
    }
    x86_entry(image, collector, 2)
}

fn presets(setting: Option<&serde_json::Value>, defaults: &[u32], min: u32) -> Option<Vec<u32>> {
    let Some(setting) = setting else {
        return Some(defaults.to_vec());
    };
    setting
        .as_array()?
        .iter()
        .map(|item| {
            let n = u32::try_from(item.get("value")?.as_u64()?).ok()?;
            (n >= min || (n == 0 && defaults.contains(&0))).then_some(n)
        })
        .collect()
}

fn batches(menu: Menu, mut fps: &[u32], mut resolutions: &[u32]) -> Vec<Menu> {
    let mut batches = Vec::new();
    while !fps.is_empty() || !resolutions.is_empty() {
        let mut batch = menu;
        batch.fps.end = fps.len().min(FPS.len());
        batch.fps.values[..batch.fps.end].copy_from_slice(&fps[..batch.fps.end]);
        fps = &fps[batch.fps.end..];
        batch.resolutions.end = if fps.is_empty() {
            resolutions.len().min(RESOLUTIONS.len())
        } else {
            0
        };
        batch.resolutions.values[..batch.resolutions.end].copy_from_slice(&resolutions[..batch.resolutions.end]);
        resolutions = &resolutions[batch.resolutions.end..];
        batches.push(batch);
    }
    batches
}

type Item = [std::mem::MaybeUninit<u32>; 5];

#[repr(C)]
struct Items {
    capacity: usize,
    data: *mut Item,
    len: usize,
}

impl Drop for Items {
    fn drop(&mut self) {
        if self.capacity != 0 {
            // SAFETY: These are Phoenix allocations of plain 20-byte menu entries with 4-byte alignment.
            unsafe { gateway::free(self.data as usize, self.capacity * size_of::<Item>()) };
        }
    }
}

static COLLECT: AtomicUsize = AtomicUsize::new(0);
type Collect = extern "C-unwind" fn(*const Menu) -> Items;

extern "C-unwind" fn collect(input: *const Menu) -> Items {
    // SAFETY: Hook publishes the collector trampoline before the detour. Win64 passes Items by hidden output pointer.
    let original: Collect = unsafe { std::mem::transmute(COLLECT.load(Ordering::Acquire)) };
    let replacement = std::panic::catch_unwind(|| {
        if input.is_null() || !settings_model::get("plugins.LimitlessScreenshare.enabled") {
            return None;
        }
        // SAFETY: The sole caller passes the two stack iterators verified by locate. Their captures live through collect.
        let menu = unsafe { *input };
        if menu.fps.values != FPS
            || menu.resolutions.values != RESOLUTIONS
            || menu.fps.start != 0
            || menu.fps.end != FPS.len()
            || menu.resolutions.start != 0
            || menu.resolutions.end != RESOLUTIONS.len()
        {
            return None;
        }
        settings_model::with_read(|settings| {
            let fps = presets(settings.get("plugins.LimitlessScreenshare.fpss"), &FPS, 1)?;
            let sizes = presets(
                settings.get("plugins.LimitlessScreenshare.resolutions"),
                &RESOLUTIONS,
                3,
            )?;
            if (fps == FPS && sizes == RESOLUTIONS) || sizes.last() != Some(&0) {
                return None;
            }
            Some(batches(menu, &fps, &sizes))
        })
    });
    let Ok(Some(batches)) = replacement else {
        return original(input);
    };
    if let [batch] = &batches[..] {
        return original(batch);
    }
    let capacity = batches.iter().map(|b| b.fps.end + b.resolutions.end).sum::<usize>();
    if gateway::allocator() == 0 {
        return original(input);
    }
    let data = gpui::allocate(align_of::<Item>(), capacity * size_of::<Item>()).cast::<Item>();
    if data.is_null() {
        return original(input);
    }
    let mut out = Items { capacity, data, len: 0 };
    for batch in batches {
        let items = original(&batch);
        if items.len != batch.fps.end + batch.resolutions.end || items.len > items.capacity || items.data.is_null() {
            return original(input);
        }
        // SAFETY: Each native batch owns a distinct array. Their combined length is the allocated capacity.
        unsafe { items.data.copy_to_nonoverlapping(data.add(out.len), items.len) };
        out.len += items.len;
    }
    out
}

pub fn install(image: &Image) -> String {
    let target = match locate(image) {
        Ok(target) => target,
        Err(e) => return format!("LimitlessScreenshare: {e}"),
    };
    // SAFETY: locate verifies the vector output, allocation layout and the two iterators at the only call site.
    match unsafe { Hook::install(target, collect as *const () as usize, &COLLECT) } {
        Ok(_) => format!(
            "LimitlessScreenshare: hooked stream presets at {:#x}",
            target - image.base
        ),
        Err(e) => format!("LimitlessScreenshare: preset hook failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn locates_stream_presets() {
        use crate::utils::pins::{Address, Pins};
        let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
            return;
        };
        let target = locate(&image).unwrap();
        Pins::open(&image, "stream_presets").pin("collect", Some(Address(target - image.base)));
    }

    #[test]
    fn keeps_all_choices_in_native_order() {
        assert_eq!(size_of::<Menu>(), 136);
        let menu = Menu {
            fps: Choices {
                context: [std::ptr::null(); 4],
                start: 0,
                end: 3,
                values: FPS,
            },
            resolutions: Choices {
                context: [std::ptr::null(); 4],
                start: 0,
                end: 5,
                values: RESOLUTIONS,
            },
        };
        let fps = [1, 15, 30, 45, 60, 90, 120];
        let sizes = [3, 480, 720, 900, 1080, 1440, 0];
        let all = batches(menu, &fps, &sizes);
        assert_eq!(
            all.iter().map(|b| (b.fps.end, b.resolutions.end)).collect::<Vec<_>>(),
            [(3, 0), (3, 0), (1, 5), (0, 2)]
        );
        assert_eq!(
            all.iter()
                .flat_map(|b| &b.fps.values[..b.fps.end])
                .copied()
                .collect::<Vec<_>>(),
            fps
        );
        assert_eq!(
            all.iter()
                .flat_map(|b| &b.resolutions.values[..b.resolutions.end])
                .copied()
                .collect::<Vec<_>>(),
            sizes
        );
        assert_eq!(batches(menu, &[], &[0]).len(), 1);
        assert_eq!(presets(None, &FPS, 1).unwrap(), FPS);
        assert!(presets(Some(&json!([{"value":0}])), &FPS, 1).is_none());
        assert!(presets(Some(&json!([{"value":2}])), &RESOLUTIONS, 3).is_none());
        assert!(presets(Some(&json!([{"value":4294967296u64}])), &FPS, 1).is_none());
    }
}

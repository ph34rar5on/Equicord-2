use std::collections::BTreeMap;
use std::mem::{MaybeUninit, transmute};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Code, Decoder, DecoderOptions, Register};

use super::locate::functions_referencing;
use crate::api::{settings_model, users};
use crate::utils::arguments::{self, Abi};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Op, Reg};

#[repr(C)]
struct AvatarUrl(MaybeUninit<[usize; 3]>);

type Builder = extern "C-unwind" fn(u64, u64, MaybeUninit<u64>, f32, usize) -> AvatarUrl;
const ENABLED: &str = "plugins.FullVCPFP.enabled";
const FCVT_D0_S0: usize = 0x1e22_c000;
static ORIGINAL: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

struct Site {
    at: usize,
    target: usize,
    flags: usize,
}

fn locate(image: &Image) -> Result<[Site; 3], String> {
    let url = users::avatar_url_builder(image)?;
    let abi = arguments::abi(image).map_err(|e| e.describe("avatar ABI"))?;
    let first = usize::from(abi != Abi::Arm64);
    let context = Value::Offset {
        from: Holder::Argument(if abi == Abi::Win64 { 4 } else { 3 }),
        offset: 32,
    };
    let mut sites = Vec::new();
    for render in functions_referencing(image, b"call-tile-avatar") {
        for (at, target) in image.branches_of(render, Callees::CALLS) {
            let calls = image.branches_of(target, Callees::CALLS);
            let [(resize, convert), (build, builder)] = calls[..] else {
                continue;
            };
            if builder != url || arguments::forwards(image, target, 6).is_err() {
                continue;
            }
            let Some((_, end)) = image.function_bounds(target) else {
                continue;
            };
            let mut takes_float_size = false;
            let mut fields = BTreeMap::new();
            let flags = flow::walk_with_output(image, target, end, |ins, state| {
                if ins.at == build {
                    let Value::Stack(options) = state.argument(first + 4) else {
                        return ControlFlow::Continue(());
                    };
                    if takes_float_size
                        && state.value(flow::output_register(abi)) == Value::Output
                        && state.argument(first) == Value::Argument(0)
                        && state.argument(first + 1) == Value::Argument(1)
                        && state.argument(first + 2) == Value::Argument(2)
                        && state.argument(first + 3) == context
                        && fields.get(&options) == Some(&(4, Value::Returned(Some(convert))))
                        && fields.get(&(options + 4)) == Some(&(4, Value::Constant(1.0f32.to_bits().into())))
                        && let Some(&(2, Value::Constant(flag @ 0..=1))) = fields.get(&(options + 8))
                    {
                        return ControlFlow::Break(flag as usize);
                    }
                }
                if let Op::Store { src, mem, pair, size } = ins.op
                    && let Value::Stack(slot) = state.address(mem, 0)
                {
                    fields.insert(slot, (size, state.operand(src)));
                    if let Some(reg) = pair {
                        fields.insert(slot + i64::from(size), (size, state.value(reg)));
                    }
                }
                if ins.at >= resize {
                    return ControlFlow::Continue(());
                }
                if image.arm64 {
                    takes_float_size |= image.read_uint(ins.at, 4) == Some(FCVT_D0_S0);
                } else if let Some(bytes) = image.read(ins.at, ins.len) {
                    let op = Decoder::new(64, bytes, DecoderOptions::NONE).decode();
                    if op.code() == Code::Cvtss2sd_xmm_xmmm32 && op.op0_register() == Register::XMM0 {
                        takes_float_size |= match abi {
                            Abi::Win64 => {
                                op.memory_base() == Register::RSP
                                    && state.value(Reg::SP) == Value::Stack(40 - op.memory_displacement64() as i64)
                            }
                            Abi::SysV => op.op1_register() == Register::XMM0,
                            _ => false,
                        };
                    }
                }
                ControlFlow::Continue(())
            });
            if let Some(flags) = flags {
                sites.push(Site { at, target, flags });
            }
        }
    }
    sites.sort_by_key(|site| site.flags);
    let [a, b, c]: [Site; 3] = sites.try_into().map_err(|_| "voice tile calls changed")?;
    if a.flags != 0 || b.flags != 0 || c.flags != 1 || a.target != b.target || a.target == c.target {
        return Err("voice tile avatar builders changed".into());
    }
    Ok([a, b, c])
}

extern "C-unwind" fn avatar<const FLAGS: usize>(
    user: u64,
    has_guild: u64,
    guild: MaybeUninit<u64>,
    size: f32,
    session: usize,
) -> AvatarUrl {
    // SAFETY: locate verified the output pointer, user, optional guild, float size and session.
    let original: Builder = unsafe { transmute(ORIGINAL[FLAGS].load(Ordering::Acquire)) };
    let size = if settings_model::get_or(ENABLED, false) {
        1024.0
    } else {
        size
    };
    original(user, has_guild, guild, size, session)
}

pub fn install(image: &Image) -> String {
    let sites = match locate(image) {
        Ok(sites) => sites,
        Err(error) => return format!("FullVCPFP: {error}"),
    };
    let detours: [Builder; 2] = [avatar::<0>, avatar::<1>];
    for site in sites {
        if let Err(error) = replace_direct_call(image, site.at, site.target, detours[site.flags] as usize, || {
            ORIGINAL[site.flags].store(site.target, Ordering::Release);
            Ok(())
        }) {
            return format!("FullVCPFP: {error}");
        }
    }
    "FullVCPFP: voice tile avatars".into()
}

#[cfg(test)]
#[test]
fn full_vc_pfp_only_changes_the_requested_size_while_enabled() {
    extern "C-unwind" fn capture(
        user: u64,
        has_guild: u64,
        guild: MaybeUninit<u64>,
        size: f32,
        session: usize,
    ) -> AvatarUrl {
        // SAFETY: the test supplies a guild for both calls.
        assert_eq!(
            (user, has_guild, unsafe { guild.assume_init() }, session),
            (34, 1, 56, 78)
        );
        AvatarUrl(MaybeUninit::new([size.to_bits() as usize, 42, 99]))
    }
    let previous = settings_model::value(ENABLED);
    let saved = ORIGINAL[0].swap(capture as *const () as usize, Ordering::AcqRel);
    for (enabled, expected) in [(true, 1024.0f32), (false, 80.0)] {
        settings_model::set(ENABLED, enabled);
        let url = avatar::<0>(34, 1, MaybeUninit::new(56), 80.0, 78);
        // SAFETY: capture initializes all three words.
        assert_eq!(unsafe { url.0.assume_init() }, [expected.to_bits() as usize, 42, 99]);
    }
    ORIGINAL[0].store(saved, Ordering::Release);
    match previous {
        Some(value) => settings_model::put(ENABLED, value),
        None => settings_model::remove(ENABLED),
    }
}

#[cfg(test)]
#[test]
fn locates_the_call_tile_avatar_sizes() {
    for var in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(var) else {
            continue;
        };
        let sites = locate(&image).expect(var);
        let mut pins = crate::utils::pins::Pins::open(&image, "full_vc_pfp");
        pins.addresses("calls", sites.iter().map(|site| site.at));
        pins.address("regular", sites[0].target);
        pins.address("alternate", sites[2].target);
    }
}

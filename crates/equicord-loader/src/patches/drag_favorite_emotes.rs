use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use iced_x86::{Code, Decoder, DecoderOptions, Mnemonic, Register};

use crate::api::settings_model;
use crate::patches::locate::functions_referencing;
use crate::utils::arguments;
use crate::utils::arm64;
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{self, Op, Operand, Reg};
use crate::utils::sys;

const ENABLED: &str = "plugins.DragFavoriteEmotes.enabled";
const SORTED: u16 = 0x800e;
const FAVORITES: u16 = 1 << 1;

struct Sites {
    reader: usize,
    call: usize,
    mask: usize,
    original: u32,
    manual: u32,
}

static SITES: OnceLock<Sites> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);

fn sort_mask(image: &Image) -> Option<(usize, u32, u32)> {
    let favorites = image.find(b"TOP_GUILD_EMOJI").into_iter().any(|name| {
        image.pointer_refs(name).into_iter().any(|table| {
            [b"FAVORITES".as_slice(), b"RECENT", b"GUILD"]
                .iter()
                .enumerate()
                .all(|(i, key)| {
                    image
                        .read_uint(table + (i + 1) * 8, 8)
                        .and_then(|at| image.read(at, key.len()))
                        == Some(*key)
                })
        })
    });
    if !favorites {
        return None;
    }
    let mut found = None;
    for (start, end) in image.functions_in_file(b"expressions/src/emoji_picker.rs") {
        let code = ops::code(image, start, end);
        for items in code.windows(6) {
            let [load, range, above, mask, test, skip] = items else {
                continue;
            };
            let Op::Immediate { dst, value } = mask.op else {
                continue;
            };
            if value != u64::from(SORTED) || !matches!(above.op, Op::Branch(_)) || above.op != skip.op {
                continue;
            }
            let manual = SORTED & !FAVORITES;
            let patch = if image.arm64 {
                let Op::Load {
                    mem,
                    size: 1,
                    dst: kind,
                    ..
                } = load.op
                else {
                    continue;
                };
                if mem.offset != 0x71
                    || !matches!(range.op, Op::Compare { lhs: Operand::Reg(reg), rhs: Operand::Imm(15) } if reg == kind)
                    || !matches!(
                        arm64::decode(image.read_uint(above.at, 4)? as u32, above.at),
                        arm64::Ins::BCond { cond: 8, .. }
                    )
                    || !matches!(arm64::decode(image.read_uint(skip.at, 4)? as u32, skip.at), arm64::Ins::Tbz { rt, bit: 0, nonzero: false, .. } if rt == dst.0)
                {
                    continue;
                }
                let before = arm64::encode_movz(dst.0, SORTED, false)?;
                if image.read_uint(mask.at, 4)? != before as usize {
                    continue;
                }
                (mask.at, before, arm64::encode_movz(dst.0, manual, false)?)
            } else {
                let bytes = image.read(load.at, skip.next() - load.at)?;
                let mut decoder = Decoder::with_ip(64, bytes, load.at as u64, DecoderOptions::NONE);
                let category = decoder.decode();
                let limit = decoder.decode();
                let branch = decoder.decode();
                let bits = decoder.decode();
                let offset = decoder.get_constant_offsets(&bits).immediate_offset();
                let check = decoder.decode();
                if category.code() != Code::Movzx_r32_rm8
                    || category.memory_displacement64() != 0x71
                    || limit.mnemonic() != Mnemonic::Cmp
                    || limit.op0_register() != category.op0_register()
                    || limit.try_immediate(1).ok() != Some(15)
                    || branch.mnemonic() != Mnemonic::Ja
                    || bits.code() != Code::Mov_r32_imm32
                    || check.ip() as usize != test.at
                    || check.code() != Code::Bt_rm32_r32
                    || check.op0_register() != bits.op0_register()
                    || check.op1_register() != category.op0_register()
                    || decoder.decode().mnemonic() != Mnemonic::Jae
                {
                    continue;
                }
                (mask.at + offset, u32::from(SORTED), u32::from(manual))
            };
            if found.replace(patch).is_some() {
                return None;
            }
        }
    }
    found
}

fn locate(image: &Image) -> Result<Sites, String> {
    let (mask, original, manual) = sort_mask(image).ok_or("emoji category sort mask not unique")?;
    let notices = functions_referencing(image, b"emoji-reorder-blocked-notice");
    let reorder = image.functions_in_file(b"legacy_emoji/refresh/reorder.rs");
    let mut renders = reorder.iter().filter(|(start, _)| notices.contains(start));
    let &(render, _) = renders
        .next()
        .filter(|_| renders.next().is_none())
        .ok_or("emoji reorder notice not unique")?;
    let menus = functions_referencing(image, b"ExpressionPicker.EMOJI_PICKER_SKIN_TONE");
    let readers: BTreeSet<_> = functions_referencing(image, b"SORT_BY")
        .intersection(&menus)
        .flat_map(|&f| image.callees(f, Callees::CODE_CALLS))
        .collect();
    let rendered = image.callees(render, Callees::CODE_CALLS);
    let mut candidates = BTreeSet::new();
    for (handler, _) in reorder {
        if handler == render {
            continue;
        }
        let calls = image.branches_of(handler, Callees::CODE_CALLS);
        for &gate in &rendered {
            if calls.iter().filter(|&&(_, dest)| dest == gate).count() != 3 {
                continue;
            }
            let Some((start, end)) = image.function_bounds(gate) else {
                continue;
            };
            if start != gate || end - start > 160 {
                continue;
            }
            let Some((call, reader)) = image.branches_of(gate, Callees::CODE_CALLS).last().copied() else {
                continue;
            };
            if !readers.contains(&reader) || arguments::forwards(image, reader, 1).is_err() {
                continue;
            }
            let manual = if image.arm64 {
                let code = ops::code(image, call, end);
                matches!(
                    code.get(1).map(|i| i.op),
                    Some(Op::And {
                        dst: Reg::ZERO,
                        src: Reg(0),
                        imm: 255,
                        size: 4
                    })
                ) && image.read_uint(call + 8, 4).is_some_and(|word| {
                    matches!(
                        arm64::decode(word as u32, call + 8),
                        arm64::Ins::Csinc {
                            rd: 0,
                            rn: 31,
                            rm: 31,
                            cond: 1
                        }
                    )
                })
            } else {
                let Some(bytes) = image.read(call, end - call) else {
                    continue;
                };
                let mut decoder = Decoder::with_ip(64, bytes, call as u64, DecoderOptions::NONE);
                let invoke = decoder.decode();
                let check = decoder.decode();
                let result = decoder.decode();
                invoke.mnemonic() == Mnemonic::Call
                    && check.mnemonic() == Mnemonic::Test
                    && check.op0_register() == Register::AL
                    && check.op1_register() == Register::AL
                    && result.mnemonic() == Mnemonic::Sete
                    && result.op0_register() == Register::AL
            };
            if manual {
                candidates.insert((call, reader));
            }
        }
    }
    let mut matches = candidates.into_iter();
    let (call, reader) = matches
        .next()
        .filter(|_| matches.next().is_none())
        .ok_or("emoji reorder sort read not unique")?;
    Ok(Sites {
        reader,
        call,
        mask,
        original,
        manual,
    })
}

impl Sites {
    fn sort_for_drag(&self, context: usize, enabled: bool) -> u8 {
        // SAFETY: the picker passes its context to the same sort reader used by the Sort by menu.
        let read: extern "C-unwind" fn(usize) -> u8 = unsafe { std::mem::transmute(self.reader) };
        let sort = read(context);
        if enabled { 0 } else { sort }
    }
}

extern "C-unwind" fn reorder_sort(context: usize) -> u8 {
    let Some(sites) = SITES.get() else { return 0 };
    sites.sort_for_drag(context, ACTIVE.load(Ordering::Acquire))
}

fn apply(key: &str) {
    if key != ENABLED {
        return;
    }
    let Some(sites) = SITES.get() else { return };
    let enabled = settings_model::get_or(ENABLED, false);
    if enabled == ACTIVE.load(Ordering::Acquire) {
        return;
    }
    let mask = if enabled { sites.manual } else { sites.original };
    // SAFETY: sort_mask verifies the category test and encodes only its immediate.
    if unsafe { sys::write_code(sites.mask, &mask.to_le_bytes()) } {
        ACTIVE.store(enabled, Ordering::Release);
    } else {
        crate::log("DragFavoriteEmotes: could not change the Favorites sort order");
    }
}

pub fn install(image: &Image) -> String {
    if !settings_model::get_or(ENABLED, false) {
        return "DragFavoriteEmotes: off".into();
    }
    let sites = match locate(image) {
        Ok(sites) => sites,
        Err(err) => return format!("DragFavoriteEmotes: {err}"),
    };
    if let Err(err) = replace_direct_call(
        image,
        sites.call,
        sites.reader,
        reorder_sort as *const () as usize,
        || SITES.set(sites).map_err(|_| "favorite sorting already installed"),
    ) {
        return format!("DragFavoriteEmotes: {err}");
    }
    settings_model::on_change(apply);
    apply(ENABLED);
    if ACTIVE.load(Ordering::Acquire) {
        "DragFavoriteEmotes: native picker".into()
    } else {
        "DragFavoriteEmotes: off".into()
    }
}

#[test]
fn favorite_drag_preserves_the_selected_sort_when_disabled() {
    extern "C-unwind" fn selected(context: usize) -> u8 {
        assert_eq!(context, 42);
        3
    }
    let sites = Sites {
        reader: selected as *const () as usize,
        call: 0,
        mask: 0,
        original: 0,
        manual: 0,
    };
    assert_eq!(sites.sort_for_drag(42, false), 3);
    assert_eq!(sites.sort_for_drag(42, true), 0);
}

#[test]
fn locates_favorite_emote_order() {
    use crate::utils::pins::Pins;
    for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
        let Some((mut memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let sites = locate(&image).unwrap_or_else(|err| panic!("{variable}: {err}"));
        let mut pins = Pins::open(&image, "drag_favorite_emotes");
        pins.address("sort_reader", sites.reader);
        pins.address("sort_call", sites.call);
        pins.address("category_mask", sites.mask);
        let changed = sites.original ^ sites.manual;
        assert_eq!(changed, if image.arm64 { 64 } else { 2 });
        assert_eq!(image.read_uint(sites.mask, 4), Some(sites.original as usize));
        let offset = sites.mask - memory.as_ptr() as usize;
        memory[offset / 8] ^= u64::from(changed) << (offset % 8 * 8);
        assert_eq!(image.read_uint(sites.mask, 4), Some(sites.manual as usize));
        assert!(sort_mask(&image).is_none());
    }
}

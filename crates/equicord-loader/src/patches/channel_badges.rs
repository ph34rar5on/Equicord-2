use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use std::sync::{Arc, OnceLock, RwLock};

use iced_x86::{Mnemonic, OpKind, Register};

use super::locate::{functions_referencing, x86_body, x86_entry};
use crate::api::{SharedString, state, styles};
use crate::components::gpui::{self, Gpui};
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::Op;

struct Sites {
    convert: usize,
    calls: [usize; 3],
    element_id: usize,
}

fn locate(image: &Image) -> Result<Sites, String> {
    let channels = functions_referencing(image, b"ch-name");
    let sidebar = functions_referencing(image, b"sidebar-channel");
    let categories = functions_referencing(image, b"cat-name");
    let headings = functions_referencing(image, b"cat-heading");
    let names = functions_referencing(image, b"leyline::hosted::void_tooltip::OverflowTooltip");
    let mut converters = BTreeSet::new();
    let mut builders = BTreeSet::new();
    let mut sites = Vec::new();
    for rows in [channels.intersection(&sidebar), categories.intersection(&headings)] {
        let [owner] = rows.copied().collect::<Vec<_>>()[..] else {
            return Err("channel row not unique".into());
        };
        let mut found = Vec::new();
        for child in image.callees(owner, Callees::CALLS) {
            for (site, target) in image.branches_of(child, Callees::CALLS) {
                if names.contains(&target) {
                    found.push((site, target));
                }
            }
        }
        let [(site, target)] = found[..] else {
            return Err(format!(
                "found {} name conversions for {:#x}",
                found.len(),
                owner - image.base
            ));
        };
        sites.push(site);
        converters.insert(target);
        builders.insert(owner);
    }
    let [convert] = converters.into_iter().collect::<Vec<_>>()[..] else {
        return Err("channel name conversions differ".into());
    };
    let mut lazy = Vec::new();
    for (start, _) in image.functions_in_file(b"view_rows.rs") {
        if !channels.contains(&start) {
            continue;
        }
        for (site, target) in image.branches_of(start, Callees::CALLS) {
            if target == convert {
                lazy.push((start, site));
            }
        }
    }
    let [(owner, deferred)] = lazy[..] else {
        return Err("deferred channel name missing".into());
    };
    sites.push(deferred);
    builders.insert(owner);
    let mut offsets = BTreeSet::new();
    for owner in builders {
        let mut ids = BTreeSet::new();
        let label = if categories.contains(&owner) {
            b"cat-name".as_slice()
        } else {
            b"ch-name"
        };
        let (_, end) = image.function_bounds(owner).ok_or("missing row builder")?;
        let mut constructors = BTreeSet::new();
        for reference in image
            .find(label)
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .filter(|&at| image.function_start(at) == Some(owner))
        {
            constructors.extend(
                image
                    .branches(reference, end, Callees::CALLS)
                    .into_iter()
                    .take(2)
                    .map(|(_, target)| target),
            );
        }
        for target in constructors {
            if !image.function_bounds(target).is_some_and(|(s, e)| e - s < 0x400) {
                continue;
            }
            let Some(((_, end), body)) = x86_body(image, target) else {
                continue;
            };
            let copies = body
                .windows(4)
                .filter(|seq| {
                    seq.iter()
                        .all(|ins| matches!(ins.mnemonic(), Mnemonic::Movups | Mnemonic::Movaps))
                        && seq[0].op0_register() == seq[3].op1_register()
                        && seq[1].op0_register() == seq[2].op1_register()
                        && seq[2].op0_kind() == OpKind::Memory
                        && seq[3].op0_kind() == OpKind::Memory
                        && seq[2].memory_base() == seq[3].memory_base()
                        && seq[3].memory_displacement64() < 4096
                        && seq[2].memory_displacement64() == seq[3].memory_displacement64() + 16
                })
                .map(|seq| seq[3].memory_displacement64() as i64)
                .collect::<Vec<_>>();
            if copies.is_empty() {
                continue;
            }
            let _: Option<()> = flow::walk(image, target, end, |ins, state| {
                if let Op::Store { src, mem, size: 8, .. } = ins.op
                    && matches!(
                        state.operand(src),
                        Value::Loaded {
                            from: Holder::Argument(1),
                            offset: 32,
                            ..
                        }
                    )
                    && let Value::Offset {
                        from: Holder::Argument(0),
                        offset,
                    } = state.address(mem, 0)
                    && offset >= 32
                    && copies.contains(&(offset - 32))
                {
                    ids.insert(offset as usize - 32);
                }
                ControlFlow::Continue(())
            });
        }
        let [offset] = ids.iter().copied().collect::<Vec<_>>()[..] else {
            return Err("channel name ID copy not unique".into());
        };
        offsets.insert(offset);
    }
    let [element_id] = offsets.into_iter().collect::<Vec<_>>()[..] else {
        return Err("channel name ID layouts disagree".into());
    };
    let (_, body) = x86_body(image, convert).ok_or("missing conversion")?;
    if !body.iter().take(10).any(|ins| {
        ins.op0_register() == Register::R8D
            && ins.mnemonic() == Mnemonic::Mov
            && ins.op1_kind() == OpKind::Immediate32
            && ins.immediate32() as usize >= element_id + 40
            && ins.immediate32() < 4096
    }) {
        return Err("name ID outside tooltip".into());
    }
    for &at in &sites {
        let (start, end) = image.function_bounds(at).ok_or("missing channel name caller")?;
        let code = super::locate::x86_code(image, start, at);
        let join = code
            .iter()
            .rev()
            .find(|i| i.mnemonic() == Mnemonic::Jmp && i.near_branch_target() as usize == at);
        let mut branches = Vec::new();
        let args = flow::walk(image, start, end, |ins, state| {
            if at == deferred
                && (join.is_some_and(|j| j.ip() as usize == ins.at)
                    || code.last().is_some_and(|i| i.ip() as usize == ins.at))
            {
                branches.push((state.argument(1), state.argument(2)));
            }
            if ins.at != at {
                return ControlFlow::Continue(());
            }
            ControlFlow::Break([state.argument(0), state.argument(1), state.argument(2)])
        });
        let valid = if at == deferred {
            matches!(args, Some([Value::Argument(0), ..]))
                && branches.len() == 2
                && branches
                    .iter()
                    .all(|pair| matches!(pair, (Value::Stack(_), Value::Address(_))))
        } else {
            matches!(args, Some([Value::Stack(_), Value::Argument(2), Value::Address(_)]))
        };
        if !valid {
            return Err("unverified channel name arguments".into());
        }
    }
    Ok(Sites {
        convert: x86_entry(image, convert, 3)?,
        calls: sites.try_into().map_err(|_| "missing channel name call")?,
        element_id,
    })
}

struct Badge {
    text: String,
    color: [f32; 4],
}

struct Config {
    badges: BTreeMap<String, Badge>,
    single: bool,
}

static SITES: OnceLock<Sites> = OnceLock::new();
static CONFIG: RwLock<Option<Arc<Config>>> = RwLock::new(None);

impl Config {
    fn for_channel(&self, id: u64) -> Vec<&Badge> {
        let id = id.to_string();
        let channel = state::query("channel", &id, "");
        let (Some(guild), Some(kind)) = (channel["guild_id"].as_str(), channel["type"].as_u64()) else {
            return vec![];
        };
        let key = match kind {
            0 | 2 | 4 | 5 | 10..=16 => kind.to_string(),
            _ => "unknown".to_owned(),
        };
        let Some(channel_type) = self.badges.get(&key) else {
            return vec![];
        };
        let thread = &channel["thread_metadata"];
        let mut items = Vec::new();
        if (thread["locked"] == true || thread["archived"] == true)
            && let Some(badge) = self.badges.get("locked")
        {
            items.push(badge);
        }
        if let Some(badge) = self.badges.get("nsfw")
            && (channel["nsfw"] == true
                || (10..=12).contains(&kind)
                    && channel["parent_id"]
                        .as_str()
                        .is_some_and(|parent| state::query("channel", parent, "")["nsfw"] == true))
        {
            items.push(badge);
        }
        if let Some(badge) = self.badges.get("rules")
            && state::query("guild", guild, "")["rules_channel_id"] == id
        {
            items.push(badge);
        }
        items.push(channel_type);
        if self.single {
            items.truncate(1)
        }
        items
    }
}

unsafe fn channel_id(element: *const u8) -> Option<u64> {
    // SAFETY: the named ID variant holds a number followed by the live GPUI SharedString.
    unsafe {
        if element.read() != 5 || !matches!(SharedString::bytes_at(element.add(16), 8), Ok(b"ch-name" | b"cat-name")) {
            return None;
        }
        let number = element.add(8).cast::<u64>().read_unaligned();
        (number != 0).then_some(number)
    }
}

unsafe extern "C-unwind" fn convert_name(out: *mut [u64; 4], tooltip: *mut u8, location: usize) -> *mut [u64; 4] {
    let sites = SITES.get().unwrap();
    let config = CONFIG.read().ok().and_then(|v| v.clone());
    let id = if config.is_some() && gpui::is_ready() {
        // SAFETY: the name constructors copy the five-word ElementId into this tooltip before conversion.
        unsafe { channel_id(tooltip.add(sites.element_id)) }
    } else {
        None
    };
    // SAFETY: each call moves the tooltip into a GPUI AnyElement using the original location and output.
    let original: unsafe extern "C-unwind" fn(*mut [u64; 4], *mut u8, usize) -> *mut [u64; 4] =
        unsafe { std::mem::transmute(sites.convert) };
    let result = unsafe { original(out, tooltip, location) };
    let (Some(id), Some(config)) = (id, config) else {
        return result;
    };
    let _ = std::panic::catch_unwind(|| {
        let items = config.for_channel(id);
        if items.is_empty() {
            return;
        }
        let g = Gpui;
        let mut badges = g.style(g.flex(g.div()), |style| {
            style.put(style.layout.align_items, 4u8);
            style.px::<2>(style.layout.gap, 4.8);
            style.flex_shrink(0.0);
        });
        for badge in items {
            let pill = g.style(g.flex(g.div()), |style| {
                style.put(style.layout.align_items, 4u8);
                style.px::<1>(style.layout.padding, 2.0);
                style.px::<1>(style.layout.padding + 16, 2.0);
                style.px::<1>(style.layout.padding + 8, 8.0);
                style.px::<1>(style.layout.padding + 24, 8.0);
                style.px::<4>(style.layout.corner_radii, 20.0);
                style.background(badge.color);
                style.flex_shrink(0.0);
            });
            let label = g.text_shared(SharedString::owned(&badge.text), 12.0, 700.0, [0.0, 0.0, 1.0, 1.0]);
            badges = g.child(badges, g.child(pill, label));
        }
        let line = g.style(g.flex(g.div()), |style| {
            style.put(style.layout.align_items, 4u8);
            style.px::<1>(style.layout.min_size, 0.0);
            style.px::<2>(style.layout.gap, 6.4);
        });
        // SAFETY: the original initialized out. Its element moves into the line which replaces it.
        let line = g.push_any(line, unsafe { out.read() });
        g.into_any(g.child(line, badges), out.cast());
    });
    result
}

pub fn install(image: &Image) -> String {
    let sites = match locate(image) {
        Ok(sites) => sites,
        Err(e) => return format!("ChannelBadges: {e}"),
    };
    if SITES.set(sites).is_err() {
        return "ChannelBadges: already installed".into();
    }
    let sites = SITES.get().unwrap();
    for &site in &sites.calls {
        if let Err(e) = hook::replace_direct_call(
            image,
            site,
            sites.convert,
            convert_name as *const () as usize,
            || Ok(()),
        ) {
            return format!("ChannelBadges: {e}");
        }
    }
    crate::plugins::natives::register("setChannelBadges", |args| {
        let config = args[0].as_object().map(|entries| {
            let mut badges = BTreeMap::new();
            for (key, value) in entries {
                let Some(text) = value["text"].as_str() else { continue };
                let color = value["color"]
                    .as_str()
                    .and_then(styles::parse_css_color)
                    .map_or([0.65, 0.86, 0.65, 1.0], |(color, _)| color);
                badges.insert(
                    key.clone(),
                    Badge {
                        text: text.chars().take(128).collect(),
                        color,
                    },
                );
            }
            Arc::new(Config {
                badges,
                single: args[1] == true,
            })
        });
        *CONFIG.write().unwrap_or_else(|e| e.into_inner()) = config;
        gpui::redraw_workspace();
        Ok(true.into())
    });
    "ChannelBadges: channel names ready".into()
}

#[test]
fn ignores_other_named_elements_using_the_same_conversion() {
    for (name, expected) in [("ch-name", Some(123)), ("cat-name", Some(123)), ("ch-edit", None)] {
        let mut words = [5u64, 123, 0, 0, 0];
        // SAFETY: the final three words hold the test's static SharedString.
        unsafe {
            words
                .as_mut_ptr()
                .add(2)
                .cast::<SharedString>()
                .write(SharedString::new(name));
            assert_eq!(channel_id(words.as_ptr().cast()), expected);
            words[0] = 1;
            assert_eq!(channel_id(words.as_ptr().cast()), None);
        }
    }
}

#[test]
fn prioritizes_row_badges_and_requires_the_channel_type() {
    use crate::api::settings_model;
    let _lock = settings_model::tests::LOCK.lock().unwrap_or_else(|e| e.into_inner());
    state::reset();
    state::ingest(
        "GUILD_CREATE",
        r#"{"id":"20","rules_channel_id":"321","channels":[{"id":"321","type":0,"nsfw":true}]}"#,
    );
    state::ingest(
        "THREAD_CREATE",
        r#"{"id":"322","guild_id":"20","type":11,"parent_id":"321","thread_metadata":{"locked":true}}"#,
    );
    let mut config = Config {
        single: false,
        badges: ["locked", "nsfw", "rules", "0", "11", "unknown"]
            .map(|key| {
                (
                    key.into(),
                    Badge {
                        text: key.into(),
                        color: [1.0; 4],
                    },
                )
            })
            .into(),
    };
    assert_eq!(
        config
            .for_channel(321)
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>(),
        ["nsfw", "rules", "0"]
    );
    assert_eq!(
        config
            .for_channel(322)
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>(),
        ["locked", "nsfw", "11"]
    );
    assert!(config.for_channel(323).is_empty());
    config.single = true;
    assert_eq!(config.for_channel(322).len(), 1);
    assert_eq!(config.for_channel(322)[0].text, "locked");
    state::ingest("THREAD_UPDATE", r#"{"id":"322","thread_metadata":{"locked":false}}"#);
    assert_eq!(config.for_channel(322)[0].text, "nsfw");
    config.badges.remove("11");
    assert!(config.for_channel(322).is_empty());
    state::reset();
}

#[test]
fn locates_channel_names() {
    use crate::utils::pins::{Address, Offset, Pins};
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let sites = locate(&image).unwrap();
    let mut pins = Pins::open(&image, "channel_badges");
    pins.pin("convert", Address(sites.convert - image.base));
    pins.pin("element_id_offset", Offset(sites.element_id));
    for (key, site) in ["channel", "category", "deferred"].into_iter().zip(sites.calls) {
        pins.pin(key, Address(site - image.base));
    }
}

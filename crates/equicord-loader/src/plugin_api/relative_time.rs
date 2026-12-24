use std::collections::{BTreeSet, HashMap};
#[cfg(any(test, target_arch = "x86_64"))]
use std::sync::atomic::{AtomicBool, Ordering};

use iced_x86::{Code, Decoder, DecoderOptions, OpKind};
use serde_json::Value;

use crate::plugins::natives;
#[cfg(target_arch = "x86_64")]
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Callees, Image, Survivors, choose};

#[cfg(any(test, target_arch = "x86_64"))]
static FLOOR: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Round {
    Function(usize),
    Slot(usize),
    // arm64 rounds in one instruction, `frinta`.
    Instruction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Site {
    Call(usize),
    // A `mov reg, [rip + slot]` whose register is then called.
    Load(usize),
    Instruction(usize),
}

#[derive(Debug)]
struct Found {
    select: usize,
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    round: Round,
    sites: Vec<Site>,
    step: Site,
}

// `frinta dD, dN` rounds halves away from zero, like f64::round, and `frintm dD, dN` rounds down.
fn is_frinta(word: u32) -> bool {
    word & 0xFFFF_FC00 == 0x1E66_4000
}

#[cfg(any(test, target_arch = "aarch64"))]
fn frintm(frinta: u32) -> u32 {
    frinta ^ 0x0003_0000
}

// `fmov dD, #0.5` and the `fmov dD, #1.0` for the same register.
fn is_fmov_half(word: u32) -> bool {
    word & 0xFFFF_FFE0 == 0x1E6C_1000
}

#[cfg(any(test, target_arch = "aarch64"))]
fn fmov_one(half: u32) -> u32 {
    half ^ 0x0002_0000
}

// The refresh step rounds, then adds 0.5 to get the point where the shown count next changes.
fn adds_half(image: &Image, at: usize) -> bool {
    let word = |at| image.read_uint(at, 4).map_or(0, |word| word as u32);
    let (round, half, add) = (word(at), word(at + 4), word(at + 8));
    let (rounded, half_in) = (round & 0x1F, half & 0x1F);
    is_frinta(round)
        && is_fmov_half(half)
        && add & 0xFFE0_FC00 == 0x1E60_2800
        && [(add >> 5) & 0x1F, (add >> 16) & 0x1F] == [rounded, half_in]
}

fn round_uses(image: &Image, function: usize) -> Vec<(Round, Site)> {
    let Some((start, end)) = image.function_bounds(function) else {
        return Vec::new();
    };
    let Some(bytes) = image.read(start, end - start) else {
        return Vec::new();
    };
    if image.arm64 {
        return bytes
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, word)| is_frinta(u32::from_le_bytes(**word)))
            .map(|(index, _)| (Round::Instruction, Site::Instruction(start + index * 4)))
            .collect();
    }
    let mut loaded = HashMap::new();
    let mut uses = Vec::new();
    for ins in Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE) {
        let site = ins.ip() as usize;
        match ins.code() {
            Code::Call_rel32_64 => uses.push((Round::Function(ins.near_branch_target() as usize), Site::Call(site))),
            Code::Call_rm64 if ins.is_ip_rel_memory_operand() => {
                uses.push((Round::Slot(ins.ip_rel_memory_address() as usize), Site::Call(site)));
            }
            Code::Call_rm64 if ins.op0_kind() == OpKind::Register => {
                if let Some(&(slot, load)) = loaded.get(&ins.op0_register()) {
                    uses.push((Round::Slot(slot), Site::Load(load)));
                }
            }
            Code::Mov_r64_rm64 if ins.is_ip_rel_memory_operand() => {
                loaded.insert(ins.op0_register(), (ins.ip_rel_memory_address() as usize, site));
            }
            _ => {}
        }
    }
    uses
}

fn locate(image: &Image) -> Result<Found, String> {
    let functions: BTreeSet<usize> = image
        .functions_in_file(b"intl/src/relative.rs")
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    let callees: BTreeSet<usize> = functions
        .iter()
        .flat_map(|&function| image.callees(function, Callees::CALLS))
        .collect();
    let (select, round, sites) = choose(callees, Survivors::One, |callee| {
        let uses = round_uses(image, callee);
        let repeated: BTreeSet<Round> = uses
            .iter()
            .map(|&(round, _)| round)
            .filter(|&round| uses.iter().filter(|&&(other, _)| other == round).count() >= 5)
            .collect();
        let [round] = repeated.into_iter().collect::<Vec<_>>()[..] else {
            return Err("does not repeat one call per unit".to_owned());
        };
        if let Round::Function(function) = round
            && !image.callees(function, Callees::CALLS).is_empty()
        {
            return Err("its repeated callee is not a leaf".to_owned());
        }
        let sites: BTreeSet<Site> = uses
            .into_iter()
            .filter(|&(other, _)| other == round)
            .map(|(_, site)| site)
            .collect();
        Ok((callee, round, sites.into_iter().collect::<Vec<_>>()))
    })
    .named("relative time unit picker")?;
    let step = choose(functions.iter().copied(), Survivors::One, |function| {
        if function == select || !image.callees(function, Callees::CALLS).contains(&select) {
            return Err("does not pick a unit".to_owned());
        }
        let [site] = round_uses(image, function)
            .into_iter()
            .filter(|&(other, _)| other == round)
            .map(|(_, site)| site)
            .collect::<Vec<_>>()[..]
        else {
            return Err("does not round once".to_owned());
        };
        if let Site::Instruction(at) = site
            && !adds_half(image, at)
        {
            return Err("does not add a half to the rounded count".to_owned());
        }
        Ok(site)
    })
    .named("relative time refresh step")?;
    Ok(Found {
        select,
        round,
        sites,
        step,
    })
}

#[cfg(any(test, target_arch = "x86_64"))]
extern "C" fn rounded(value: f64) -> f64 {
    if FLOOR.load(Ordering::Relaxed) {
        value.floor()
    } else {
        value.round()
    }
}

#[cfg(any(test, target_arch = "x86_64"))]
// Phoenix adds 0.5 to this to get the point where the shown count next changes.
extern "C" fn next_change(value: f64) -> f64 {
    if FLOOR.load(Ordering::Relaxed) {
        value.floor() + 0.5
    } else {
        value.round()
    }
}

#[cfg(target_arch = "x86_64")]
pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("relative time: {error}"),
    };
    let original = match found.round {
        Round::Function(function) => function,
        Round::Slot(slot) => image.read_uint(slot, 8).unwrap_or_default(),
        Round::Instruction => return "relative time: no call to redirect".to_owned(),
    };
    let redirects = found
        .sites
        .iter()
        .map(|&site| (site, rounded as *const () as usize))
        .chain([(found.step, next_change as *const () as usize)]);
    for (site, detour) in redirects {
        let result = match site {
            Site::Call(at) => replace_direct_call(image, at, original, detour, || Ok(())),
            Site::Load(at) => {
                let cell = crate::utils::sys::alloc_data_near(at, 8);
                let bytes = image.read(at, 16).unwrap_or_default();
                let mut decoder = Decoder::with_ip(64, bytes, at as u64, DecoderOptions::NONE);
                let ins = decoder.decode();
                let offset = decoder.get_constant_offsets(&ins).displacement_offset();
                match i32::try_from(cell as i64 - (at + ins.len()) as i64) {
                    // SAFETY: the cell is a fresh 8 byte allocation, and the load's displacement then points at it.
                    Ok(disp) if cell != 0 => unsafe {
                        (cell as *mut usize).write(detour);
                        crate::utils::sys::write_code(at + offset, &disp.to_le_bytes())
                    }
                    .then_some(())
                    .ok_or_else(|| "could not write the load".to_owned()),
                    _ => Err("no memory near the load".to_owned()),
                }
            }
            Site::Instruction(_) => Err("not a call".to_owned()),
        };
        if let Err(error) = result {
            return format!("relative time: redirect failed: {error}");
        }
    }
    natives::register("setRelativeTimeFloor", |args| {
        let enabled = args[0].as_bool().ok_or("setRelativeTimeFloor expects a boolean")?;
        FLOOR.store(enabled, Ordering::Relaxed);
        Ok(Value::Bool(true))
    });
    format!("relative time: rounding redirected in {:#x}", found.select - image.base)
}

#[cfg(any(test, target_arch = "aarch64"))]
fn floor_writes(image: &Image, found: &Found) -> Option<Vec<(usize, [u32; 2])>> {
    let word = |at| image.read_uint(at, 4).map(|word| word as u32);
    let mut writes = Vec::new();
    for &site in found.sites.iter().chain([&found.step]) {
        let Site::Instruction(at) = site else { return None };
        let round = word(at)?;
        writes.push((at, [round, frintm(round)]));
        if site == found.step {
            let half = word(at + 4)?;
            writes.push((at + 4, [half, fmov_one(half)]));
        }
    }
    Some(writes)
}

// Each rounding instruction with its words as shipped and floored.
#[cfg(target_arch = "aarch64")]
static WRITES: std::sync::OnceLock<Vec<(usize, [u32; 2])>> = std::sync::OnceLock::new();

#[cfg(target_arch = "aarch64")]
pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("relative time: {error}"),
    };
    let Some(writes) = floor_writes(image, &found) else {
        return "relative time: a rounding site is not an instruction".to_owned();
    };
    WRITES.get_or_init(|| writes);
    natives::register("setRelativeTimeFloor", |args| {
        let enabled = args[0].as_bool().ok_or("setRelativeTimeFloor expects a boolean")?;
        // The page is not executable while it is written, so this waits for the thread that formats the times.
        let queued = crate::plugin_api::notifications::run_on_app(move |_| {
            for &(at, words) in WRITES.get().into_iter().flatten() {
                // SAFETY: the locator matched each instruction, and its replacement has the same length and registers.
                if !unsafe { crate::utils::sys::write_code(at, &words[usize::from(enabled)].to_le_bytes()) } {
                    crate::log(&format!("relative time: could not write the rounding at {at:#x}"));
                }
            }
        });
        Ok(Value::Bool(queued))
    });
    format!("relative time: rounding found in {:#x}", found.select - image.base)
}

#[cfg(test)]
mod tests {
    use super::{Round, Site};

    #[test]
    fn locates_relative_time() {
        for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
            let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
                continue;
            };
            let found = super::locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
            let address = |site| match site {
                Site::Call(at) | Site::Load(at) | Site::Instruction(at) => at,
            };
            let mut pins = crate::utils::pins::Pins::open(&image, "relative_time");
            pins.address("select", found.select);
            match found.round {
                Round::Function(function) => pins.address("round", function),
                Round::Slot(slot) => pins.address("round_slot", slot),
                Round::Instruction => {
                    let writes = super::floor_writes(&image, &found).expect("rounding instructions");
                    assert_eq!(writes.len(), found.sites.len() + 2);
                }
            }
            pins.addresses("sites", found.sites.iter().copied().map(address));
            pins.address("step", address(found.step));
        }
    }

    #[test]
    fn arm64_rounding_is_floored_in_place() {
        // ASM: frinta d1, d1 / frintm d1, d1, and fmov d2, #0.5 / fmov d2, #1.0
        assert!(super::is_frinta(0x1E66_4021) && super::is_fmov_half(0x1E6C_1002));
        assert_eq!(super::frintm(0x1E66_4021), 0x1E65_4021);
        assert_eq!(super::fmov_one(0x1E6C_1002), 0x1E6E_1002);
        assert!(!super::is_frinta(0x1E65_4021));
    }

    #[test]
    fn rounds_until_floored() {
        assert_eq!(super::rounded(7.6), 8.0);
        assert_eq!(super::next_change(3.7), 4.0);
        super::FLOOR.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(super::rounded(7.6), 7.0);
        assert_eq!(super::next_change(3.7) + 0.5, 4.0);
        super::FLOOR.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::locate::x86_entry;
use crate::api::settings_model;
use crate::utils::flow::{self, Value};
use crate::utils::hook::replace_direct_call;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Op, Target};

const SETTINGS: [(&str, &str, bool); 4] = [
    ("2026-09-autoclips", "plugins.ClipsEnhancements.forceAutoClips", true),
    (
        "2026-08-automontage",
        "plugins.ClipsEnhancements.forceAutoMontage",
        false,
    ),
    (
        "2026-05-distributed-clips",
        "plugins.ClipsEnhancements.forceDistributedClips",
        false,
    ),
    (
        "2026-05-clips-media-comments",
        "plugins.ClipsEnhancements.forceMediaComments",
        false,
    ),
];

static EXPERIMENTS: OnceLock<BTreeMap<usize, usize>> = OnceLock::new();

extern "C" fn treatment(descriptor: usize) -> u32 {
    let Some(&index) = EXPERIMENTS.get().and_then(|entries| entries.get(&descriptor)) else {
        return 2;
    };
    if !settings_model::get_or("plugins.ClipsEnhancements.enabled", false) {
        return 2;
    }
    let (_, key, default) = SETTINGS[index];
    u32::from(settings_model::get_or(key, default))
}

// Phoenix returns two words in RAX and RDX for buckets and two flags in AL and DL for auto clips.
macro_rules! reader {
    ($name:ident, $original:ident, $fifth:literal, $bucket:literal) => {
        static $original: AtomicUsize = AtomicUsize::new(0);

        #[unsafe(naked)]
        unsafe extern "C" fn $name() {
            core::arch::naked_asm!(
                "sub rsp, 72",
                "mov [rsp + 40], rdx",
                ".if {fifth}",
                "mov rax, [rsp + 112]",
                "mov [rsp + 32], rax",
                ".endif",
                "call qword ptr [rip + {original}]",
                "mov [rsp + 48], rax",
                "mov [rsp + 56], rdx",
                "mov rcx, [rsp + 40]",
                "call {treatment}",
                "cmp eax, 2",
                "je 2f",
                ".if {bucket}",
                "mov edx, eax",
                "mov eax, 1",
                ".else",
                "xor edx, edx",
                ".endif",
                "jmp 3f",
                "2:",
                "mov rax, [rsp + 48]",
                "mov rdx, [rsp + 56]",
                "3:",
                "add rsp, 72",
                "ret",
                fifth = const $fifth,
                bucket = const $bucket,
                original = sym $original,
                treatment = sym treatment,
            );
        }
    };
}

reader!(flag, FLAG, 0, 0);
reader!(flag_at, FLAG_AT, 0, 0);
reader!(auto, AUTO, 0, 0);
reader!(auto_at, AUTO_AT, 0, 0);
reader!(auto_in_view, AUTO_IN_VIEW, 1, 0);
reader!(bucket, BUCKET, 0, 1);

#[derive(Default)]
struct Reads {
    target: usize,
    sites: Vec<usize>,
}

#[derive(Default)]
struct Experiments {
    descriptors: BTreeMap<usize, usize>,
    reads: [Reads; 6],
}

fn locate(image: &Image) -> Result<Experiments, String> {
    let mut found = Experiments::default();
    for (index, (name, _, _)) in SETTINGS.iter().enumerate() {
        let variants: &[u8] = if index == 0 { &[1, 0, 1, 1] } else { &[1] };
        let count = if index == 0 { 2 } else { 1 };
        let mut uses = 0;
        for label in image.find(name.as_bytes()) {
            for field in image.pointer_refs(label) {
                let descriptor = field - 16;
                let Some(values) = image.read_uint(descriptor, 8) else {
                    continue;
                };
                let Some(buckets) = image.read_uint(field + 16, 8) else {
                    continue;
                };
                if image.read_uint(field + 8, 8) != Some(name.len())
                    || image.read_uint(descriptor + 8, 8) != Some(count)
                    || image.read_uint(field + 24, 8) != Some(count)
                    || image.read(values, variants.len()) != Some(variants)
                    || image.read_uint(field + 40, count) != Some(0)
                    || !(0..count).all(|i| image.read_uint(buckets + i * 8, 8) == Some(i + 1))
                {
                    continue;
                }
                for reference in image.lea_refs(descriptor) {
                    let Some((start, end)) = image.function_bounds(reference) else {
                        continue;
                    };
                    let Some((site, target, location, tracking)) = flow::walk(image, start, end, |ins, state| {
                        if ins.at > reference
                            && let Op::Call(Target::Direct(target)) = ins.op
                            && state.argument(1) == Value::Address(descriptor)
                        {
                            return ControlFlow::Break((ins.at, target, state.argument(2), state.argument(3)));
                        }
                        ControlFlow::Continue(())
                    }) else {
                        continue;
                    };
                    let kind = match (index == 0, location, tracking) {
                        (false, Value::Stack(_), Value::Constant(0)) => 1,
                        (false, _, _) => 0,
                        (true, Value::Stack(_), Value::Constant(0)) if x86_entry(image, target, 5).is_ok() => 4,
                        (true, Value::Stack(_), Value::Constant(0)) => 3,
                        (true, Value::Stack(_), _) => 5,
                        (true, _, _) => 2,
                    };
                    let reads = &mut found.reads[kind];
                    if reads.target != 0 && reads.target != target {
                        return Err(format!("ambiguous {name} reader"));
                    }
                    reads.target = target;
                    reads.sites.push(site);
                    found.descriptors.insert(descriptor, index);
                    uses += 1;
                }
            }
        }
        if uses == 0 {
            return Err(format!("missing {name} reads"));
        }
    }
    for (reads, (arity, count)) in found
        .reads
        .iter_mut()
        .zip([(2, 3), (4, 13), (2, 2), (4, 9), (5, 1), (3, 2)])
    {
        reads.sites.sort_unstable();
        reads.sites.dedup();
        if reads.sites.len() != count {
            return Err(format!(
                "expected {count} clip experiment reads, found {}",
                reads.sites.len()
            ));
        }
        x86_entry(image, reads.target, arity)?;
    }
    for reader in [&found.reads[1], &found.reads[3]] {
        if !image
            .callees(reader.target, Callees::CALLS)
            .contains(&found.reads[5].target)
        {
            return Err("clip experiments do not share a bucket reader".into());
        }
    }
    Ok(found)
}

pub fn install(image: &Image) -> String {
    let found = match locate(image) {
        Ok(found) => found,
        Err(error) => return format!("ClipsEnhancements: {error}"),
    };
    if EXPERIMENTS.get().is_some() {
        return "ClipsEnhancements: experiments already installed".into();
    }
    let handlers = [
        (&FLAG, flag as *const ()),
        (&FLAG_AT, flag_at as *const ()),
        (&AUTO, auto as *const ()),
        (&AUTO_AT, auto_at as *const ()),
        (&AUTO_IN_VIEW, auto_in_view as *const ()),
        (&BUCKET, bucket as *const ()),
    ];
    for (reads, (original, detour)) in found.reads.into_iter().zip(handlers) {
        original.store(reads.target, Ordering::Release);
        for site in reads.sites {
            if let Err(error) = replace_direct_call(image, site, reads.target, detour as usize, || Ok(())) {
                return format!("ClipsEnhancements: {error}");
            }
        }
    }
    let _ = EXPERIMENTS.set(found.descriptors);
    crate::plugins::natives::register("hasClipExperiments", |_| Ok(serde_json::Value::Bool(true)));
    "ClipsEnhancements: clip experiments ready".into()
}

#[test]
fn clip_readers_forward_the_view_and_restore_native_results_when_disabled() {
    #[unsafe(naked)]
    unsafe extern "C" fn view() {
        core::arch::naked_asm!("mov rax, [rsp + 40]", "mov edx, 17", "ret");
    }

    #[unsafe(naked)]
    unsafe extern "C" fn native() {
        core::arch::naked_asm!("mov eax, 1", "mov edx, 2", "ret");
    }

    fn read(reader: unsafe extern "C" fn(), descriptor: usize) -> (usize, usize) {
        let (first, second);
        // SAFETY: the fixture readers use the Win64 shadow space, fifth argument and RAX:RDX return pair.
        unsafe {
            core::arch::asm!(
                "sub rsp, 48",
                "mov qword ptr [rsp + 32], 41",
                "call {reader}",
                "add rsp, 48",
                reader = in(reg) reader,
                inlateout("rdx") descriptor => second,
                lateout("rax") first,
                clobber_abi("C"),
            );
        }
        (first, second)
    }

    let _home = settings_model::tests::Home::new("clip-experiments");
    EXPERIMENTS
        .set(BTreeMap::from([(10, 0), (20, 1), (30, 2), (40, 3)]))
        .unwrap();
    AUTO_IN_VIEW.store(view as *const () as usize, Ordering::Release);
    for slot in [&FLAG, &FLAG_AT, &AUTO, &AUTO_AT, &BUCKET] {
        slot.store(native as *const () as usize, Ordering::Release);
    }
    let enabled = "plugins.ClipsEnhancements.enabled";
    settings_model::set(enabled, true);
    for (_, key, _) in SETTINGS {
        settings_model::remove(key);
    }
    assert_eq!(read(auto, 10), (1, 0));
    assert_eq!(read(auto_at, 10), (1, 0));
    assert_eq!(read(auto_in_view, 10), (1, 0));
    assert_eq!(read(bucket, 10), (1, 1));
    assert_eq!(read(flag, 99), (1, 2));
    for (i, (_, key, _)) in SETTINGS.iter().enumerate().skip(1) {
        let descriptor = (i + 1) * 10;
        assert_eq!(read(flag, descriptor), (0, 0));
        settings_model::set(key, true);
        assert_eq!(read(flag_at, descriptor), (1, 0));
        settings_model::remove(key);
    }
    settings_model::set(SETTINGS[0].1, false);
    assert_eq!(read(auto_at, 10), (0, 0));
    assert_eq!(read(bucket, 10), (1, 0));
    settings_model::set(enabled, false);
    assert_eq!(read(auto_in_view, 10), (41, 17));
    assert_eq!(read(bucket, 10), (1, 2));
    settings_model::remove(SETTINGS[0].1);
}

#[test]
fn locates_clip_experiments() {
    let Some((_memory, image)) = crate::utils::image::testing::load("EQUICORD_TEST_PE") else {
        return;
    };
    let found = locate(&image).unwrap();
    let mut pins = crate::utils::pins::Pins::open(&image, "clip_experiments");
    for (name, reads) in ["flag", "flag_at", "auto", "auto_at", "auto_in_view", "bucket"]
        .into_iter()
        .zip(found.reads)
    {
        pins.address(name, reads.target);
        pins.addresses(&format!("{name}_read"), reads.sites);
    }
}

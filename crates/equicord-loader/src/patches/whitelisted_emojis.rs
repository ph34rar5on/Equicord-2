use std::collections::BTreeSet;
use std::mem::MaybeUninit;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::{better_plus_reacts, locate::caller_functions};
use crate::api::{datastore, settings_model, state};
use crate::plugin_api::{extensions, frecency};
use crate::utils::arguments;
use crate::utils::flow::{self, Holder, Value};
use crate::utils::hook::Hook;
use crate::utils::image::{Callees, Image};
use crate::utils::ops::{Op, Operand};

const STRIDE: usize = 80;
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static DROP_SLICE: OnceLock<unsafe extern "C-unwind" fn(*mut Entry, usize)> = OnceLock::new();

#[repr(C)]
struct Entry {
    prefix: [MaybeUninit<u8>; 32],
    kind: u64,
    data: [MaybeUninit<usize>; 5],
}

const _: () = assert!(size_of::<Entry>() == STRIDE);

#[repr(C)]
struct Results {
    capacity: usize,
    entries: *mut Entry,
    len: usize,
}

impl Results {
    unsafe fn items(&mut self) -> Option<&mut [Entry]> {
        if self.len == 0
            || self.len > self.capacity
            || self.len > 65536
            || self.entries.is_null()
            || !self.entries.is_aligned()
        {
            return None;
        }
        // SAFETY: Phoenix passes the exclusive initialized prefix of the emoji Vec to its sorter.
        Some(unsafe { std::slice::from_raw_parts_mut(self.entries, self.len) })
    }

    unsafe fn truncate(&mut self, kept: usize, release: unsafe extern "C-unwind" fn(*mut Entry, usize)) {
        if kept < self.len {
            let removed = self.len - kept;
            self.len = kept;
            // SAFETY: the native truncation helper drops only the removed tail and leaves capacity alone.
            unsafe { release(self.entries.add(kept), removed) };
        }
    }
}

#[derive(Default)]
struct Whitelist {
    unicode: bool,
    server: bool,
    names: BTreeSet<String>,
    ids: BTreeSet<usize>,
}

impl Whitelist {
    fn current() -> Option<Self> {
        let enabled = settings_model::get_or("plugins.WhitelistedEmojis.enabled", false);
        let mut list = Self {
            unicode: enabled && settings_model::get_or("plugins.WhitelistedEmojis.defaultEmojis", true),
            server: enabled && settings_model::get_or("plugins.WhitelistedEmojis.serverEmojis", true),
            ..Self::default()
        };
        if (list.unicode || list.server)
            && let Some(serde_json::Value::Array(saved)) = datastore::get(None, "whitelisted-emojis")
        {
            for item in saved {
                if let Some(id) = item["id"].as_str().and_then(|id| id.parse().ok()) {
                    list.ids.insert(id);
                }
                for key in ["name", "surrogates"] {
                    if let Some(value) = item[key].as_str() {
                        list.names.insert(value.to_owned());
                    }
                }
            }
        }
        if settings_model::get_or("plugins.NoServerEmojis.enabled", false) {
            let scope = settings_model::value("plugins.NoServerEmojis.shownEmojis");
            match scope.as_ref().and_then(|value| value.as_str()).unwrap_or("onlyUnicode") {
                "onlyUnicode" => {
                    list.server = true;
                    list.ids.clear();
                }
                "currentServer" => {
                    let channel = extensions::live_context().channel_id;
                    let guild = state::channel_guild_id(channel)
                        .map(|id| state::query("guild", &id.to_string(), ""))
                        .unwrap_or_default();
                    list.ids = guild["emojis"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|emoji| emoji["id"].as_str()?.parse().ok())
                        .filter(|id| !list.server || list.ids.contains(id))
                        .collect();
                    list.server = true;
                }
                _ => {}
            }
        }
        (list.unicode || list.server).then_some(list)
    }
}

unsafe fn filter(
    results: &mut Results,
    list: &Whitelist,
    unicode: impl Fn(usize) -> Option<(&'static str, &'static str)>,
    release: unsafe extern "C-unwind" fn(*mut Entry, usize),
) {
    // SAFETY: the matched sorter owns this vector and its initialized entries.
    let Some(entries) = (unsafe { results.items() }) else {
        return;
    };
    let mut kept = 0;
    for index in 0..entries.len() {
        let entry = &entries[index];
        // SAFETY: the formatter reads a table pointer for Unicode and a snowflake for custom emoji.
        let keep = match entry.kind {
            2 if list.unicode => unicode(unsafe { entry.data[0].assume_init() })
                .is_none_or(|(emoji, name)| list.names.contains(emoji) || list.names.contains(name)),
            0 | 1 if list.server => list.ids.contains(&unsafe { entry.data[3].assume_init() }),
            _ => true,
        };
        if keep {
            entries.swap(index, kept);
            kept += 1;
        }
    }
    // SAFETY: only rejected entries remain after the kept prefix.
    unsafe { results.truncate(kept, release) };
}

unsafe fn favorites_first(
    results: &mut Results,
    limit: usize,
    favorites: &[String],
    unicode: impl Fn(usize) -> Option<(&'static str, &'static str)>,
    release: unsafe extern "C-unwind" fn(*mut Entry, usize),
) {
    // SAFETY: the native sorter returned the same initialized vector in ranked order.
    let Some(entries) = (unsafe { results.items() }) else {
        return;
    };
    let ids: BTreeSet<usize> = favorites.iter().filter_map(|item| item.parse().ok()).collect();
    let names: BTreeSet<_> = favorites.iter().map(String::as_str).collect();
    entries.sort_by_cached_key(|entry| {
        // SAFETY: the emoji mapper reads these fields for the corresponding variant.
        let favorite = match entry.kind {
            2 => unicode(unsafe { entry.data[0].assume_init() })
                .is_some_and(|(emoji, name)| names.contains(emoji) || names.contains(name)),
            0 | 1 => ids.contains(&unsafe { entry.data[3].assume_init() }),
            _ => false,
        };
        !favorite
    });
    if limit != 0 {
        // SAFETY: sorting moves whole entries, leaving the discarded tail initialized.
        unsafe { results.truncate(limit, release) };
    }
}

unsafe extern "C-unwind" fn sort(results: *mut Results, limit: usize) {
    // SAFETY: Hook publishes the verified two-argument sorter before dispatching here.
    let original: unsafe extern "C-unwind" fn(*mut Results, usize) =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    if let Some(&release) = DROP_SLICE.get()
        && !results.is_null()
    {
        if let Some(list) = Whitelist::current() {
            // SAFETY: the matched sorter owns the emoji Vec for this call.
            unsafe { filter(&mut *results, &list, better_plus_reacts::unicode, release) };
        }
        if settings_model::get("plugins.FavoriteEmojiFirst.enabled") {
            let favorites = frecency::favorite_emojis();
            // SAFETY: the matched sorter owns the emoji Vec for this call.
            if !favorites.is_empty()
                && let Some(len) = unsafe { (*results).items() }.map(|items| items.len())
            {
                // SAFETY: the full length retains all entries until favorites have been ranked.
                unsafe {
                    original(results, len);
                    favorites_first(&mut *results, limit, &favorites, better_plus_reacts::unicode, release);
                }
                return;
            }
        }
    }
    // SAFETY: forward the same vector and result limit to the trampoline.
    unsafe { original(results, limit) };
}

pub fn install(image: &Image) -> String {
    let targets = match locate(image) {
        Ok(targets) => targets,
        Err(error) => return format!("WhitelistedEmojis: {error}"),
    };
    // SAFETY: the sorter passes the first discarded entry and count to this slice destructor.
    let _ = DROP_SLICE.set(unsafe {
        std::mem::transmute::<usize, unsafe extern "C-unwind" fn(*mut Entry, usize)>(targets.drop_slice)
    });
    // SAFETY: locate checks the sorter ABI, vector fields and element stride.
    match unsafe { Hook::install(targets.sort, sort as *const () as usize, &ORIGINAL) } {
        Ok(hook) => {
            std::mem::forget(hook);
            "WhitelistedEmojis: ready".into()
        }
        Err(error) => format!("WhitelistedEmojis: {error}"),
    }
}

#[derive(Debug)]
struct Targets {
    sort: usize,
    drop_slice: usize,
}

fn locate(image: &Image) -> Result<Targets, String> {
    let start = better_plus_reacts::table_start(image)?;
    let mut readers = BTreeSet::new();
    for offset in (0..better_plus_reacts::ENTRY).step_by(8) {
        readers.extend(
            image
                .lea_refs(start + offset)
                .into_iter()
                .filter_map(|site| image.function_start(site)),
        );
    }
    for _ in 0..2 {
        readers = readers
            .into_iter()
            .flat_map(|target| caller_functions(image, target))
            .collect();
    }
    let mut roots = BTreeSet::new();
    for (root, _) in image.functions_in_file(b"crates/expressions/src/autocomplete.rs") {
        for collect in image.callees(root, Callees::CALLS) {
            for extend in image.callees(collect, Callees::CALLS) {
                if readers.contains(&extend) {
                    roots.insert((root, extend));
                }
            }
        }
    }
    let [(root, extend)] = roots.into_iter().collect::<Vec<_>>()[..] else {
        return Err("emoji result builder not unique".into());
    };
    let (_, end) = image.function_bounds(extend).ok_or("missing emoji mapper")?;
    let mut fields = BTreeSet::new();
    let mut tag = None;
    let mut unicode = false;
    let mut tone = false;
    let mut custom = false;
    let mut stride = false;
    flow::walk::<()>(image, extend, end, |ins, _| {
        match ins.op {
            Op::Address { target, .. } => {
                tone |= image.read(target + 2, 12) == Some(b"::skin-tone-");
                custom |= image.read(target, 13) == Some(b"a\x01<\xc0\x01:\xc0\x01:\xc0\x01>\0");
            }
            Op::Load { dst, pair, mem, size } => {
                fields.insert((mem.base, mem.accessed(), size));
                if pair.is_some() {
                    fields.insert((mem.base, mem.accessed() + i64::from(size), size));
                }
                if mem.accessed() == 32 && size == 8 {
                    tag = Some((dst, mem.base));
                }
            }
            Op::Add { src, imm, .. } if imm == STRIDE as i64 => {
                stride |= tag.is_some_and(|(_, base)| base == Some(src))
                    && [32, 40, 48, 56, 64]
                        .iter()
                        .all(|&at| fields.contains(&(Some(src), at, 8)));
            }
            Op::Compare {
                lhs: Operand::Reg(reg),
                rhs: Operand::Imm(2),
            } if stride => {
                unicode |= tag.is_some_and(|(dst, _)| dst == reg);
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    if image.arm64 {
        // The two format strings are put together from a page and an offset, so their references are looked up.
        let formats = |text: &[u8], before: usize| {
            image
                .find(text)
                .into_iter()
                .flat_map(|at| image.lea_refs(at - before))
                .any(|site| (extend..end).contains(&site))
        };
        tone = formats(b"::skin-tone-", 2);
        custom = formats(b"\x01<\xc0\x01:\xc0\x01:\xc0\x01>\0", 0);
    }
    if !tone || !custom || !unicode {
        return Err("unrecognized emoji result layout".into());
    }
    let mut found = Vec::new();
    for sort in image.callees(root, Callees::CALLS) {
        let Some((start, end)) = image.function_bounds(sort) else {
            continue;
        };
        if start != sort || end - start > 256 {
            continue;
        }
        let calls = image.branches(start, end, Callees::CALLS);
        let [(compare, _), (release, drop_slice)] = calls[..] else {
            continue;
        };
        let mut reads = false;
        let mut writes = false;
        flow::walk::<()>(image, start, end, |ins, state| {
            if ins.at == compare {
                reads = matches!(
                    state.argument(0),
                    Value::Loaded {
                        from: Holder::Argument(0),
                        offset: 8,
                        size: 8
                    }
                ) && matches!(
                    state.argument(1),
                    Value::Loaded {
                        from: Holder::Argument(0),
                        offset: 16,
                        size: 8
                    }
                );
            }
            if let Op::Store {
                mem,
                size: 8,
                src: Operand::Reg(reg),
                ..
            } = ins.op
                && ins.at > compare
                && ins.at < release
                && state.value(reg) == Value::Argument(1)
                && matches!(
                    state.address(mem, 0),
                    Value::Offset {
                        from: Holder::Argument(0),
                        offset: 16
                    }
                )
            {
                writes = true;
            }
            ControlFlow::Continue(())
        });
        if !reads
            || !writes
            || caller_functions(image, sort) != BTreeSet::from([root])
            || !image.pointer_refs(sort).is_empty()
        {
            continue;
        }
        let Some((a, b)) = image.function_bounds(drop_slice) else {
            continue;
        };
        let mut step = false;
        let mut drops = false;
        flow::walk::<()>(image, a, b, |ins, _| {
            if matches!(ins.op, Op::Call(_)) {
                drops = true;
            }
            if let Op::Add { dst, src, imm } = ins.op
                && dst == src
                && imm == STRIDE as i64
            {
                step = true;
            }
            ControlFlow::Continue(())
        });
        if step && drops {
            found.push(Targets { sort, drop_slice });
        }
    }
    let [target] = found.try_into().map_err(|_| "emoji sort and truncation not unique")?;
    for entry in [target.sort, target.drop_slice] {
        arguments::forwards(image, entry, 2).map_err(|e| e.describe("emoji suggestions"))?;
    }
    Ok(target)
}

#[test]
fn whitelisted_emojis_locates_the_emoji_sort_and_release() {
    for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_MACHO"] {
        let Some((_mem, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let target = locate(&image).unwrap();
        let mut pins = crate::utils::pins::Pins::open(&image, "whitelisted_emojis");
        pins.address("sort", target.sort);
        pins.address("drop_slice", target.drop_slice);
    }
}

#[test]
#[cfg(feature = "quickjs")]
fn no_server_emojis_limits_suggestions_to_the_active_guild() {
    use serde_json::json;
    let _lock = settings_model::tests::LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let enabled = "plugins.NoServerEmojis.enabled";
    let scope = "plugins.NoServerEmojis.shownEmojis";
    let whitelist = "plugins.WhitelistedEmojis.enabled";
    settings_model::set(whitelist, false);
    settings_model::set(enabled, true);
    settings_model::remove(scope);
    let list = Whitelist::current().unwrap();
    assert!(list.server && !list.unicode && list.ids.is_empty());
    settings_model::put(scope, json!("all"));
    assert!(Whitelist::current().is_none());
    settings_model::put(scope, json!("currentServer"));
    state::reset();
    state::ingest("READY",&json!({"guilds":[
        {"id":"300000000000000010","channels":[{"id":"300000000000000011","type":0}],"emojis":[{"id":"20"},{"id":"22"}]},
        {"id":"300000000000000012","channels":[{"id":"300000000000000013","type":0}],"emojis":[{"id":"21"}]}
    ]}).to_string());
    extensions::record_active_channel(300000000000000011);
    assert_eq!(Whitelist::current().unwrap().ids, BTreeSet::from([20, 22]));
    state::ingest(
        "GUILD_EMOJIS_UPDATE",
        r#"{"guild_id":"300000000000000010","emojis":[{"id":"23"}]}"#,
    );
    assert_eq!(Whitelist::current().unwrap().ids, BTreeSet::from([23]));
    extensions::record_active_channel(300000000000000013);
    assert_eq!(Whitelist::current().unwrap().ids, BTreeSet::from([21]));
    extensions::clear_active_channel();
    assert!(Whitelist::current().unwrap().ids.is_empty());
    for key in [enabled, scope, whitelist] {
        settings_model::remove(key);
    }
    state::reset();
}

#[test]
fn favorite_emoji_first_ranks_before_truncation_and_keeps_native_order() {
    unsafe extern "C-unwind" fn release(first: *mut Entry, count: usize) {
        // SAFETY: the test passes only the discarded tail of its local array.
        for entry in unsafe { std::slice::from_raw_parts_mut(first, count) } {
            entry.kind = 99;
        }
    }
    let favorites = ["21".to_owned(), "fire".to_owned(), "😄".to_owned(), "22".to_owned()];
    for (limit, expected) in [
        (3, vec![11, 21, 10]),
        (0, vec![11, 21, 10, 22, 20, 12]),
        (8, vec![11, 21, 10, 22, 20, 12]),
    ] {
        let mut entries = [(0, 20), (2, 11), (1, 21), (2, 12), (2, 10), (0, 22)].map(|(kind, id)| Entry {
            prefix: [MaybeUninit::uninit(); 32],
            kind,
            data: [MaybeUninit::new(id); 5],
        });
        let mut results = Results {
            capacity: entries.len(),
            entries: entries.as_mut_ptr(),
            len: entries.len(),
        };
        // SAFETY: each test entry stores its ID in every data word and outlives the sort.
        let kept: Vec<_> = unsafe {
            favorites_first(
                &mut results,
                limit,
                &favorites,
                |slot| match slot {
                    10 => Some(("😄", "smile")),
                    11 => Some(("🔥", "fire")),
                    _ => None,
                },
                release,
            );
            entries[..results.len].iter().map(|e| e.data[0].assume_init()).collect()
        };
        assert_eq!(kept, expected);
        assert!(entries[results.len..].iter().all(|e| e.kind == 99));
    }
}

#[test]
fn whitelisted_emojis_keep_the_order_and_release_only_excluded_results() {
    unsafe extern "C-unwind" fn release(first: *mut Entry, count: usize) {
        // SAFETY: the test passes only the removed tail of its local array.
        for entry in unsafe { std::slice::from_raw_parts_mut(first, count) } {
            entry.kind = 99;
        }
    }
    let list = Whitelist {
        names: BTreeSet::from(["fire".into()]),
        ids: BTreeSet::from([20]),
        ..Default::default()
    };
    for (unicode, server, expected) in [
        (false, false, vec![10, 11, 20, 21, 22]),
        (true, false, vec![11, 20, 21, 22]),
        (false, true, vec![10, 11, 20, 22]),
        (true, true, vec![11, 20, 22]),
    ] {
        let list = Whitelist {
            unicode,
            server,
            names: list.names.clone(),
            ids: list.ids.clone(),
        };
        let mut entries = [(2, 10), (2, 11), (0, 20), (1, 21), (2, 22)].map(|(kind, id)| Entry {
            prefix: [MaybeUninit::uninit(); 32],
            kind,
            data: [MaybeUninit::new(id); 5],
        });
        let mut results = Results {
            capacity: entries.len(),
            entries: entries.as_mut_ptr(),
            len: entries.len(),
        };
        // SAFETY: the local entries initialize every inspected field and outlive this call.
        unsafe {
            filter(
                &mut results,
                &list,
                |slot| match slot {
                    10 => Some(("😄", "smile")),
                    11 => Some(("🔥", "fire")),
                    _ => None,
                },
                release,
            );
        }
        // SAFETY: each synthetic entry stores its ID in every data word.
        let kept: Vec<_> = entries[..results.len]
            .iter()
            .map(|e| unsafe { e.data[0].assume_init() })
            .collect();
        assert_eq!(kept, expected);
        assert!(entries[results.len..].iter().all(|e| e.kind == 99));
    }
}

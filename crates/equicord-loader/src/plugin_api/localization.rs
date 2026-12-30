//! Read plain labels from the running client's locale assets. Never persist translated strings.
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::utils::image::Image;
use serde_json::Value;

type Directory = HashMap<String, (usize, usize)>;

// Locate the same path/index directory used by the native asset loader. Different
// assets can share a payload, so follow the stored index rather than the row number.
fn directory(image: &Image) -> Option<Directory> {
    let first = b"activities/activities_tile_refresh.svg";
    for path in image.find(first) {
        let mut record = path.to_le_bytes().to_vec();
        record.extend(first.len().to_le_bytes());
        record.extend(0usize.to_le_bytes());
        for names in image.find(&record) {
            for bundle in image.find(&names.to_le_bytes()) {
                if let Some(dir) = read_directory(image, bundle) {
                    return Some(dir);
                }
            }
        }
    }
    None
}

fn read_directory(image: &Image, bundle: usize) -> Option<Directory> {
    let header = image.read(bundle, 64)?;
    let field = |i: usize| usize::from_le_bytes(header[i..i + 8].try_into().unwrap());
    let (count, files) = (field(8), field(24));
    if !(1..=65536).contains(&count) || !(1..=count).contains(&files) {
        return None;
    }
    let names = image.read(field(0), count * 24)?;
    let records = image.read(field(16), files * 16)?;
    let data = field(48);
    image.read(data, field(56))?;
    let mut dir = HashMap::new();
    for row in names.as_chunks::<24>().0 {
        let word = |i: usize| usize::from_le_bytes(row[i..i + 8].try_into().unwrap());
        let path = std::str::from_utf8(image.read(word(0), word(8))?).ok()?;
        let Some(key) = path.strip_prefix("locales/").and_then(|p| p.strip_suffix(".slots")) else {
            continue;
        };
        let index = word(16);
        if index >= files {
            return None;
        }
        let file = &records[index * 16..][..16];
        let number = |i: usize| u32::from_le_bytes(file[i..i + 4].try_into().unwrap()) as usize;
        let (start, end, size, compression) = (number(0), number(4), number(8), number(12));
        if compression == 0 && end <= field(56) && end.checked_sub(start) == Some(size) {
            dir.insert(key.to_owned(), (data.checked_add(start)?, size));
        }
    }
    dir.contains_key("common/en-GB").then_some(dir)
}

fn lookup(image: &Image, dir: &Directory, locale: &str, request: &Value) -> Value {
    let mut result = serde_json::Map::new();
    for (domain, keys) in request.as_object().into_iter().flatten() {
        let read = |language: &str| {
            let &(addr, len) = dir.get(&format!("{domain}/{language}"))?;
            std::str::from_utf8(image.read(addr, len)?).ok()
        };
        let (Some(source), Some(target), Some(keys)) = (read("en-GB"), read(locale), keys.as_array()) else {
            continue;
        };
        let wanted: std::collections::HashSet<_> = keys.iter().filter_map(Value::as_str).collect();
        for (key, translated) in labels(source, target, &wanted) {
            result
                .entry(key)
                .or_insert_with(|| Value::String(translated.to_owned()));
        }
    }
    Value::Object(result)
}

fn labels<'a>(source: &'a str, target: &'a str, wanted: &std::collections::HashSet<&str>) -> Vec<(&'a str, &'a str)> {
    if source.matches('\0').count() != target.matches('\0').count() {
        return Vec::new();
    }
    source
        .split('\0')
        .zip(target.split('\0'))
        .filter(|(key, text)| wanted.contains(key) && !text.is_empty() && !text.contains(['{', '}']))
        .collect()
}

pub(crate) fn native_labels(request: &Value) -> Value {
    static DIR: OnceLock<Option<Directory>> = OnceLock::new();
    let locale = super::user_settings::get_setting("localization", "locale");
    let Some(locale) = locale.as_str().filter(|&value| value != "en-US") else {
        return Value::Null;
    };
    let Some(image) = Image::host() else { return Value::Null };
    let Some(dir) = DIR.get_or_init(|| directory(&image)) else {
        return Value::Null;
    };
    lookup(&image, dir, locale, request)
}

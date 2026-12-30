use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use super::natives;
use crate::patches::auto_zipper::{ZipDirectory, crc32};

const LIMIT: u64 = 1 << 30;

struct Download {
    name: String,
    spool: File,
    crc: u32,
    length: u64,
}

impl Download {
    fn read(
        name: String,
        mut reader: impl Read,
        buffer: &mut [u8],
        bytes: &AtomicU64,
        limit: u64,
    ) -> io::Result<Option<Self>> {
        let mut spool = temporary_file()?;
        let mut length = 0;
        let mut crc = 0;
        loop {
            let n = match reader.read(buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    bytes.fetch_sub(length, Ordering::Relaxed);
                    return Ok(None);
                }
            };
            if bytes.fetch_add(n as u64, Ordering::Relaxed) + n as u64 > limit {
                return Err(io::Error::other("Attachments exceed 1 GiB"));
            }
            length += n as u64;
            crc = crc32(crc, &buffer[..n]);
            spool.write_all(&buffer[..n])?;
        }
        spool.rewind()?;
        Ok(Some(Self {
            name,
            spool,
            crc,
            length,
        }))
    }
}

fn collect<R: Read>(
    files: &[Value],
    limit: u64,
    fetch: impl Fn(&str) -> Option<R> + Sync,
) -> io::Result<Vec<Download>> {
    let mut used = BTreeSet::new();
    let names = files.iter().map(|file| {
        let raw = natives::sanitize_download_filename(file["name"].as_str().unwrap_or("download"));
        let (stem, ext) = raw.split_at(raw.rfind('.').unwrap_or(raw.len()));
        let mut name = raw.clone();
        let mut suffix = 1;
        while !used.insert(name.to_lowercase()) {
            name = format!("{stem}_{suffix}{ext}");
            suffix += 1;
        }
        name
    });
    let mut results = Vec::with_capacity(files.len());
    results.resize_with(files.len(), || None);
    let bytes = AtomicU64::new(0);
    let queue = Mutex::new(files.iter().zip(names).zip(&mut results));
    let download = || -> io::Result<()> {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let Some(((file, name), result)) = queue.lock().unwrap_or_else(|e| e.into_inner()).next() else {
                return Ok(());
            };
            let Some(urls) = file["urls"].as_array() else { continue };
            let Some(reader) = urls
                .iter()
                .take(2)
                .filter_map(Value::as_str)
                .filter(|url| attachment_url(url))
                .find_map(&fetch)
            else {
                continue;
            };
            *result = Download::read(name, reader, &mut buffer, &bytes, limit)?;
        }
    };
    std::thread::scope(|scope| -> io::Result<()> {
        let mut workers = Vec::new();
        for _ in 0..files.len().min(4) {
            workers.push(std::thread::Builder::new().spawn_scoped(scope, download)?);
        }
        for worker in workers {
            worker
                .join()
                .map_err(|_| io::Error::other("Attachment download failed"))??;
        }
        Ok(())
    })?;
    let saved: Vec<_> = results.into_iter().flatten().collect();
    if saved.is_empty() {
        return Err(io::Error::other("Could not download any attachments."));
    }
    Ok(saved)
}

fn write_files(mut output: impl Write, downloads: Vec<Download>) -> io::Result<()> {
    let zip = downloads.len() > 1;
    let mut directory = ZipDirectory::default();
    let mut offset = 0;
    for file in downloads {
        if zip {
            let header = directory.entry(&file.name, offset, file.crc, file.length as u32, None);
            output.write_all(&header)?;
            offset += (ZipDirectory::LOCAL_HEADER_SIZE + file.name.len() as u64 + file.length) as u32;
        }
        write_download(file.spool, file.length, &mut output)?;
    }
    if zip {
        output.write_all(&directory.finish(offset))?;
    }
    Ok(())
}

pub(super) fn temporary_file() -> io::Result<File> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    let path = std::env::temp_dir().join(format!("equicord-{:032x}", u128::from_le_bytes(random)));
    let mut options = File::options();
    options.create_new(true).read(true).write(true);
    #[cfg(windows)]
    {
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, FILE_FLAG_DELETE_ON_CLOSE);
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let spool = options.open(&path)?;
    #[cfg(unix)]
    std::fs::remove_file(path)?;
    Ok(spool)
}

fn attachment_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .proxy(None)
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into()
}

fn attachment_url(url: &str) -> bool {
    matches!(
        crate::api::fetch::origin(url).as_deref(),
        Ok("https://cdn.discordapp.com" | "https://media.discordapp.net")
    )
}

fn attachment_name(url: &str, hint: Option<&str>) -> Option<String> {
    if !attachment_url(url) {
        return None;
    }
    if let Some(name) = hint.filter(|s| !s.trim().is_empty()) {
        return Some(natives::sanitize_download_filename(name));
    }
    let path = url.split(['?', '#']).next()?;
    let mut rest = path.split_once("://")?.1.rsplit_once('/').map_or("", |(_, name)| name);
    let mut bytes = Vec::with_capacity(rest.len());
    while let Some((part, suffix)) = rest.split_once('%') {
        bytes.extend_from_slice(part.as_bytes());
        if let Some(hex) = suffix.get(..2)
            && hex.as_bytes()[0].is_ascii_hexdigit()
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            bytes.push(byte);
            rest = &suffix[2..];
        } else {
            bytes.push(b'%');
            rest = suffix;
        }
    }
    bytes.extend_from_slice(rest.as_bytes());
    Some(natives::sanitize_download_filename(&String::from_utf8_lossy(&bytes)))
}

fn write_download(spool: File, length: u64, mut output: impl Write) -> io::Result<()> {
    if io::copy(&mut spool.take(length), &mut output)? != length {
        return Err(io::Error::other("Incomplete attachment download"));
    }
    Ok(())
}

fn save_attachment(mut reader: impl Read, path: &Path) -> io::Result<()> {
    let mut spool = temporary_file()?;
    let length = io::copy(&mut reader, &mut spool)?;
    spool.rewind()?;
    write_download(spool, length, File::create(path)?)
}

pub(super) fn download_attachment(args: &Value) -> Result<Value, String> {
    let Some(url) = args[0].as_str() else {
        return Ok(Value::Bool(false));
    };
    let Some(name) = attachment_name(url, args[1].as_str()) else {
        return Ok(Value::Bool(false));
    };
    let url = url.to_owned();
    std::thread::Builder::new()
        .spawn(move || {
            let Some(path) = crate::components::settings::tabs::backup_restore::save_path(&name) else {
                return;
            };
            let response = attachment_agent().get(&url).call();
            let Some(response) = response.ok().filter(|r| r.status().as_u16() == 200) else {
                let _ = natives::call("openExternal", &json!([url]));
                return;
            };
            if let Err(err) = save_attachment(response.into_body().into_reader(), &path) {
                let _ = natives::call(
                    "showToast",
                    &json!([format!("Could not save {name}: {err}"), "critical"]),
                );
            }
        })
        .map_err(|_| "Could not start attachment download".to_owned())?;
    Ok(Value::Bool(true))
}

fn save(message: u64, files: &[Value]) -> io::Result<Option<usize>> {
    let agent = attachment_agent();
    let downloads = collect(files, LIMIT, |url| {
        let response = agent.get(url).call().ok()?;
        response
            .status()
            .is_success()
            .then(|| response.into_body().into_reader())
    })?;
    let count = downloads.len();
    let name = match downloads.as_slice() {
        [single] => single.name.clone(),
        _ => format!("attachments-{message}.zip"),
    };
    let Some(path) = crate::components::settings::tabs::backup_restore::save_path(&name) else {
        return Ok(None);
    };
    write_files(File::create(path)?, downloads)?;
    Ok(Some(count))
}

pub(super) fn download(args: &Value) -> Result<Value, String> {
    let message = args[0]
        .as_str()
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or("Invalid message ID")?;
    let files = args[1]
        .as_array()
        .filter(|files| (1..=100).contains(&files.len()))
        .ok_or("Invalid attachments")?;
    let files = files.clone();
    std::thread::Builder::new()
        .spawn(move || {
            let result = save(message, &files);
            let total = files.len();
            let toast = match result {
                Ok(None) => return,
                Ok(Some(n)) if n < total => json!([
                    format!("Saved {n} of {total} attachments. {} failed.", total - n),
                    "critical"
                ]),
                Ok(Some(1)) => json!(["Saved 1 attachment.", "success"]),
                Ok(Some(n)) => json!([format!("Saved {n} attachments."), "success"]),
                Err(error) => json!([error.to_string(), "critical"]),
            };
            let _ = natives::call("showToast", &toast);
        })
        .map_err(|_| "Could not start attachment download".to_owned())?;
    Ok(Value::Bool(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Condvar;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn direct_file_download_checks_the_origin_and_decodes_only_the_filename() {
        for url in [
            "http://cdn.discordapp.com/a",
            "https://media.discordapp.net.example.org/a",
            "https://cdn.discordapp.com@other.example/a",
            "https://other.example@cdn.discordapp.com/a",
            "https://cdn.discordapp.com:9999/a",
            "file:///tmp/a",
        ] {
            assert_eq!(attachment_name(url, Some("valid.txt")), None);
        }
        for (url, hint, expected) in [
            (
                "https://cdn.discordapp.com/attachments/1/2/a%20b%2B%E2%9C%93.txt?ex=2&hm=/ignored",
                None,
                "a b+✓.txt",
            ),
            (
                "https://media.discordapp.net/attachments/1/2/a.txt",
                Some("../real.txt"),
                "real.txt",
            ),
            ("https://cdn.discordapp.com/..%2F..%5Cname.txt", None, "name.txt"),
            ("https://cdn.discordapp.com/100%real.txt", None, "100%real.txt"),
            ("https://cdn.discordapp.com/100%+1.txt", None, "100%+1.txt"),
            ("https://cdn.discordapp.com/", None, "download"),
        ] {
            assert_eq!(attachment_name(url, hint).as_deref(), Some(expected));
        }
    }

    struct Broken;

    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }

    #[test]
    fn failed_transfers_release_their_share_of_the_byte_limit() {
        let bytes = AtomicU64::new(2);
        let mut buffer = [0; 3];
        let reader = b"123".as_slice().chain(Broken);
        let failed = Download::read("a".into(), reader, &mut buffer, &bytes, 5).unwrap();
        assert!(failed.is_none());
        assert_eq!(bytes.load(Ordering::Relaxed), 2);
        let saved = Download::read("b".into(), b"abc".as_slice(), &mut buffer, &bytes, 5)
            .unwrap()
            .unwrap();
        assert_eq!(saved.length, 3);
        assert_eq!(bytes.load(Ordering::Relaxed), 5);
    }

    #[test]
    fn direct_file_download_waits_for_the_full_response_before_replacing_a_file() {
        let path = std::env::temp_dir().join(format!("eq-attachment-{}", std::process::id()));
        File::create_new(&path).unwrap().write_all(b"original").unwrap();
        assert!(save_attachment(b"part".as_slice().chain(Broken), &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        save_attachment(b"new".as_slice(), &path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn stores_distinct_flat_names_and_a_directory_for_successful_files() {
        let files = [
            json!({"name":"../a.txt","urls":["https://media.discordapp.net/one"]}),
            json!({"name":"b.txt","urls":["https://cdn.discordapp.com.example.org/two"]}),
            json!({"name":"A.txt","urls":["https://media.discordapp.net/bad","https://cdn.discordapp.com/three"]}),
        ];
        let downloads = collect(&files, 11, |url| match url {
            "https://media.discordapp.net/one" => Some(&b"123456789"[..]),
            "https://media.discordapp.net/bad" => None,
            "https://cdn.discordapp.com/three" => Some(&b"hi"[..]),
            _ => panic!("unexpected request"),
        })
        .unwrap();
        assert_eq!(downloads.len(), 2);
        let mut data = Vec::new();
        write_files(&mut data, downloads).unwrap();
        assert_eq!(&data[14..18], &0xcbf43926u32.to_le_bytes());
        assert_eq!(&data[30..44], b"a.txt123456789");
        assert_eq!(&data[74..83], b"A_1.txthi");
        assert_eq!(&data[83..87], b"PK\x01\x02");
        assert_eq!(&data[134 + 42..134 + 46], &44u32.to_le_bytes());
        assert_eq!(&data[data.len() - 6..data.len() - 2], &83u32.to_le_bytes());
    }

    #[test]
    fn no_save_when_all_sources_fail() {
        let files = [
            json!({"name":"a","urls":[null,"https://cdn.discordapp.com/a"]}),
            json!({"name":"b","urls":["https://media.discordapp.net/b"]}),
        ];
        let error = collect(&files, LIMIT, |_| None::<io::Empty>).err().unwrap();
        assert_eq!(error.to_string(), "Could not download any attachments.");
    }

    #[test]
    fn a_single_success_is_saved_without_zip_headers_across_chunks() {
        let files = [
            json!({"name":"../file.bin","urls":["https://cdn.discordapp.com/file"]}),
            json!({"name":"missing","urls":[]}),
        ];
        let mut output = temporary_file().unwrap();
        let size = (32 << 20) + 1;
        let downloads = collect(&files, LIMIT, |_| Some(io::repeat(7).take(size))).unwrap();
        assert_eq!(downloads.len(), 1);
        assert_eq!(downloads[0].name, "file.bin");
        assert_eq!(downloads[0].length, size);
        write_files(&mut output, downloads).unwrap();
        output.rewind().unwrap();
        assert_eq!(io::copy(&mut output, &mut io::sink()).unwrap(), size);
    }

    #[test]
    fn enforces_the_total_on_actual_bytes() {
        let file = json!({"name":"x","urls":["https://cdn.discordapp.com/file"]});
        let result = collect(&[file.clone(), file], 5, |_| Some(&b"123"[..]));
        assert!(result.is_err());
    }

    #[test]
    fn starts_four_requests_and_preserves_order_when_the_first_is_delayed() {
        let files: Vec<_> = (0..7)
            .map(|i| {
                json!({
                    "name": "file.txt",
                    "urls": [format!("https://media.discordapp.net/{i}")]
                })
            })
            .collect();
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let started = Mutex::new(0);
        let arrivals = Condvar::new();
        let downloads = collect(&files, LIMIT, |url| {
            let index = url.rsplit('/').next().unwrap().parse::<usize>().unwrap();
            let current = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(current, Ordering::SeqCst);
            let mut count = started.lock().unwrap();
            *count += 1;
            arrivals.notify_all();
            let target = if index == 0 { 7 } else { 4 };
            let (count, _) = arrivals
                .wait_timeout_while(count, Duration::from_secs(5), |n| *n < target)
                .unwrap();
            assert!(*count >= target);
            active.fetch_sub(1, Ordering::SeqCst);
            (index != 1).then(|| io::repeat(index as u8).take(1))
        })
        .unwrap();
        assert_eq!(peak.load(Ordering::SeqCst), 4);
        assert_eq!(downloads.len(), 6);
        for (mut item, i) in downloads.into_iter().zip([0, 2, 3, 4, 5, 6]) {
            let expected = if i == 0 {
                "file.txt".to_owned()
            } else {
                format!("file_{i}.txt")
            };
            assert_eq!(item.name, expected);
            let mut byte = [0];
            item.spool.read_exact(&mut byte).unwrap();
            assert_eq!(byte, [i]);
        }
    }
}

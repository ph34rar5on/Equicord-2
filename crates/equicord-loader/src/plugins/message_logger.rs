//! Local files belonging to MessageLogger. Only a native picker can change storage roots.
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

use super::natives::reveal_saved_file;
use crate::components::artwork;

#[derive(Default)]
struct Media {
    buffer: VecDeque<(PathBuf, Vec<u8>)>,
    previews: VecDeque<String>,
}

static MEDIA: LazyLock<Mutex<Media>> = LazyLock::new(Mutex::default);
const BUFFER_LIMIT: usize = 32 * 1024 * 1024;

fn forget_media() {
    let mut media = MEDIA.lock().unwrap_or_else(|e| e.into_inner());
    media.buffer.clear();
    for path in media.previews.drain(..) {
        artwork::remove(&path);
    }
}

fn preview(path: &Path, generation: u64) -> Option<String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > BUFFER_LIMIT as u64 {
        return None;
    }
    let mut reader = image::ImageReader::open(path).ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(96 * 1024 * 1024);
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    let thumb = reader.decode().ok()?.thumbnail(360, 240);
    let mut png = io::Cursor::new(Vec::new());
    thumb.write_to(&mut png, image::ImageFormat::Png).ok()?;
    let mut media = MEDIA.lock().unwrap_or_else(|e| e.into_inner());
    if generation != GENERATION.load(Ordering::Acquire) {
        return None;
    }
    let key = format!("equicord/logger/{}.png", NEXT.fetch_add(1, Ordering::Relaxed));
    artwork::add(key.clone(), png.into_inner());
    media.previews.push_back(key.clone());
    if media.previews.len() > 16
        && let Some(old) = media.previews.pop_front()
    {
        artwork::remove(&old);
    }
    Some(key)
}

pub(crate) static ARCHIVE_LOCK: Mutex<()> = Mutex::new(());
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub(crate) fn cancel_pending() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
    forget_media();
}

fn preference(media: bool) -> PathBuf {
    crate::home().join(if media {
        "logger-media.json"
    } else {
        "logger-archive.json"
    })
}

fn root(media: bool) -> PathBuf {
    fs::read(preference(media))
        .ok()
        .and_then(|data| serde_json::from_slice::<PathBuf>(&data).ok())
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| crate::home().join(if media { "message-attachments" } else { "plugins-data" }))
}

pub(crate) fn archive() -> PathBuf {
    root(false).join("MessageLogger.json")
}

#[cfg(windows)]
fn choose_directory() -> Option<PathBuf> {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;

    #[repr(C)]
    struct BrowseInfo {
        owner: *mut c_void,
        root: *const c_void,
        display: *mut u16,
        title: *const u16,
        flags: u32,
        callback: *const c_void,
        param: isize,
        image: i32,
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHBrowseForFolderW(info: *mut BrowseInfo) -> *mut c_void;
        fn SHGetPathFromIDListW(id: *const c_void, path: *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
        fn CoUninitialize();
        fn CoTaskMemFree(ptr: *mut c_void);
    }
    let mut display = [0u16; 260];
    let mut path = [0u16; 260];
    let title: Vec<_> = "Choose a parent folder for Message Logger\0".encode_utf16().collect();
    // SAFETY: this picker runs on its own STA thread. Both MAX_PATH buffers and the title live
    // through the shell calls. Release the returned PIDL and balance successful COM initialization.
    unsafe {
        if CoInitializeEx(std::ptr::null_mut(), 2) < 0 {
            return None;
        }
        let mut info: BrowseInfo = std::mem::zeroed();
        info.display = display.as_mut_ptr();
        info.title = title.as_ptr();
        info.flags = 0x41;
        let id = SHBrowseForFolderW(&mut info);
        let ok = !id.is_null() && SHGetPathFromIDListW(id, path.as_mut_ptr()) != 0;
        CoTaskMemFree(id);
        CoUninitialize();
        if !ok {
            return None;
        }
    }
    let end = path.iter().position(|&c| c == 0)?;
    Some(OsString::from_wide(&path[..end]).into())
}

#[cfg(not(windows))]
fn choose_directory() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let output = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", "POSIX path of (choose folder)"])
        .output()
        .ok()?;
    #[cfg(not(target_os = "macos"))]
    let output = std::process::Command::new("zenity")
        .env_remove("LD_PRELOAD")
        .args(["--file-selection", "--directory"])
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8(output.stdout).ok()?.trim_end());
    (output.status.success() && path.is_absolute()).then_some(path)
}

fn select(media: bool, parent: &Path) -> io::Result<()> {
    let dest = parent.join(if media { "Equicord Attachments" } else { "Equicord Logs" });
    let _guard = ARCHIVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if dest == root(media) {
        return Ok(());
    }
    fs::create_dir_all(&dest)?;
    if !media && archive().exists() {
        let mut src = fs::File::open(archive())?;
        let mut new = fs::File::create_new(dest.join("MessageLogger.json"))?;
        io::copy(&mut src, &mut new)?;
        new.sync_all()?;
    } else if !media && dest.join("MessageLogger.json").exists() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let path = preference(media);
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(&dest)?)?;
    fs::rename(tmp, path)
}

fn media_name(url: &str) -> Option<String> {
    let tail = url
        .strip_prefix("https://cdn.discordapp.com/attachments/")
        .or_else(|| url.strip_prefix("https://media.discordapp.net/attachments/"))?;
    let mut parts = tail.split('?').next()?.split('/');
    let channel = parts.next()?.parse::<u64>().ok()?;
    let attachment = parts.next()?.parse::<u64>().ok()?;
    let ext = parts.next()?.rsplit_once('.')?.1.to_ascii_lowercase();
    if parts.next().is_some() || !allowed_extension(&ext) {
        return None;
    }
    Some(format!("{channel}-{attachment}.{ext}"))
}

fn allowed_extension(ext: &str) -> bool {
    matches!(
        ext,
        "jpeg"
            | "jpg"
            | "webp"
            | "gif"
            | "png"
            | "avif"
            | "mp4"
            | "webm"
            | "mp3"
            | "ogg"
            | "wav"
            | "mov"
            | "flac"
            | "m4a"
    )
}

fn download(dir: &Path, url: &str, limit: u64, generation: u64, buffer: bool) -> io::Result<()> {
    let name = media_name(url).ok_or(io::ErrorKind::InvalidInput)?;
    let dest = dir.join(name);
    if dest.exists() {
        return Ok(());
    }
    let buffered = {
        let mut media = MEDIA.lock().unwrap_or_else(|e| e.into_inner());
        let index = media.buffer.iter().position(|(path, _)| *path == dest);
        if buffer && index.is_some() {
            return Ok(());
        }
        index.and_then(|i| media.buffer.remove(i))
    };
    let mut input: Box<dyn Read> = if let Some((_, bytes)) = buffered {
        Box::new(io::Cursor::new(bytes))
    } else {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        let response = agent.get(url).call().map_err(|_| io::ErrorKind::NotConnected)?;
        if response.status().as_u16() != 200 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Box::new(response.into_body().into_reader())
    };
    if buffer {
        let cap = limit.min(BUFFER_LIMIT as u64);
        let mut bytes = Vec::new();
        input.take(cap + 1).read_to_end(&mut bytes)?;
        let mut media = MEDIA.lock().unwrap_or_else(|e| e.into_inner());
        if generation == GENERATION.load(Ordering::Acquire) && !bytes.is_empty() && bytes.len() as u64 <= cap {
            while media.buffer.len() >= 32
                || media.buffer.iter().map(|(_, b)| b.len()).sum::<usize>() + bytes.len() > BUFFER_LIMIT
            {
                media.buffer.pop_front();
            }
            media.buffer.push_back((dest, bytes));
        }
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    let tmp = dest.with_extension("part");
    let mut file = fs::File::create_new(&tmp)?;
    let result = io::copy(&mut input.by_ref().take(limit + 1), &mut file);
    drop(file);
    if generation == GENERATION.load(Ordering::Acquire) && matches!(result, Ok(n) if n > 0 && n <= limit) {
        let saved = fs::rename(&tmp, dest);
        if saved.is_err() {
            let _ = fs::remove_file(tmp);
        }
        return saved;
    }
    let _ = fs::remove_file(tmp);
    Err(io::ErrorKind::InvalidData.into())
}

fn files(dir: &Path) -> impl Iterator<Item = fs::DirEntry> {
    fs::read_dir(dir).into_iter().flatten().flatten().filter(|entry| {
        let path = entry.path();
        entry.file_type().is_ok_and(|kind| kind.is_file())
            && path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.split_once('-'))
                .is_some_and(|(a, b)| a.parse::<u64>().is_ok() && b.parse::<u64>().is_ok())
            && path.extension().and_then(|s| s.to_str()).is_some_and(allowed_extension)
    })
}

struct Job {
    generation: u64,
    account: u64,
    operation: String,
    url: String,
    limit: u64,
}

fn process(job: Job) -> io::Result<()> {
    let dir = root(true).join(job.account.to_string());
    match job.operation.as_str() {
        "save" => download(&dir, &job.url, job.limit, job.generation, false)?,
        "forget-buffer" => MEDIA.lock().unwrap_or_else(|e| e.into_inner()).buffer.clear(),
        "buffer" => {
            let _ = download(&dir, &job.url, job.limit, job.generation, true);
        }
        "preview" => {
            let Some(name) = media_name(&job.url) else {
                return Ok(());
            };
            let src = preview(&dir.join(&name), job.generation);
            crate::bridge::dispatch_event("equicord:logger-preview", json!({"key":name,"src":src}));
        }
        "clear" => {
            forget_media();
            for file in files(&dir) {
                fs::remove_file(file.path())?;
            }
        }
        "open" => {
            fs::create_dir_all(&dir)?;
            reveal_saved_file(dir);
        }
        "logs" => {
            fs::create_dir_all(root(false))?;
            reveal_saved_file(root(false));
        }
        "reveal" => {
            let path = dir.join(media_name(&job.url).ok_or(io::ErrorKind::InvalidInput)?);
            if !path.is_file() {
                return Err(io::ErrorKind::NotFound.into());
            }
            reveal_saved_file(path);
        }
        "usage" => {
            let bytes: u64 = files(&dir)
                .filter_map(|entry| entry.metadata().ok())
                .map(|m| m.len())
                .sum();
            crate::bridge::dispatch_event(
                "equicord:logger-usage",
                json!({"account": job.account.to_string(), "bytes": bytes}),
            );
        }
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    }
    Ok(())
}

fn report_failure() {
    crate::bridge::dispatch_event("equicord:logger-file-error", json!({}));
}

pub(super) fn request(args: &Value) -> Result<Value, String> {
    static QUEUE: LazyLock<mpsc::SyncSender<Job>> = LazyLock::new(|| {
        let (tx, rx) = mpsc::sync_channel::<Job>(128);
        std::thread::spawn(move || {
            for job in rx {
                let generation = job.generation;
                if generation != GENERATION.load(Ordering::Acquire) {
                    continue;
                }
                if process(job).is_err() && generation == GENERATION.load(Ordering::Acquire) {
                    report_failure();
                }
            }
        });
        tx
    });
    let account: u64 = args[0].as_str().and_then(|s| s.parse().ok()).ok_or("Invalid account")?;
    let operation = args[1].as_str().ok_or("Missing operation")?;
    let generation = GENERATION.load(Ordering::Acquire);
    if matches!(operation, "choose-media" | "choose-logs") {
        let media = operation == "choose-media";
        std::thread::spawn(move || {
            if let Some(path) = choose_directory()
                && generation == GENERATION.load(Ordering::Acquire)
            {
                if select(media, &path).is_err() {
                    report_failure();
                } else {
                    crate::bridge::dispatch_event("equicord:logger-folder", json!({}));
                }
            }
        });
        return Ok(Value::Bool(true));
    }
    let job = Job {
        generation,
        account,
        operation: operation.to_owned(),
        url: args[2].as_str().unwrap_or_default().to_owned(),
        limit: args[3].as_u64().unwrap_or_default().min(1024 * 1024 * 1024),
    };
    Ok(Value::Bool(QUEUE.try_send(job).is_ok()))
}

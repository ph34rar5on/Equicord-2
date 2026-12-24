use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::Patched;

const INSTALL_NAME: &str = "@executable_path/../Frameworks/libequicord.dylib";
const EXE_MAX: u64 = 1 << 30;
const CODESIGN: &str = "/usr/bin/codesign";
const LC_SEGMENT: u32 = 0x1;
const LC_LOAD_DYLIB: u32 = 0xc;
const LC_SEGMENT_64: u32 = 0x19;
const DYLIB_NAME_OFFSET: u32 = 24;

struct Spot {
    header: usize,
    at: usize,
    big: bool,
    ncmds: u32,
    sizeofcmds: u32,
    size: u32,
}

fn entry_exists(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("could not inspect {}: {err}", path.display())),
    }
}

fn u32_at(data: &[u8], at: usize, big: bool) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(if big {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    })
}

fn missing(data: &[u8]) -> Result<Vec<Spot>, String> {
    let wide = match u32_at(data, 0, true) {
        Some(0xcafebabe) => Some(false),
        Some(0xcafebabf) => Some(true),
        _ => None,
    };
    let slices = match wide {
        None => vec![(0, data.len())],
        Some(wide) => {
            let count = u32_at(data, 4, true).ok_or("the fat header is cut short")?;
            let entry = if wide { 32 } else { 20 };
            (0..count as usize)
                .map(|i| {
                    let at = 8 + i * entry;
                    let field = |at: usize| {
                        let low = |at: usize| u32_at(data, at, true).map(u64::from);
                        if wide {
                            Some(low(at)? << 32 | low(at + 4)?)
                        } else {
                            low(at)
                        }
                    };
                    let size_at = if wide { at + 16 } else { at + 12 };
                    field(at + 8)
                        .zip(field(size_at))
                        .and_then(|(offset, size)| {
                            let offset = usize::try_from(offset).ok()?;
                            let size = usize::try_from(size).ok()?;
                            (offset.checked_add(size)? <= data.len()).then_some((offset, size))
                        })
                        .ok_or_else(|| format!("fat entry {i} is cut short or out of range"))
                })
                .collect::<Result<Vec<_>, String>>()?
        }
    };
    let mut spots = Vec::new();
    for (start, len) in slices {
        let slice = &data[start..start + len];
        let (big, is64) = match u32_at(slice, 0, false) {
            Some(0xfeedfacf) => (false, true),
            Some(0xfeedface) => (false, false),
            Some(0xcffaedfe) => (true, true),
            Some(0xcefaedfe) => (true, false),
            _ => return Err(format!("the slice at {start:#x} is not Mach-O")),
        };
        let get = |at: usize| {
            u32_at(slice, at, big).ok_or_else(|| format!("the slice at {start:#x} is cut short at {at:#x}"))
        };
        let (ncmds, sizeofcmds) = (get(16)?, get(20)?);
        let header = if is64 { 32 } else { 28 };
        let end = header + sizeofcmds as usize;
        if end > len {
            return Err(format!("the load commands of the slice at {start:#x} run past its end"));
        }
        let mut at = header;
        let mut first = None;
        let mut found = false;
        for _ in 0..ncmds {
            let (cmd, size) = (get(at)?, get(at + 4)? as usize);
            let next = at
                .checked_add(size)
                .filter(|&next| size >= 8 && next <= end)
                .ok_or_else(|| format!("the load command at {:#x} has a bad size {size:#x}", start + at))?;
            match cmd {
                LC_LOAD_DYLIB => {
                    let name = slice.get(at + get(at + 8)? as usize..next).unwrap_or_default();
                    found |= name.split(|&b| b == 0).next() == Some(INSTALL_NAME.as_bytes());
                }
                LC_SEGMENT | LC_SEGMENT_64 => {
                    let (count_at, base, stride, field) = if cmd == LC_SEGMENT_64 {
                        (64, 72, 80, 48)
                    } else {
                        (48, 56, 68, 40)
                    };
                    for j in 0..get(at + count_at)? as usize {
                        let section = at + base + j * stride;
                        if section + stride > next {
                            return Err(format!("the segment at {:#x} runs past its command", start + at));
                        }
                        let offset = get(section + field)? as usize;
                        if offset > 0 {
                            first = Some(first.map_or(offset, |first: usize| first.min(offset)));
                        }
                    }
                }
                _ => {}
            }
            at = next;
        }
        if found {
            continue;
        }
        let first = first.ok_or_else(|| format!("the slice at {start:#x} has no section with file content"))?;
        let size = (DYLIB_NAME_OFFSET as usize + INSTALL_NAME.len() + 1).next_multiple_of(if is64 { 8 } else { 4 });
        if end + size > first.min(len) {
            return Err(format!("the slice at {start:#x} has no room after its load commands"));
        }
        if slice[end..end + size].iter().any(|&b| b != 0) {
            return Err(format!(
                "the space after the load commands of the slice at {start:#x} is not empty"
            ));
        }
        let size = size as u32;
        spots.push(Spot {
            header: start,
            at: start + end,
            big,
            ncmds: ncmds.checked_add(1).ok_or("the slice has too many load commands")?,
            sizeofcmds: sizeofcmds + size,
            size,
        });
    }
    Ok(spots)
}

fn insert(data: &mut [u8], spots: &[Spot]) {
    for spot in spots {
        for (at, value) in [
            (spot.header + 16, spot.ncmds),
            (spot.header + 20, spot.sizeofcmds),
            (spot.at, LC_LOAD_DYLIB),
            (spot.at + 4, spot.size),
            (spot.at + 8, DYLIB_NAME_OFFSET),
            (spot.at + 12, 2),
        ] {
            let bytes = if spot.big {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            };
            data[at..at + 4].copy_from_slice(&bytes);
        }
        let name = spot.at + DYLIB_NAME_OFFSET as usize;
        data[name..name + INSTALL_NAME.len()].copy_from_slice(INSTALL_NAME.as_bytes());
    }
}

fn run(command: &mut Command) -> Result<Vec<u8>, String> {
    let out = command
        .output()
        .map_err(|err| format!("could not run {command:?}: {err}"))?;
    if !out.status.success() {
        return Err(format!(
            "{command:?} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

const LIBRARY: &str = "Contents/Frameworks/libequicord.dylib";
const CODE_RESOURCES: &str = "Contents/_CodeSignature/CodeResources";
const RECORD_MAX: u64 = 8192;

struct Bundle {
    app: PathBuf,
    executable: PathBuf,
    backup: PathBuf,
}

struct TransactionLock(PathBuf);

impl Drop for TransactionLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

impl Bundle {
    fn at(exe: &Path) -> Result<Self, String> {
        let macos = exe.parent().ok_or("the executable has no parent")?;
        let contents = macos.parent().ok_or("the executable has no Contents directory")?;
        let app = contents.parent().ok_or("the executable has no app bundle")?;
        if macos.file_name().is_none_or(|name| name != "MacOS")
            || contents.file_name().is_none_or(|name| name != "Contents")
            || app.extension().is_none_or(|ext| ext != "app")
        {
            return Err(format!(
                "{} is not directly inside an app bundle's Contents/MacOS",
                exe.display()
            ));
        }
        Ok(Self {
            app: app.to_owned(),
            executable: exe.strip_prefix(app).map_err(|err| err.to_string())?.to_owned(),
            backup: app.with_extension("app.equicord-backup"),
        })
    }

    fn lock(&self) -> Result<TransactionLock, String> {
        let path = self.app.with_extension("app.equicord-lock");
        std::fs::create_dir(&path).map_err(|err| {
            format!(
                "could not lock {}: {err}. Another operation may be in progress",
                self.app.display()
            )
        })?;
        Ok(TransactionLock(path))
    }

    fn launcher_ready(&self) -> Result<(), String> {
        let Some(build) = self.app.parent().filter(|build| {
            build
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("phoenix-"))
        }) else {
            return Ok(());
        };
        let root = build.parent().ok_or("the Phoenix build has no launcher directory")?;
        if root
            .join(super::packaging::DISABLED)
            .try_exists()
            .map_err(|err| err.to_string())?
        {
            return Err("Equicord installation is disabled for this launcher directory".to_owned());
        }
        if root.join("install-state/phoenix.toml").is_file() {
            let selected = super::packaging::selected_build(root)?;
            if std::fs::canonicalize(selected).map_err(|err| err.to_string())?
                != std::fs::canonicalize(build).map_err(|err| err.to_string())?
                || super::packaging::native_bundle_executable(build)?
                    != std::fs::canonicalize(self.app.join(&self.executable)).map_err(|err| err.to_string())?
            {
                return Err("the launcher-selected Phoenix target changed during installation".to_owned());
            }
        }
        Ok(())
    }

    fn check(&self, app: &Path) -> Result<(), String> {
        for path in [
            app.to_owned(),
            app.join("Contents"),
            app.join("Contents/MacOS"),
            app.join("Contents/Frameworks"),
            app.join("Contents/_CodeSignature"),
        ] {
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if !meta.is_dir() => return Err(format!("{} is not a real directory", path.display())),
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("could not inspect {}: {err}", path.display()));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn read_file(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    if !std::fs::symlink_metadata(path)
        .map_err(|err| format!("could not inspect {}: {err}", path.display()))?
        .is_file()
    {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let mut data = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(max + 1).read_to_end(&mut data))
        .map_err(|err| format!("could not read {}: {err}", path.display()))?;
    if data.len() as u64 > max {
        return Err(format!("{} is larger than {max} bytes", path.display()));
    }
    Ok(data)
}

fn hash(path: &Path) -> Result<String, String> {
    if !std::fs::symlink_metadata(path)
        .map_err(|err| format!("could not inspect {}: {err}", path.display()))?
        .is_file()
    {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let sum = run(Command::new("/usr/bin/shasum").args(["-a", "256"]).arg(path))?;
    String::from_utf8_lossy(&sum)
        .split_whitespace()
        .next()
        .filter(|hex| valid_hash(hex))
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| format!("could not hash {}", path.display()))
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn tree_hash(app: &Path) -> Result<String, String> {
    fn walk(root: &Path, path: &Path, manifest: &mut Vec<u8>, count: &mut usize, depth: usize) -> Result<(), String> {
        if *count >= 50_000 || depth > 64 || manifest.len() > 4 << 20 {
            return Err("the app bundle inventory exceeds its limits".to_owned());
        }
        *count += 1;
        let meta =
            std::fs::symlink_metadata(path).map_err(|err| format!("could not inspect {}: {err}", path.display()))?;
        let relative = path.strip_prefix(root).map_err(|err| err.to_string())?;
        let name = relative.as_os_str().as_bytes();
        manifest.extend_from_slice(&(name.len() as u64).to_le_bytes());
        manifest.extend_from_slice(name);
        for value in [meta.permissions().mode(), meta.uid(), meta.gid()] {
            manifest.extend_from_slice(&value.to_le_bytes());
        }
        if meta.is_dir() {
            manifest.push(b'd');
            let mut entries = std::fs::read_dir(path)
                .map_err(|err| format!("could not list {}: {err}", path.display()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|err| format!("could not list {}: {err}", path.display()))?;
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                walk(root, &entry.path(), manifest, count, depth + 1)?;
            }
        } else if meta.is_file() {
            manifest.push(b'f');
            manifest.extend_from_slice(hash(path)?.as_bytes());
        } else if meta.file_type().is_symlink() {
            let target = std::fs::canonicalize(path)
                .map_err(|err| format!("could not resolve the link {}: {err}", path.display()))?;
            if !target.starts_with(root) {
                return Err(format!("{} links outside its app bundle", path.display()));
            }
            manifest.push(b'l');
            let target =
                std::fs::read_link(path).map_err(|err| format!("could not read the link {}: {err}", path.display()))?;
            let target = target.as_os_str().as_bytes();
            manifest.extend_from_slice(&(target.len() as u64).to_le_bytes());
            manifest.extend_from_slice(target);
        } else {
            return Err(format!(
                "{} is not a bundle file, directory or internal symlink",
                path.display()
            ));
        }
        Ok(())
    }
    let root = std::fs::canonicalize(app).map_err(|err| format!("could not resolve {}: {err}", app.display()))?;
    let mut manifest = Vec::new();
    walk(&root, &root, &mut manifest, &mut 0, 0)?;
    let mut child = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| err.to_string())?;
    {
        use std::io::Write;
        child
            .stdin
            .take()
            .ok_or("could not open the inventory hash input")?
            .write_all(&manifest)
            .map_err(|err| err.to_string())?;
    }
    let output = child.wait_with_output().map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err("could not hash the bundle inventory".to_owned());
    }
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .filter(|value| valid_hash(value))
        .map(str::to_owned)
        .ok_or_else(|| "the bundle inventory hash was malformed".to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    tree: String,
    library: Option<String>,
}

impl Stamp {
    fn read(bundle: &Bundle, app: &Path) -> Result<Self, String> {
        bundle.check(app)?;
        let optional = |path: PathBuf| match std::fs::symlink_metadata(&path) {
            Ok(_) => hash(&path).map(Some),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("could not inspect {}: {err}", path.display())),
        };
        Ok(Self {
            tree: tree_hash(app)?,
            library: optional(app.join(LIBRARY))?,
        })
    }

    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "tree": self.tree,
            "library": self.library,
        })
    }

    fn parse(value: &serde_json::Value) -> Option<Self> {
        let required = |key| {
            value
                .get(key)?
                .as_str()
                .filter(|value| valid_hash(value))
                .map(str::to_owned)
        };
        let optional = |key| {
            let value = value.get(key)?;
            if value.is_null() {
                Some(None)
            } else {
                required(key).map(Some)
            }
        };
        Some(Self {
            tree: required("tree")?,
            library: optional("library")?,
        })
    }
}

struct Record {
    original: Stamp,
    installed: Vec<(Stamp, String)>,
}

impl Record {
    fn read(bundle: &Bundle) -> Result<Self, String> {
        let path = bundle.backup.join("install.json");
        let data = read_file(&path, RECORD_MAX)?;
        let value: serde_json::Value =
            serde_json::from_slice(&data).map_err(|err| format!("{} is malformed: {err}", path.display()))?;
        let parse = || {
            if value.get("version")?.as_u64()? != 1
                || value.get("executable")?.as_str()? != bundle.executable.to_str()?
            {
                return None;
            }
            let installed = value.get("installed")?.as_array()?;
            if installed.len() > 2 {
                return None;
            }
            Some(Self {
                original: Stamp::parse(value.get("original")?)?,
                installed: installed
                    .iter()
                    .map(|value| {
                        let source = value
                            .get("source_library")?
                            .as_str()
                            .filter(|value| valid_hash(value))?;
                        Some((Stamp::parse(value.get("stamp")?)?, source.to_owned()))
                    })
                    .collect::<Option<Vec<_>>>()?,
            })
        };
        parse().ok_or_else(|| format!("{} has an unsupported installation record", path.display()))
    }

    fn write(&self, bundle: &Bundle) -> Result<(), String> {
        let path = bundle.backup.join("install.json");
        let staged = bundle.backup.join("install.json.new");
        let value = serde_json::json!({
            "version": 1,
            "executable": bundle.executable,
            "original": self.original.json(),
            "installed": self.installed.iter().map(|(stamp, source)| {
                serde_json::json!({"stamp": stamp.json(), "source_library": source})
            }).collect::<Vec<_>>(),
        });
        let data = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
        let mut owned = false;
        let written = (|| {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&staged)?;
            owned = true;
            file.write_all(&data)?;
            file.sync_all()?;
            std::fs::rename(&staged, &path)
        })();
        if written.is_err() && owned {
            let _ = std::fs::remove_file(&staged);
        }
        written.map_err(|err: std::io::Error| format!("could not write {}: {err}", path.display()))
    }
}

fn verify(app: &Path) -> Result<(), String> {
    run(Command::new(CODESIGN).args(["--verify", "--deep", "--strict"]).arg(app)).map(drop)
}

// An ad-hoc signature also verifies, so an original has to chain to Apple as well.
fn verify_vendor(app: &Path) -> Result<(), String> {
    run(Command::new(CODESIGN)
        .args(["--verify", "--deep", "--strict", "-R", "=anchor apple generic"])
        .arg(app))
    .map(drop)
}

fn copy_bundle(source: &Path, target: &Path) -> Result<(), String> {
    run(Command::new("/usr/bin/ditto").arg(source).arg(target)).map(drop)
}

fn exchange(first: &Path, second: &Path) -> std::io::Result<()> {
    use std::ffi::{CString, c_char, c_int};
    unsafe extern "C" {
        fn renamex_np(first: *const c_char, second: *const c_char, flags: u32) -> c_int;
    }
    const RENAME_SWAP: u32 = 2;
    let first = CString::new(first.as_os_str().as_bytes())?;
    let second = CString::new(second.as_os_str().as_bytes())?;
    // SAFETY: both paths are live null-terminated strings, and RENAME_SWAP atomically exchanges existing entries.
    if unsafe { renamex_np(first.as_ptr(), second.as_ptr(), RENAME_SWAP) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

// Trades one file between two bundles, also when only one of them has it. Doing it twice undoes it.
fn trade(live: &Path, staged: &Path) -> Result<(), String> {
    let place = |from: &Path, to: &Path| {
        let (Some(source), Some(target)) = (from.parent(), to.parent()) else {
            return Err(std::io::ErrorKind::InvalidInput.into());
        };
        if !target.is_dir() {
            std::fs::create_dir(target)?;
            std::fs::set_permissions(target, std::fs::metadata(source)?.permissions())?;
        }
        std::fs::rename(from, to)?;
        // Only an empty folder goes, which is one an install made for its library.
        let _ = std::fs::remove_dir(source);
        Ok(())
    };
    match (entry_exists(live)?, entry_exists(staged)?) {
        (true, true) => exchange(live, staged),
        (true, false) => place(live, staged),
        (false, true) => place(staged, live),
        (false, false) => Ok(()),
    }
    .map_err(|err| match err.kind() {
        std::io::ErrorKind::PermissionDenied => format!(
            "macOS did not allow a change to {}: {err}. If you want to allow it, turn on the app you run this from under System Settings > Privacy & Security > App Management, then run this again",
            live.display()
        ),
        _ => format!("could not replace {}: {err}", live.display()),
    })
}

// macOS ties its access grants to the app folder itself. A replaced folder loses them, and
// notifications with them, so only the files an install changes are traded.
fn promote(bundle: &Bundle, staged: &Path, expected: &Stamp) -> Result<(), String> {
    let files = [Path::new(LIBRARY), Path::new(CODE_RESOURCES), &bundle.executable];
    let undo = |done: usize, err: String| {
        for file in files[..done].iter().rev() {
            trade(&bundle.app.join(file), &staged.join(file))
                .map_err(|undo| format!("{err}. Putting the files back failed too: {undo}"))?;
        }
        Err(format!("{err}. Nothing was changed"))
    };
    for (done, file) in files.iter().enumerate() {
        if let Err(err) = trade(&bundle.app.join(file), &staged.join(file)) {
            return undo(done, err);
        }
    }
    match Stamp::read(bundle, &bundle.app) {
        Ok(stamp) if stamp == *expected => Ok(()),
        Ok(_) => undo(
            files.len(),
            format!("{} does not match the prepared app", bundle.app.display()),
        ),
        Err(err) => undo(files.len(), err),
    }
}

fn restore_original(
    bundle: &Bundle,
    exe: &Path,
    record: &Record,
    verify_original: impl Fn(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let original = bundle.backup.join("original.app");
    if Stamp::read(bundle, &original)? != record.original {
        return Err(format!("{} no longer matches the original backup", original.display()));
    }
    verify_original(&original)?;
    let staged = bundle.backup.join("staged.app");
    remove_tree(&staged)?;
    copy_bundle(&original, &staged)?;
    refuse_running(exe)?;
    promote(bundle, &staged, &record.original)?;
    remove_tree(&staged)
}

fn remove_tree(path: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("could not remove {}: {err}", path.display()))
        }
        _ => Ok(()),
    }
}

fn refuse_running(exe: &Path) -> Result<(), String> {
    let exe = std::fs::canonicalize(exe).map_err(|err| format!("could not resolve {}: {err}", exe.display()))?;
    let processes = run(Command::new("/bin/ps").args(["-axo", "comm="]))?;
    if String::from_utf8_lossy(&processes)
        .lines()
        .any(|path| Path::new(path.trim()) == exe)
    {
        return Err(format!(
            "{} is running. Quit this Phoenix client before installing or removing Equicord",
            exe.display()
        ));
    }
    Ok(())
}

fn local_entitlements(original: &serde_json::Value) -> Result<serde_json::Value, String> {
    let original = original
        .as_object()
        .ok_or("the original entitlements are not a dictionary")?;
    let mut local = serde_json::Map::new();
    for key in [
        "com.apple.security.device.audio-input",
        "com.apple.security.device.camera",
        "com.apple.security.network.client",
        "com.apple.security.network.server",
    ] {
        if let Some(value) = original.get(key) {
            let value = value
                .as_bool()
                .ok_or_else(|| format!("the {key} entitlement is not a boolean"))?;
            local.insert(key.to_owned(), value.into());
        }
    }
    Ok(local.into())
}

fn sign_bundle(original_exe: &Path, app: &Path, executable: &Path) -> Result<(), String> {
    let dylib = app.join(LIBRARY);
    let architectures = run(Command::new("/usr/bin/lipo").arg("-archs").arg(executable))?;
    let architectures = String::from_utf8_lossy(&architectures);
    let mut check = Command::new("/usr/bin/lipo");
    check
        .arg("-verify_arch")
        .args(architectures.split_whitespace())
        .arg(&dylib);
    run(&mut check)?;
    let entitlements = run(Command::new(CODESIGN)
        .args(["-d", "--entitlements", "-", "--xml"])
        .arg(original_exe))?;
    run(Command::new(CODESIGN).args(["-f", "-s", "-"]).arg(&dylib))?;
    let plist = app.with_extension("entitlements.plist");
    let mut sign = Command::new(CODESIGN);
    sign.args(["-f", "-s", "-"]);
    if !entitlements.is_empty() {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&plist)
            .map_err(|err| format!("could not create {}: {err}", plist.display()))?;
        let prepared = (|| {
            file.write_all(&entitlements).map_err(|err| err.to_string())?;
            drop(file);
            let json = run(Command::new("/usr/bin/plutil")
                .args(["-convert", "json", "-o", "-"])
                .arg(&plist))?;
            let original =
                serde_json::from_slice(&json).map_err(|err| format!("could not parse entitlements: {err}"))?;
            let local = serde_json::to_vec(&local_entitlements(&original)?).map_err(|err| err.to_string())?;
            std::fs::write(&plist, local).map_err(|err| err.to_string())?;
            run(Command::new("/usr/bin/plutil").args(["-convert", "xml1"]).arg(&plist))?;
            Ok::<(), String>(())
        })();
        if let Err(err) = prepared {
            let _ = std::fs::remove_file(&plist);
            return Err(err);
        }
        sign.arg("--entitlements").arg(&plist);
    }
    let signed = run(sign.arg(app));
    if !entitlements.is_empty() {
        let _ = std::fs::remove_file(&plist);
    }
    signed?;
    verify(app)
}

// Older Equicord installs kept only the files they changed. Putting those back into a copy gives
// the original bundle, which its own signature confirms before it replaces the live one.
fn restore_older_install(
    bundle: &Bundle,
    exe: &Path,
    verify_original: impl Fn(&Path) -> Result<(), String>,
) -> Result<bool, String> {
    let backup = &bundle.backup;
    let saved = backup.join("Discord.orig");
    if entry_exists(&backup.join("install.json"))? || !entry_exists(&saved)? {
        return Ok(false);
    }
    if !std::fs::symlink_metadata(backup)
        .map_err(|err| format!("could not inspect {}: {err}", backup.display()))?
        .is_dir()
    {
        return Err(format!("{} is not a real backup directory", backup.display()));
    }
    let data = read_file(&saved, EXE_MAX)?;
    if missing(&data)
        .map_err(|err| format!("{}: {err}", saved.display()))?
        .is_empty()
    {
        return Err(format!("{} is not an original Phoenix executable", saved.display()));
    }
    let resources = backup.join("CodeResources.orig");
    let resources = if entry_exists(&resources)? {
        Some(read_file(&resources, EXE_MAX)?)
    } else {
        None
    };
    let restored = backup.join("restored.app");
    remove_tree(&restored)?;
    let current = Stamp::read(bundle, &bundle.app)?;
    let replaced = (|| {
        copy_bundle(&bundle.app, &restored)?;
        let write = |path: PathBuf, data: &[u8]| {
            std::fs::write(&path, data).map_err(|err| format!("could not write {}: {err}", path.display()))
        };
        let remove = |path: PathBuf| match std::fs::remove_file(&path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("could not remove {}: {err}", path.display()))
            }
            _ => Ok(()),
        };
        write(restored.join(&bundle.executable), &data)?;
        let sealed = restored.join(CODE_RESOURCES);
        match &resources {
            Some(resources) => write(sealed, resources)?,
            None => remove(sealed)?,
        }
        remove(restored.join(LIBRARY))?;
        // Only an empty folder goes, which is one the older install made for its library.
        let _ = std::fs::remove_dir(restored.join("Contents/Frameworks"));
        verify_original(&restored)
            .map_err(|err| format!("the older Equicord install could not be restored, leaving it untouched: {err}"))?;
        if Stamp::read(bundle, &bundle.app)? != current {
            return Err("the live app changed while its original was restored, leaving it untouched".to_owned());
        }
        let original = Stamp::read(bundle, &restored)?;
        refuse_running(exe)?;
        promote(bundle, &restored, &original)
    })();
    if let Err(err) = replaced {
        let _ = std::fs::remove_dir_all(&restored);
        return Err(err);
    }
    std::fs::remove_dir_all(backup)
        .map_err(|err| format!("Phoenix is restored, but could not remove {}: {err}", backup.display()))?;
    Ok(true)
}

fn checked_record(bundle: &Bundle) -> Result<(Record, Stamp), String> {
    if !std::fs::symlink_metadata(&bundle.backup)
        .map_err(|err| format!("could not inspect {}: {err}", bundle.backup.display()))?
        .is_dir()
    {
        return Err(format!("{} is not a real backup directory", bundle.backup.display()));
    }
    let record = Record::read(bundle)?;
    let original = bundle.backup.join("original.app");
    if Stamp::read(bundle, &original)? != record.original {
        return Err(format!("{} no longer matches the original backup", original.display()));
    }
    let current = Stamp::read(bundle, &bundle.app)?;
    if current != record.original && !record.installed.iter().any(|(stamp, _)| stamp == &current) {
        return Err(format!(
            "{} was modified after installation, leaving it untouched",
            bundle.app.display()
        ));
    }
    Ok((record, current))
}

fn install_with(
    lib: &Path,
    exe: &Path,
    sign: impl Fn(&Path, &Path, &Path) -> Result<(), String>,
    verify_original: impl Fn(&Path) -> Result<(), String>,
) -> Result<Patched, String> {
    let library_hash = hash(lib)?;
    let bundle = Bundle::at(exe)?;
    let _lock = bundle.lock()?;
    bundle.launcher_ready()?;
    bundle.check(&bundle.app)?;
    refuse_running(exe)?;
    restore_older_install(&bundle, exe, &verify_original)?;
    let data = read_file(exe, EXE_MAX)?;
    let spots = missing(&data).map_err(|err| format!("{}: {err}", exe.display()))?;
    let new_backup = !entry_exists(&bundle.backup)?;
    if new_backup {
        if spots.is_empty() || bundle.app.join(LIBRARY).try_exists().map_err(|err| err.to_string())? {
            return Err(
                "Phoenix already contains an unrecorded Equicord installation, leaving it untouched".to_owned(),
            );
        }
        verify_original(&bundle.app)?;
        let original = Stamp::read(&bundle, &bundle.app)?;
        std::fs::create_dir(&bundle.backup)
            .map_err(|err| format!("could not create {}: {err}", bundle.backup.display()))?;
        let saved = copy_bundle(&bundle.app, &bundle.backup.join("original.app")).and_then(|()| {
            if Stamp::read(&bundle, &bundle.backup.join("original.app"))? != original {
                return Err("the app changed while its original backup was being made".to_owned());
            }
            verify_original(&bundle.backup.join("original.app"))?;
            Record {
                original,
                installed: Vec::new(),
            }
            .write(&bundle)
        });
        if let Err(err) = saved {
            let _ = std::fs::remove_dir_all(&bundle.backup);
            return Err(err);
        }
    }
    let result = (|| {
        let staged = bundle.backup.join("staged.app");
        // Left by an install or removal that was cut off, so the live app can hold files of both.
        if entry_exists(&staged)? {
            restore_original(&bundle, exe, &Record::read(&bundle)?, &verify_original)?;
        }
        let (mut record, current) = checked_record(&bundle)?;
        let mut data = read_file(exe, EXE_MAX)?;
        let spots = missing(&data).map_err(|err| format!("{}: {err}", exe.display()))?;
        if record
            .installed
            .iter()
            .any(|(stamp, source)| stamp == &current && source == &library_hash)
        {
            return Ok(Patched::Already);
        }
        let prepared = (|| {
            copy_bundle(&bundle.app, &staged)?;
            let staged_exe = staged.join(&bundle.executable);
            insert(&mut data, &spots);
            std::fs::write(&staged_exe, &data)
                .map_err(|err| format!("could not write {}: {err}", staged_exe.display()))?;
            std::fs::create_dir_all(staged.join("Contents/Frameworks"))
                .and_then(|()| std::fs::copy(lib, staged.join(LIBRARY)))
                .map_err(|err| err.to_string())?;
            if hash(&staged.join(LIBRARY))? != library_hash {
                return Err("the source loader changed while it was being copied".to_owned());
            }
            sign(
                &bundle.backup.join("original.app").join(&bundle.executable),
                &staged,
                &staged_exe,
            )?;
            let next = Stamp::read(&bundle, &staged)?;
            if record.installed.len() == 2 {
                record.installed.retain(|(stamp, _)| stamp == &current);
            }
            record.installed.push((next.clone(), library_hash.clone()));
            record.write(&bundle)?;
            if Stamp::read(&bundle, &bundle.app)? != current {
                return Err("the live app changed during preparation, leaving it untouched".to_owned());
            }
            refuse_running(exe)?;
            bundle.launcher_ready()?;
            promote(&bundle, &staged, &next)?;
            record.installed = vec![(next, library_hash.clone())];
            record.write(&bundle)?;
            Ok(Patched::Now)
        })();
        // A live app that is neither version still needs the staged files' marker for the next run.
        if prepared.is_ok() || checked_record(&bundle).is_ok() {
            remove_tree(&staged)?;
        }
        prepared
    })();
    if new_backup
        && result.is_err()
        && let Ok((record, current)) = checked_record(&bundle)
        && current == record.original
    {
        let _ = std::fs::remove_dir_all(&bundle.backup);
    }
    result
}

pub fn patch(lib: &Path, exe: &Path) -> Result<Patched, String> {
    install_with(lib, exe, sign_bundle, verify_vendor)
}

#[allow(dead_code)]
pub fn uninstall(exe: &Path) -> Result<bool, String> {
    uninstall_with(exe, verify_vendor)
}

fn uninstall_with(exe: &Path, verify_original: impl Fn(&Path) -> Result<(), String>) -> Result<bool, String> {
    let bundle = Bundle::at(exe)?;
    let _lock = bundle.lock()?;
    bundle.check(&bundle.app)?;
    refuse_running(exe)?;
    if restore_older_install(&bundle, exe, &verify_original)? {
        return Ok(true);
    }
    if !bundle.backup.try_exists().map_err(|err| err.to_string())? {
        if missing(&read_file(exe, EXE_MAX)?)?.is_empty() {
            return Err("Phoenix has an Equicord load command but no original backup, leaving it untouched".to_owned());
        }
        return Ok(false);
    }
    let record = if entry_exists(&bundle.backup.join("staged.app"))? {
        Record::read(&bundle)?
    } else {
        checked_record(&bundle)?.0
    };
    restore_original(&bundle, exe, &record, verify_original)?;
    std::fs::remove_dir_all(&bundle.backup).map_err(|err| {
        format!(
            "Phoenix is restored, but could not remove {}: {err}",
            bundle.backup.display()
        )
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_signing_keeps_only_existing_privacy_and_network_booleans() {
        let original = serde_json::json!({
            "com.apple.application-identifier": "FAKETEAM.test.app",
            "com.apple.developer.team-identifier": "FAKETEAM",
            "com.apple.developer.associated-domains": ["applinks:example.invalid"],
            "com.apple.developer.usernotifications.communication": true,
            "keychain-access-groups": ["FAKETEAM.test.group"],
            "com.apple.security.application-groups": ["group.test"],
            "com.apple.security.cs.disable-library-validation": true,
            "com.apple.security.device.audio-input": true,
            "com.apple.security.device.camera": true,
            "com.apple.security.network.client": true,
        });
        assert_eq!(
            local_entitlements(&original).unwrap(),
            serde_json::json!({
                "com.apple.security.device.audio-input": true,
                "com.apple.security.device.camera": true,
                "com.apple.security.network.client": true,
            })
        );
    }

    #[test]
    fn local_signing_does_not_add_missing_grants_or_accept_non_boolean_grants() {
        assert_eq!(
            local_entitlements(&serde_json::json!({})).unwrap(),
            serde_json::json!({})
        );
        assert!(local_entitlements(&serde_json::json!({"com.apple.security.device.camera":"true"})).is_err());
        assert!(local_entitlements(&serde_json::json!([])).is_err());
    }

    fn put(data: &mut [u8], at: usize, value: u32) {
        data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn thin(free: usize) -> Vec<u8> {
        let content = 32 + 152 + free;
        let mut data = vec![0; content + 16];
        for (at, value) in [
            (0, 0xfeedfacf),
            (16, 1),
            (20, 152),
            (32, LC_SEGMENT_64),
            (36, 152),
            (32 + 64, 1),
            (32 + 72 + 48, content as u32),
        ] {
            put(&mut data, at, value);
        }
        data
    }

    fn fat(slices: &[Vec<u8>]) -> Vec<u8> {
        let mut data = vec![0; 8 + 20 * slices.len()];
        data[..4].copy_from_slice(&0xcafebabeu32.to_be_bytes());
        data[4..8].copy_from_slice(&(slices.len() as u32).to_be_bytes());
        for (i, slice) in slices.iter().enumerate() {
            let entry = 8 + 20 * i;
            let offset = data.len() as u32;
            data[entry + 8..entry + 12].copy_from_slice(&offset.to_be_bytes());
            data[entry + 12..entry + 16].copy_from_slice(&(slice.len() as u32).to_be_bytes());
            data.extend_from_slice(slice);
        }
        data
    }

    fn read(data: &[u8], at: usize) -> u32 {
        u32_at(data, at, false).unwrap()
    }

    struct Fixture {
        root: PathBuf,
        exe: PathBuf,
        lib: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("equicord-macos-install-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let app = root.join("Discord.app");
            let exe = app.join("Contents/MacOS/Discord");
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::create_dir_all(app.join("Contents/_CodeSignature")).unwrap();
            std::fs::create_dir_all(app.join("Contents/Resources")).unwrap();
            std::fs::write(&exe, thin(160)).unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(app.join("Contents/Info.plist"), b"fixture plist").unwrap();
            std::fs::write(app.join("Contents/_CodeSignature/CodeResources"), b"original resources").unwrap();
            std::fs::write(app.join("Contents/Resources/asset"), b"original asset").unwrap();
            let lib = root.join("libequicord.dylib");
            std::fs::write(&lib, b"first loader").unwrap();
            Self { root, exe, lib }
        }

        fn bundle(&self) -> Bundle {
            Bundle::at(&self.exe).unwrap()
        }

        fn stamp(&self) -> Stamp {
            let bundle = self.bundle();
            Stamp::read(&bundle, &bundle.app).unwrap()
        }

        fn install(&self) -> Result<Patched, String> {
            install_with(&self.lib, &self.exe, |_, _, _| Ok(()), |_| Ok(()))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn install_is_repeatable_and_uninstall_restores_the_complete_original_bundle() {
        let fixture = Fixture::new("roundtrip");
        let original = fixture.stamp();
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        assert!(missing(&std::fs::read(&fixture.exe).unwrap()).unwrap().is_empty());
        assert!(matches!(fixture.install(), Ok(Patched::Already)));
        let bundle = fixture.bundle();
        assert_eq!(
            Stamp::read(&bundle, &bundle.backup.join("original.app")).unwrap(),
            original
        );
        assert!(uninstall_with(&fixture.exe, |_| Ok(())).unwrap());
        assert_eq!(fixture.stamp(), original);
        assert!(!bundle.backup.exists());
        assert!(!uninstall_with(&fixture.exe, |_| Ok(())).unwrap());
    }

    #[test]
    fn signing_failure_leaves_the_original_bundle_unchanged() {
        let fixture = Fixture::new("sign-failure");
        let original = fixture.stamp();
        let error = install_with(
            &fixture.lib,
            &fixture.exe,
            |_, _, _| Err("signing refused".to_owned()),
            |_| Ok(()),
        );
        assert!(matches!(error, Err(error) if error == "signing refused"));
        assert_eq!(fixture.stamp(), original);
        assert!(!fixture.bundle().backup.exists());
    }

    #[test]
    fn a_failed_loader_upgrade_keeps_the_live_install_and_immutable_backup() {
        let fixture = Fixture::new("upgrade-failure");
        let original = fixture.stamp();
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        let installed = fixture.stamp();
        std::fs::write(&fixture.lib, b"second loader").unwrap();
        assert!(
            install_with(
                &fixture.lib,
                &fixture.exe,
                |_, _, _| Err("signing refused".to_owned()),
                |_| Ok(())
            )
            .is_err()
        );
        assert_eq!(fixture.stamp(), installed);
        let bundle = fixture.bundle();
        assert_eq!(
            Stamp::read(&bundle, &bundle.backup.join("original.app")).unwrap(),
            original
        );
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        assert_ne!(fixture.stamp(), installed);
        assert!(uninstall_with(&fixture.exe, |_| Ok(())).unwrap());
        assert_eq!(fixture.stamp(), original);
    }

    #[test]
    fn resigning_the_staged_loader_does_not_force_reinstallation() {
        let fixture = Fixture::new("resigned-loader");
        let sign = |_: &Path, app: &Path, _: &Path| {
            std::fs::write(app.join(LIBRARY), b"loader after signing").map_err(|err| err.to_string())
        };
        assert!(matches!(
            install_with(&fixture.lib, &fixture.exe, sign, |_| Ok(())),
            Ok(Patched::Now)
        ));
        assert!(matches!(fixture.install(), Ok(Patched::Already)));
    }

    #[test]
    fn a_missing_loader_or_incompatible_executable_changes_nothing() {
        let fixture = Fixture::new("missing-loader");
        let original = fixture.stamp();
        std::fs::remove_file(&fixture.lib).unwrap();
        assert!(fixture.install().is_err());
        assert_eq!(fixture.stamp(), original);
        std::fs::write(&fixture.lib, b"loader").unwrap();
        std::fs::write(&fixture.exe, b"not Mach-O").unwrap();
        let incompatible = fixture.stamp();
        assert!(fixture.install().is_err());
        assert_eq!(fixture.stamp(), incompatible);
        assert!(!fixture.bundle().backup.exists());
    }

    #[test]
    fn removal_refuses_changed_resources_added_files_and_permissions() {
        for case in ["resource", "added-file", "permissions"] {
            let fixture = Fixture::new(case);
            assert!(matches!(fixture.install(), Ok(Patched::Now)));
            let app = fixture.bundle().app;
            match case {
                "resource" => std::fs::write(app.join("Contents/Resources/asset"), b"changed").unwrap(),
                "added-file" => std::fs::write(app.join("Contents/Resources/foreign"), b"keep me").unwrap(),
                _ => std::fs::set_permissions(&fixture.exe, std::fs::Permissions::from_mode(0o700)).unwrap(),
            }
            let changed = fixture.stamp();
            assert!(uninstall_with(&fixture.exe, |_| Ok(())).is_err());
            assert_eq!(fixture.stamp(), changed);
            assert!(fixture.bundle().backup.join("original.app").is_dir());
        }
    }

    #[test]
    fn a_live_change_during_signing_prevents_promotion() {
        let fixture = Fixture::new("promotion-race");
        let executable = std::fs::read(&fixture.exe).unwrap();
        let asset = fixture.bundle().app.join("Contents/Resources/asset");
        let result = install_with(
            &fixture.lib,
            &fixture.exe,
            |_, _, _| std::fs::write(&asset, b"updated while preparing").map_err(|err| err.to_string()),
            |_| Ok(()),
        );
        assert!(matches!(result, Err(error) if error.contains("live app changed")));
        assert_eq!(std::fs::read(&fixture.exe).unwrap(), executable);
        assert_eq!(std::fs::read(asset).unwrap(), b"updated while preparing");
        assert!(fixture.bundle().backup.join("original.app").exists());
    }

    #[test]
    fn missing_installed_loader_or_modified_backup_is_not_already_installed() {
        let fixture = Fixture::new("missing-installed-loader");
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        std::fs::remove_file(fixture.bundle().app.join(LIBRARY)).unwrap();
        assert!(fixture.install().is_err());
        assert!(uninstall_with(&fixture.exe, |_| Ok(())).is_err());
        let fixture = Fixture::new("changed-backup");
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        let bundle = fixture.bundle();
        std::fs::write(
            bundle.backup.join("original.app/Contents/Resources/asset"),
            b"changed backup",
        )
        .unwrap();
        assert!(fixture.install().is_err());
        assert!(uninstall_with(&fixture.exe, |_| Ok(())).is_err());
    }

    fn older_install(fixture: &Fixture) {
        let bundle = fixture.bundle();
        let resources = bundle.app.join("Contents/_CodeSignature/CodeResources");
        std::fs::create_dir(&bundle.backup).unwrap();
        std::fs::copy(&fixture.exe, bundle.backup.join("Discord.orig")).unwrap();
        std::fs::copy(&resources, bundle.backup.join("CodeResources.orig")).unwrap();
        std::fs::write(bundle.backup.join("installed.sha256"), "0".repeat(64)).unwrap();
        let mut data = std::fs::read(&fixture.exe).unwrap();
        let spots = missing(&data).unwrap();
        insert(&mut data, &spots);
        std::fs::write(&fixture.exe, data).unwrap();
        std::fs::write(resources, b"older resources").unwrap();
        std::fs::create_dir(bundle.app.join("Contents/Frameworks")).unwrap();
        std::fs::write(bundle.app.join(LIBRARY), b"older loader").unwrap();
    }

    #[test]
    fn an_older_install_is_upgraded_with_the_true_original_as_its_backup() {
        let fixture = Fixture::new("older-upgrade");
        let original = fixture.stamp();
        older_install(&fixture);
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        let bundle = fixture.bundle();
        assert_eq!(
            Stamp::read(&bundle, &bundle.backup.join("original.app")).unwrap(),
            original
        );
        assert_eq!(std::fs::read(bundle.app.join(LIBRARY)).unwrap(), b"first loader");
        assert!(!bundle.backup.join("Discord.orig").exists());
        assert!(uninstall_with(&fixture.exe, |_| Ok(())).unwrap());
        assert_eq!(fixture.stamp(), original);
    }

    #[test]
    fn an_older_install_can_be_removed_without_upgrading_it() {
        let fixture = Fixture::new("older-removal");
        let original = fixture.stamp();
        older_install(&fixture);
        assert!(uninstall_with(&fixture.exe, |_| Ok(())).unwrap());
        assert_eq!(fixture.stamp(), original);
        assert!(!fixture.bundle().backup.exists());
    }

    #[test]
    fn an_older_install_whose_original_fails_verification_is_left_alone() {
        let fixture = Fixture::new("older-unverified");
        older_install(&fixture);
        let installed = fixture.stamp();
        let refuse = |_: &Path| Err("invalid signature".to_owned());
        assert!(install_with(&fixture.lib, &fixture.exe, |_, _, _| Ok(()), refuse).is_err());
        assert!(uninstall_with(&fixture.exe, refuse).is_err());
        assert_eq!(fixture.stamp(), installed);
        let backup = fixture.bundle().backup;
        assert!(backup.join("Discord.orig").is_file());
        assert!(backup.join("CodeResources.orig").is_file());
        assert!(!backup.join("restored.app").exists());
    }

    #[test]
    fn installing_and_removing_keep_the_app_folder_itself() {
        let fixture = Fixture::new("same-folder");
        let app = fixture.bundle().app;
        let folder = std::fs::metadata(&app).unwrap().ino();
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        assert_eq!(std::fs::metadata(&app).unwrap().ino(), folder);
        assert!(uninstall_with(&fixture.exe, |_| Ok(())).unwrap());
        assert_eq!(std::fs::metadata(&app).unwrap().ino(), folder);
        older_install(&fixture);
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        assert_eq!(std::fs::metadata(&app).unwrap().ino(), folder);
    }

    fn cut_off_install(fixture: &Fixture) {
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        let bundle = fixture.bundle();
        let staged = bundle.backup.join("staged.app");
        copy_bundle(&bundle.backup.join("original.app"), &staged).unwrap();
        trade(&bundle.app.join(LIBRARY), &staged.join(LIBRARY)).unwrap();
    }

    #[test]
    fn a_cut_off_install_is_finished_by_the_next_one_or_removed() {
        let fixture = Fixture::new("cut-off");
        let original = fixture.stamp();
        cut_off_install(&fixture);
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        assert!(fixture.bundle().app.join(LIBRARY).is_file());
        assert!(!fixture.bundle().backup.join("staged.app").exists());
        assert!(uninstall_with(&fixture.exe, |_| Ok(())).unwrap());
        assert_eq!(fixture.stamp(), original);
        cut_off_install(&fixture);
        assert!(uninstall_with(&fixture.exe, |_| Ok(())).unwrap());
        assert_eq!(fixture.stamp(), original);
    }

    #[test]
    fn a_cut_off_install_with_other_changes_is_left_alone() {
        let fixture = Fixture::new("cut-off-changed");
        cut_off_install(&fixture);
        std::fs::write(fixture.bundle().app.join("Contents/Resources/asset"), b"changed").unwrap();
        let changed = fixture.stamp();
        assert!(fixture.install().is_err());
        assert!(uninstall_with(&fixture.exe, |_| Ok(())).is_err());
        assert_eq!(fixture.stamp(), changed);
    }

    #[test]
    fn a_promoted_app_that_does_not_match_gets_its_files_back() {
        let fixture = Fixture::new("promotion-mismatch");
        let bundle = fixture.bundle();
        let before = fixture.stamp();
        let staged = fixture.root.join("staged.app");
        copy_bundle(&bundle.app, &staged).unwrap();
        std::fs::create_dir(staged.join("Contents/Frameworks")).unwrap();
        std::fs::write(staged.join(LIBRARY), b"loader").unwrap();
        std::fs::write(staged.join(&bundle.executable), b"changed").unwrap();
        assert!(promote(&bundle, &staged, &before).is_err());
        assert_eq!(fixture.stamp(), before);
    }

    #[test]
    fn external_symlinks_and_unknown_backups_are_refused() {
        let fixture = Fixture::new("external-link");
        std::os::unix::fs::symlink(&fixture.lib, fixture.bundle().app.join("Contents/Resources/linked")).unwrap();
        assert!(fixture.install().is_err());
        assert!(!fixture.bundle().backup.exists());
        let fixture = Fixture::new("unknown-backup");
        let backup = fixture.bundle().backup;
        std::fs::create_dir(&backup).unwrap();
        std::fs::write(backup.join("Discord.orig"), b"legacy backup").unwrap();
        assert!(fixture.install().is_err());
        assert_eq!(std::fs::read(backup.join("Discord.orig")).unwrap(), b"legacy backup");
    }

    #[test]
    fn removal_verification_failure_keeps_the_live_install() {
        let fixture = Fixture::new("uninstall-failure");
        assert!(matches!(fixture.install(), Ok(Patched::Now)));
        let installed = fixture.stamp();
        assert!(uninstall_with(&fixture.exe, |_| Err("verification failed".to_owned())).is_err());
        assert_eq!(fixture.stamp(), installed);
        assert!(fixture.bundle().backup.join("original.app").is_dir());
    }

    #[test]
    fn a_thin_binary_gets_the_load_command_right_after_its_others() {
        let mut data = thin(80);
        let spots = missing(&data).unwrap();
        insert(&mut data, &spots);
        assert_eq!((read(&data, 16), read(&data, 20)), (2, 232));
        assert_eq!(
            [read(&data, 184), read(&data, 188), read(&data, 192), read(&data, 196)],
            [0xc, 80, 24, 2]
        );
        assert_eq!(&data[208..256], b"@executable_path/../Frameworks/libequicord.dylib");
        assert!(data[256..264].iter().all(|&b| b == 0));
    }

    #[test]
    fn an_inserted_library_is_found_and_not_added_again() {
        let mut data = thin(160);
        let spots = missing(&data).unwrap();
        insert(&mut data, &spots);
        let once = data.clone();
        let spots = missing(&data).unwrap();
        assert!(spots.is_empty());
        insert(&mut data, &spots);
        assert_eq!(data, once);
    }

    #[test]
    fn too_little_free_space_is_refused() {
        let data = thin(72);
        let err = missing(&data).err().unwrap();
        assert_eq!(err, "the slice at 0x0 has no room after its load commands");
    }

    #[test]
    fn bytes_after_the_load_commands_are_not_overwritten() {
        let mut data = thin(80);
        data[200] = 1;
        let err = missing(&data).err().unwrap();
        assert_eq!(
            err,
            "the space after the load commands of the slice at 0x0 is not empty"
        );
    }

    #[test]
    fn a_load_command_past_the_table_is_refused() {
        let mut data = thin(80);
        put(&mut data, 36, 160);
        let err = missing(&data).err().unwrap();
        assert_eq!(err, "the load command at 0x20 has a bad size 0xa0");
    }

    #[test]
    fn every_slice_of_a_fat_binary_gets_the_load_command() {
        let mut data = fat(&[thin(80), thin(96)]);
        let spots = missing(&data).unwrap();
        assert_eq!(spots.len(), 2);
        insert(&mut data, &spots);
        assert!(missing(&data).unwrap().is_empty());
        let second = 48 + thin(80).len();
        assert_eq!((read(&data, 48 + 16), read(&data, second + 16)), (2, 2));
    }

    #[test]
    fn a_fat_binary_with_one_full_slice_is_refused_whole() {
        let data = fat(&[thin(80), thin(72)]);
        let before = data.clone();
        let err = missing(&data).err().unwrap();
        assert_eq!(err, "the slice at 0x148 has no room after its load commands");
        assert_eq!(data, before);
    }

    #[test]
    fn the_phoenix_binary_takes_the_load_command_once() {
        let Ok(path) = std::env::var("EQUICORD_TEST_MACHO") else {
            return;
        };
        let mut data = std::fs::read(path).unwrap();
        let spots = missing(&data).unwrap();
        assert_eq!(spots.len(), 1);
        insert(&mut data, &spots);
        assert!(missing(&data).unwrap().is_empty());
    }
}

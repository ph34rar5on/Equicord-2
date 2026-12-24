// The discord-packaging.json at the root of a Phoenix build names its executable in
// runtime_executable, relative to that root. Shared with equicord-inject by #[path].

use std::fmt;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

pub const PACKAGING: &str = "discord-packaging.json";
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const DISABLED: &str = "equicord-disabled";
const PACKAGING_MAX_BYTES: u64 = 1 << 20;

#[cfg(target_os = "macos")]
pub struct LauncherLock(PathBuf);

#[cfg(target_os = "macos")]
impl Drop for LauncherLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[cfg(target_os = "macos")]
pub fn lock_launcher(root: &Path) -> Result<LauncherLock, String> {
    let path = root.join(".equicord-install-lock");
    std::fs::create_dir(&path).map_err(|err| format!("could not lock launcher directory {}: {err}", root.display()))?;
    Ok(LauncherLock(path))
}

#[derive(Debug)]
pub enum PackagingError {
    Missing(PathBuf),
    Unreadable(PathBuf, std::io::Error),
    TooLarge(PathBuf),
    Malformed(PathBuf, serde_json::Error),
    NoRuntimeExecutable(PathBuf),
    OutsideBuild(PathBuf, String),
}

impl fmt::Display for PackagingError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            PackagingError::Missing(path) => write!(f, "{} is missing", path.display()),
            PackagingError::Unreadable(path, err) => write!(f, "could not read {}: {err}", path.display()),
            PackagingError::TooLarge(path) => {
                write!(f, "{} is larger than {PACKAGING_MAX_BYTES} bytes", path.display())
            }
            PackagingError::Malformed(path, err) => write!(f, "{} is not valid JSON: {err}", path.display()),
            PackagingError::NoRuntimeExecutable(path) => {
                write!(f, "{} has no runtime_executable", path.display())
            }
            PackagingError::OutsideBuild(path, name) => write!(
                f,
                "{} names a runtime_executable outside its folder: {name:?}",
                path.display()
            ),
        }
    }
}

pub fn runtime_executable(build: &Path) -> Result<PathBuf, PackagingError> {
    let packaging = build.join(PACKAGING);
    let file = std::fs::File::open(&packaging).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => PackagingError::Missing(packaging.clone()),
        _ => PackagingError::Unreadable(packaging.clone(), err),
    })?;
    let mut text = Vec::new();
    file.take(PACKAGING_MAX_BYTES + 1)
        .read_to_end(&mut text)
        .map_err(|err| PackagingError::Unreadable(packaging.clone(), err))?;
    if text.len() as u64 > PACKAGING_MAX_BYTES {
        return Err(PackagingError::TooLarge(packaging));
    }
    let parsed: serde_json::Value =
        serde_json::from_slice(&text).map_err(|err| PackagingError::Malformed(packaging.clone(), err))?;
    let Some(name) = parsed
        .get("runtime_executable")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.is_empty())
    else {
        return Err(PackagingError::NoRuntimeExecutable(packaging));
    };
    let relative = Path::new(name);
    let inside = relative.components().next().is_some()
        && relative.components().all(|part| matches!(part, Component::Normal(_)));
    if !inside {
        return Err(PackagingError::OutsideBuild(packaging, name.to_owned()));
    }
    Ok(build.join(relative))
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn selected_build(root: &Path) -> Result<PathBuf, String> {
    let record = root.join("install-state/phoenix.toml");
    let mut text = String::new();
    std::fs::File::open(&record)
        .and_then(|file| file.take(4097).read_to_string(&mut text))
        .map_err(|err| format!("could not read {}: {err}", record.display()))?;
    if text.len() > 4096 {
        return Err(format!("{} is larger than 4096 bytes", record.display()));
    }
    let mut versions = text.lines().filter_map(|line| {
        let line = line.split('#').next()?;
        let (key, value) = line.split_once('=')?;
        (key.trim() == "next").then_some(value.trim())
    });
    let version = versions
        .next()
        .ok_or_else(|| format!("{} names no next version", record.display()))?;
    let version = version.strip_prefix('"').and_then(|value| value.strip_suffix('"'));
    let Some(version) = version.filter(|value| {
        !value.is_empty()
            && value.split('.').all(|part| {
                !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) && part.parse::<u32>().is_ok()
            })
    }) else {
        return Err(format!("{} names an unexpected version", record.display()));
    };
    if versions.next().is_some() {
        return Err(format!("{} names more than one next version", record.display()));
    }
    let build = root.join(format!("phoenix-{version}"));
    let canonical_root = std::fs::canonicalize(root).map_err(|err| err.to_string())?;
    let canonical_build =
        std::fs::canonicalize(&build).map_err(|err| format!("could not resolve {}: {err}", build.display()))?;
    if canonical_build.parent() != Some(canonical_root.as_path()) || canonical_build.file_name() != build.file_name() {
        return Err(format!("{} resolves outside its launcher directory", build.display()));
    }
    Ok(build)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn native_bundle_executable(build: &Path) -> Result<PathBuf, String> {
    let exe = runtime_executable(build).map_err(|err| err.to_string())?;
    let relative = exe.strip_prefix(build).map_err(|err| err.to_string())?;
    let parts: Vec<_> = relative.components().collect();
    let [
        Component::Normal(app),
        Component::Normal(contents),
        Component::Normal(macos),
        Component::Normal(_),
    ] = parts.as_slice()
    else {
        return Err(format!(
            "{} does not name a native app bundle executable",
            exe.display()
        ));
    };
    if Path::new(app).extension().is_none_or(|ext| ext != "app") || *contents != "Contents" || *macos != "MacOS" {
        return Err(format!(
            "{} does not name a native app bundle executable",
            exe.display()
        ));
    }
    let canonical_build = std::fs::canonicalize(build).map_err(|err| err.to_string())?;
    let resolved = std::fs::canonicalize(&exe).map_err(|err| format!("could not resolve {}: {err}", exe.display()))?;
    if resolved != canonical_build.join(relative) || !resolved.is_file() {
        return Err(format!("{} resolves outside its packaged location", exe.display()));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn launcher_operations_are_exclusive_and_release_their_lock() {
        let root = build_with("launcher-lock", b"{}");
        let lock = lock_launcher(&root).unwrap();
        assert!(lock_launcher(&root).is_err());
        drop(lock);
        assert!(lock_launcher(&root).is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    const WINDOWS: &str = r#"{"bundle_id": null, "channel": "canary", "platform": "win", "runtime_executable": "DiscordCanary.exe", "version": 2}"#;
    const LINUX: &str = r#"{"bundle_id": null, "channel": "canary", "platform": "linux", "runtime_executable": "DiscordCanary", "version": 2}"#;
    const MACOS: &str = r#"{"bundle_id": "com.hnc.DiscordCanary", "channel": "canary", "platform": "osx", "runtime_executable": "Discord Canary.app/Contents/MacOS/Discord Canary", "version": 2}"#;

    fn build_with(name: &str, packaging: &[u8]) -> PathBuf {
        let build = std::env::temp_dir().join(format!("equicord-packaging-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&build);
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join(PACKAGING), packaging).unwrap();
        build
    }

    fn read(name: &str, packaging: &[u8]) -> (PathBuf, Result<PathBuf, PackagingError>) {
        let build = build_with(name, packaging);
        let found = runtime_executable(&build);
        std::fs::remove_dir_all(&build).unwrap();
        (build, found)
    }

    #[test]
    fn every_platform_shape_names_its_executable() {
        let shapes = [
            ("windows", WINDOWS, "DiscordCanary.exe"),
            ("linux", LINUX, "DiscordCanary"),
            ("macos", MACOS, "Discord Canary.app/Contents/MacOS/Discord Canary"),
        ];
        for (name, packaging, executable) in shapes {
            let (build, found) = read(name, packaging.as_bytes());
            assert_eq!(found.unwrap(), build.join(executable), "{name}");
        }
    }

    #[test]
    fn a_runtime_executable_that_leaves_the_build_is_refused() {
        let hostile = [
            "../DiscordCanary.exe",
            "Discord Canary.app/../../x",
            "/usr/bin/sh",
            "./DiscordCanary",
        ];
        for (case, name) in hostile.into_iter().enumerate() {
            let packaging = serde_json::json!({ "runtime_executable": name }).to_string();
            let (_, found) = read(&format!("hostile-{case}"), packaging.as_bytes());
            assert!(
                matches!(&found, Err(PackagingError::OutsideBuild(_, named)) if named == name),
                "{name:?} gave {found:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_absolute_or_drive_path_is_refused() {
        for (case, name) in [
            r"C:\Windows\explorer.exe",
            r"C:explorer.exe",
            r"\\server\share\x.exe",
            r"..\x.exe",
        ]
        .into_iter()
        .enumerate()
        {
            let packaging = serde_json::json!({ "runtime_executable": name }).to_string();
            let (_, found) = read(&format!("drive-{case}"), packaging.as_bytes());
            assert!(matches!(found, Err(PackagingError::OutsideBuild(..))), "{name:?}");
        }
    }

    #[test]
    fn an_oversized_file_is_refused_before_parsing() {
        let mut packaging = WINDOWS.as_bytes().to_vec();
        packaging.resize(PACKAGING_MAX_BYTES as usize + 1, b' ');
        let (build, found) = read("oversized", &packaging);
        assert!(matches!(found, Err(PackagingError::TooLarge(path)) if path == build.join(PACKAGING)));
    }

    #[test]
    fn a_missing_file_says_where_it_looked() {
        let build = std::env::temp_dir().join(format!("equicord-packaging-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&build);
        let found = runtime_executable(&build);
        assert!(matches!(&found, Err(PackagingError::Missing(path)) if *path == build.join(PACKAGING)));
        assert_eq!(
            found.unwrap_err().to_string(),
            format!("{} is missing", build.join(PACKAGING).display())
        );
    }

    #[test]
    fn a_file_without_a_string_runtime_executable_is_refused() {
        let (_, found) = read("no-name", br#"{"runtime_executable": 7}"#);
        assert!(matches!(found, Err(PackagingError::NoRuntimeExecutable(_))));
        let (_, found) = read("empty-name", br#"{"runtime_executable": ""}"#);
        assert!(matches!(found, Err(PackagingError::NoRuntimeExecutable(_))));
        let (_, found) = read("not-json", b"runtime_executable = DiscordCanary.exe");
        assert!(matches!(found, Err(PackagingError::Malformed(..))));
    }

    #[test]
    fn launcher_selection_uses_next_instead_of_a_newer_unselected_build() {
        let root = build_with("selected", b"{}");
        std::fs::create_dir_all(root.join("install-state")).unwrap();
        std::fs::create_dir_all(root.join("phoenix-2.0.9")).unwrap();
        std::fs::create_dir_all(root.join("phoenix-2.0.10")).unwrap();
        std::fs::write(root.join("install-state/phoenix.toml"), "next = \"2.0.9\"\n").unwrap();
        assert_eq!(selected_build(&root).unwrap(), root.join("phoenix-2.0.9"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_duplicate_and_oversized_launcher_selections_are_refused() {
        let root = build_with("bad-selection", b"{}");
        std::fs::create_dir_all(root.join("install-state")).unwrap();
        let path = root.join("install-state/phoenix.toml");
        for text in [
            "next = \"../../elsewhere\"",
            "next = \"..\"",
            "next = \"2..1\"",
            "next = \"\"",
            "next = \"2.0.1\"\nnext = \"2.0.2\"",
            "current = \"2.0.1\"",
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(selected_build(&root).is_err(), "{text}");
        }
        std::fs::write(path, " ".repeat(4097)).unwrap();
        assert!(selected_build(&root).unwrap_err().contains("larger than 4096"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_packaging_requires_an_existing_direct_bundle_executable() {
        let root = build_with(
            "native-shape",
            br#"{"runtime_executable":"Discord.app/Contents/MacOS/Discord"}"#,
        );
        let exe = root.join("Discord.app/Contents/MacOS/Discord");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"fixture").unwrap();
        assert_eq!(
            native_bundle_executable(&root).unwrap(),
            std::fs::canonicalize(&exe).unwrap()
        );
        for name in [
            "Discord",
            "Discord.app/Contents/Resources/Discord",
            "nested/Discord.app/Contents/MacOS/Discord",
        ] {
            std::fs::write(
                root.join(PACKAGING),
                serde_json::json!({"runtime_executable":name}).to_string(),
            )
            .unwrap();
            assert!(native_bundle_executable(&root).is_err(), "{name}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn selected_build_and_native_packaging_refuse_symlink_escapes() {
        let root = build_with(
            "native-symlink",
            br#"{"runtime_executable":"Discord.app/Contents/MacOS/Discord"}"#,
        );
        let outside = build_with("native-outside", b"{}");
        std::fs::create_dir_all(root.join("install-state")).unwrap();
        std::fs::write(root.join("install-state/phoenix.toml"), "next = \"2.0.1\"").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("phoenix-2.0.1")).unwrap();
        assert!(selected_build(&root).is_err());
        let exe = root.join("Discord.app/Contents/MacOS/Discord");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(outside.join("Discord"), b"fixture").unwrap();
        std::os::unix::fs::symlink(outside.join("Discord"), &exe).unwrap();
        assert!(native_bundle_executable(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }
}

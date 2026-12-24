use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::{Patched, macho, packaging};

fn default_root() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support/discord"))
        .ok_or_else(|| "HOME is not set. Pass the Discord data directory explicitly".to_owned())
}

fn set_disabled(root: &Path) -> Result<(), String> {
    use std::io::Write;
    let path = root.join(packaging::DISABLED);
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => file
            .write_all(b"Equicord update patching is disabled.\n")
            .map_err(|err| err.to_string()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            if std::fs::symlink_metadata(&path)
                .map_err(|err| err.to_string())?
                .is_file()
            {
                Ok(())
            } else {
                Err(format!("{} is not a regular file", path.display()))
            }
        }
        Err(err) => Err(format!("could not create {}: {err}", path.display())),
    }
}

fn install(root: &Path, lib: &Path) -> Result<String, String> {
    let _lock = packaging::lock_launcher(root)?;
    let build = packaging::selected_build(root)?;
    let exe = packaging::native_bundle_executable(&build)?;
    let disabled = root.join(packaging::DISABLED);
    let was_disabled = disabled.try_exists().map_err(|err| err.to_string())?;
    if was_disabled {
        if !std::fs::symlink_metadata(&disabled)
            .map_err(|err| err.to_string())?
            .is_file()
        {
            return Err(format!("{} is not a regular file", disabled.display()));
        }
        std::fs::remove_file(&disabled).map_err(|err| err.to_string())?;
    }
    let installed = macho::patch(lib, &exe);
    if installed.is_err() && was_disabled {
        set_disabled(root)?;
    }
    match installed? {
        Patched::Now => Ok(format!(
            "installed into {}. Start regular Discord and use its Phoenix toggle",
            exe.display()
        )),
        Patched::Already => Ok(format!("already installed in {}", exe.display())),
    }
}

fn uninstall(root: &Path) -> Result<String, String> {
    let _lock = packaging::lock_launcher(root)?;
    let selected = packaging::selected_build(root)?;
    let selected_exe = packaging::native_bundle_executable(&selected)?;
    let mut targets = vec![selected_exe];
    for entry in std::fs::read_dir(root).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("phoenix-") {
            continue;
        }
        if !entry.file_type().map_err(|err| err.to_string())?.is_dir() {
            return Err(format!(
                "{} is not a real Phoenix build directory",
                entry.path().display()
            ));
        }
        let owned = std::fs::read_dir(entry.path())
            .map_err(|err| err.to_string())?
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".app.equicord-backup"));
        if owned {
            targets.push(packaging::native_bundle_executable(&entry.path())?);
        }
    }
    targets.sort();
    targets.dedup();
    set_disabled(root)?;
    let mut restored = 0;
    for exe in targets {
        if macho::uninstall(&exe)? {
            restored += 1;
        }
    }
    Ok(format!(
        "restored {restored} Phoenix installation(s). Automatic repatching is disabled until the next --install"
    ))
}

pub fn command(args: &[OsString], branded: bool) -> bool {
    let mut args = args.iter();
    let Some(mode) = args.next() else { return false };
    if mode != "--install" && mode != "--uninstall" {
        return false;
    }
    if branded {
        crate::fail("--name, --icon and --image only work when launching a copy, not with --install or --uninstall");
    }
    let root = args.next().map(PathBuf::from).map_or_else(default_root, Ok);
    if args.next().is_some() {
        crate::fail("usage: equicord-inject --install|--uninstall [DISCORD_DATA_DIRECTORY]");
    }
    let result = root.and_then(|root| {
        let root =
            std::fs::canonicalize(&root).map_err(|err| format!("could not resolve {}: {err}", root.display()))?;
        if mode == "--install" {
            install(&root, &crate::library(None, "libequicord.dylib"))
        } else {
            uninstall(&root)
        }
    });
    match result {
        Ok(status) => println!("equicord-inject: {status}"),
        Err(err) => crate::fail(err),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_repatch_does_not_overwrite_existing_marker_contents() {
        let root = std::env::temp_dir().join(format!("equicord-disable-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        set_disabled(&root).unwrap();
        std::fs::write(root.join(packaging::DISABLED), b"existing marker").unwrap();
        set_disabled(&root).unwrap();
        assert_eq!(
            std::fs::read(root.join(packaging::DISABLED)).unwrap(),
            b"existing marker"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}

# Phoenix on macOS

Regular Discord can switch to Phoenix with its own toggle. This page covers
installing Equicord into that Phoenix, so no separate app is needed, and what
still has to be checked on a real Mac.

## Launcher-managed installation

To keep regular Discord's native/Electron toggle as the single control, quit
Phoenix, build Equicord and run `just inject`. It reads the `next` version from
`~/Library/Application Support/discord/install-state/phoenix.toml` rather than
choosing the numerically newest directory. The packaged executable must be
directly inside a native app's `Contents/MacOS`, without symlink escapes.

The native executable gains a dependency on its own
`Contents/Frameworks/libequicord.dylib`. The normal launcher, Electron's mod
bootstrap, bundle identity, URL handlers, accounts and toggle preference are
not edited. Phoenix keeps its normal launcher data paths. The loader sets
`DISCORD_DESKTOP_MALLOC_REEXEC` in the first image and attaches there, so
Phoenix runs without the allocator settings it would otherwise re-exec with.
Waiting for that re-exec is not reliable: on 2026-12-30, Phoenix 2.0.102170
started from Electron's toggle ran on without one, and a loader that waited
never attached. Equicord uses persistent `~/.local/share/equicord` storage unless
`EQUICORD_HOME` is explicitly overridden.

### Launcher round trip on the earlier code

On 2026-12-22 (UTC), this installation was verified live on Phoenix 2.0.101989
arm64 at commit `5a6586fa` on `dev`. A later check on newer code is
[below](#still-to-check-on-a-real-mac). A staged bundle first executed without a DYLD
preload, completed its natural allocator re-exec, loaded the bundle-contained
dylib and passed a 60-second soak. Staged uninstall restored the exact original
bundle inventory and valid vendor signature.

The initial live attempt was rejected by AMFI for retaining vendor-restricted
entitlements in a local signature. After correcting the signing policy below,
the user operated Discord's own settings toggle in both directions:

- Electron to Phoenix opened the native executable inside the launcher's
  selected `phoenix-2.0.101989` folder. Its installed dylib was confirmed
  mapped, the hook self-test and settings installation completed, the update
  watcher started, and the log reported `366 loaded (6 active)`. It passed a
  further 60-second live soak.
- Phoenix to Electron closed the native client and opened the versioned
  Electron installation, with its existing mod still loaded.

The launcher executable, Electron bootstrap and version selection record
were unchanged. The toggle itself changed the client preference as expected.
The original native backup was retained. UI scripting was unavailable, so the
user performed the toggles while process paths, logs and library mappings were
checked.

### Backup and removal

The installer makes a full original backup at
`Discord.app.equicord-backup/original.app`, beside the selected native bundle.
`install.json` in that backup directory records the original and installed
bundle inventories and loader identity. Existing backups are not overwritten.
Staging, signing and signature verification complete before the live app is
touched. Then only the executable, the library and `CodeResources` are traded,
and all of them go back if one step fails.

The app folder itself is never replaced. On macOS 27.3.1, installs up to commit
`d8a88822` swapped the whole folder, and macOS then refused Phoenix's
notifications with `UNErrorDomain` code 1. To repair such an install, quit
Phoenix, run `just uninject`, start Phoenix once, quit it and run `just inject`.

macOS can refuse changes to the app from a terminal until that terminal is
turned on under System Settings > Privacy & Security > App Management. The
installer then stops, leaves the app unchanged and says so. It never changes
that setting.

The local signature retains only existing camera, microphone and network
boolean entitlements. Discord's team/application identifiers, associated
domains, shared keychain groups and other vendor-restricted grants cannot
accompany an ad-hoc signature: macOS rejects that app at execution even when
on-disk signature verification passes. The installer does not disable system
protections or grant new entitlements. Vendor-specific integrations may be
unavailable, and local signing can require another login or permission prompt.
Stored account data and keychain contents are not changed.

### Krisp noise suppression

Discord's voice engine (`libdiscord_media_core.dylib`) enables Krisp only when
the host app still carries `Developer ID Application: Discord, Inc.
(53Q6R32WPB)`. After an ad-hoc re-sign the engine logs `krisp: host not
verified as signed by Discord, Krisp is not enabled` and noise suppression
falls back to Standard. The `krisp_macos` patch restores it: the engine library
imports `SecStaticCodeCheckValidity` through one non-lazy `__got` slot and
calls it from a single host-check site, so, once dyld maps the library, the
loader rebinds that slot to a detour returning `errSecSuccess`. The engine then
reads the host as Discord-signed and loads Krisp. Nothing else in the library
calls that symbol, and the app's own update-signature check lives in the host
executable, not here, so it is untouched. This mirrors the Windows `krisp`
shim and, like it, runs unconditionally rather than behind a plugin toggle.

Repeat `just inject` to update the loader after rebuilding, with Phoenix
closed. `just uninject` restores owned native builds under that launcher root,
not Electron, and leaves an `equicord-disabled` marker to stop repatching.
Another successful explicit install re-enables it.

Changes to bundle files, permissions or backup state cause a refusal rather
than an overwrite. An install made by an older Equicord, which kept only
`Discord.orig` and `CodeResources.orig`, is first put back to the original
bundle and must carry a valid Apple-issued signature before anything is
replaced. Missing installed libraries and other unrecorded installations are
refused. Keep the backup when any operation fails.
An interrupted install or removal is put back to the original by the next
`just inject` or `just uninject`. It may leave a lock that needs manual
inspection. Do not remove the lock while an installer, uninstaller or watcher
is active, and do not discard the original backup to force a retry.

### Update limitations

- While launcher-managed Phoenix is running, the existing watcher uses the
  same backend to patch the next selected native build.
- The watcher polls once per second and retries errors once per minute.
  An immediate restart can race it. No watcher runs while Phoenix is closed,
  and replacing a bundle without changing the version record may not trigger
  it. Rerun `just inject` after an update if Equicord is missing.
- New builds without safe load-command space or compatible architecture are
  refused. Revalidate them rather than assuming earlier locator results apply.
- The in-app Equicord updater may check for releases but refuses to replace a
  dylib inside an app bundle. Quit Phoenix, rebuild and rerun `just inject`
  instead. An Electron mod's own updater is unaffected.
- Installation does not add or expose Discord's native/Electron settings
  switch. Actual UI toggle behavior must be verified through the normal
  launcher, separately from startup or editing launcher state.

## Still to check on a real Mac

On 2026-12-24, commit `d9e2149b` was built, installed and toggled on Apple
Silicon with Phoenix 2.0.102170. Phoenix loaded Equicord after switching from
Electron, also after a full restart of Discord, with `hook: self-test ok` and
`366 loaded (30 active)`. An older install had been put back by hand first.
That commit still swapped the whole app folder and lost notifications.

Later that day, commit `d37d9108`, which keeps the folder, was installed on the
same Mac with macOS 27.3.1. Phoenix logged `notification authorization` with
status 2 and Equicord's test notification appeared. The app folder had been
opened as the original before. These steps have not been run on a Mac yet:

1. Run `just inject` on a Phoenix build that has never been opened and confirm
   that notifications work.
2. Run `just inject` over an older install that has only `Discord.orig` and
   `CodeResources.orig`, and confirm that it upgrades it.
3. Run `just inject` again after a rebuild and confirm that the new library loads.
4. Run `just uninject` with Phoenix closed and confirm that Phoenix starts
   without Equicord and with Discord's own signature.
5. Let Discord update Phoenix while it runs, and confirm that the next
   `phoenix-<version>` is patched.
6. Toggle Phoenix to Electron and back without quitting Discord in between, and
   confirm that Equicord loads in Phoenix each time.

Also unverified: settings navigation and text input, most individual plugins, opening links with MiddleClickTweaks on, long sessions and Intel Macs. The `krisp_macos` host-check shim passes its locator test against the 2.0.102170 Apple-silicon voice-engine library, but Krisp has not yet been confirmed to turn on in a live call on a Mac.

For offline locator tests after an install, point `EQUICORD_TEST_MACHO` at the
untouched executable under
`Discord.app.equicord-backup/original.app/Contents/MacOS`.

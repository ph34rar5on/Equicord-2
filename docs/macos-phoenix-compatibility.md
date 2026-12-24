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
not edited. Phoenix keeps its natural allocator re-exec and normal launcher
data paths. Equicord uses persistent `~/.local/share/equicord` storage unless
`EQUICORD_HOME` is explicitly overridden.

### Launcher round trip on the earlier code

On 2026-12-22 (UTC), this installation was verified live on Phoenix 2.0.101989
arm64 at commit `5a6586fa` on `dev`. It has not been repeated since the installer
was brought to `main`. A staged bundle first executed without a DYLD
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
Staging, signing and signature verification complete before an atomic bundle
exchange. Signing failure leaves the live app unchanged.

The local signature retains only existing camera, microphone and network
boolean entitlements. Discord's team/application identifiers, associated
domains, shared keychain groups and other vendor-restricted grants cannot
accompany an ad-hoc signature: macOS rejects that app at execution even when
on-disk signature verification passes. The installer does not disable system
protections or grant new entitlements. Vendor-specific integrations may be
unavailable, and local signing can require another login or permission prompt.
Stored account data and keychain contents are not changed.

Repeat `just inject` to update the loader after rebuilding, with Phoenix
closed. `just uninject` restores owned native builds under that launcher root,
not Electron, and leaves an `equicord-disabled` marker to stop repatching.
Another successful explicit install re-enables it.

Changes to bundle files, permissions or backup state cause a refusal rather
than an overwrite. An install made by an older Equicord, which kept only
`Discord.orig` and `CodeResources.orig`, is first put back to the original
bundle and must carry a valid Apple-issued signature before anything is replaced. Missing
installed libraries and other unrecorded installations are refused. Keep the backup when any operation fails.
An interrupted transaction may leave a lock or staged bundle that needs manual
inspection. Do not remove those while an installer, uninstaller or watcher is
active, and do not discard the original backup to force a retry.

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

The installer came from `dev`, where it was tested live. On `main` it has only
been compile-checked and linted for macOS from Linux, which neither links the
library nor runs the macOS tests.

1. Run `just test` and `just build` on the Mac. The install, uninstall, signing
   and lock tests only run there.
2. Quit Phoenix, run `just inject`, start regular Discord and use its toggle.
   The running executable must be inside `phoenix-<version>`, and
   `~/.local/share/equicord/equicord.log` must show `hook: self-test ok` and the
   loaded plugins.
3. Switch back to Electron and confirm that it opens unchanged.
4. Run `just inject` again after a rebuild and confirm that the new library loads.
5. Run `just uninject` with Phoenix closed and confirm that Phoenix starts
   without Equicord and with Discord's own signature.
6. Let Discord update Phoenix while it runs, and confirm that the next
   `phoenix-<version>` is patched.

Also unverified: settings navigation and text input, notifications, individual
plugins, opening links with MiddleClickTweaks on, long sessions and Intel Macs.

For offline locator tests after an install, point `EQUICORD_TEST_MACHO` at the
untouched executable under
`Discord.app.equicord-backup/original.app/Contents/MacOS`.

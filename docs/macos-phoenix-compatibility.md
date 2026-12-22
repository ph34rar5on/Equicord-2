# Apple Silicon compatibility

Offline checks on 2026-12-21 used Phoenix 2.0.101989, Mach-O build
`7f9a0a1d679936b292ad59bc59d6407e`, on macOS arm64.

## Push-access lookup

The initial repairs left `patches::push_access::tests::locates_the_verdict_fn`
failing with:

```text
EQUICORD_TEST_MACHO: push access: evaluator anchor not unique (0 matches)
```

The legacy locator in
[`push_access.rs`](../crates/equicord-loader/src/patches/push_access.rs)
expects the concatenated literal
`declarative notification settings save failed no open network capture session`.
That literal is absent from this executable. Its component strings exist
separately, but their references do not establish the expected access evaluator:
the save-failure text leads to an asynchronous settings-save task, while the
network-capture text belongs to devtools.

Searching only for the save-failure text or a nearby header can select unrelated
code. The ARM64 fallback instead validates exact general and desktop app-access
experiment name slices, requires a unique referenced definition for each, and
examines callers of their shared evaluator candidates.

Only a unique scalar wrapper with the verified state guards, early return two,
one evaluator call, returned-byte comparison with one and private frame
save/restore is accepted. Altered branches, other work, object or hidden-output
stores, ambiguous candidates and changed entry bounds are refused.

The existing forced value two is unchanged. Offline tracing established that
this is a sentinel carried by the notification adapter, not a boolean experiment
override. Its no-restriction reason maps to the allowed access-gate verdict.
The independent unreadable-grants warning guard is not patched. Neither the raw
experiment evaluator nor every experiment-referencing function is patched.

The original real-image locator test now passes without changing expected pins.
This proves offline discovery on the build above, not live notification delivery.

## Reproduce

From the repository root, point the test at the executable inside the installed
Phoenix app, not the normal Electron client:

```sh
export EQUICORD_TEST_MACHO="/path/to/Discord.app/Contents/MacOS/Discord"
export EQUICORD_SURVEY_PINS=1
cargo test --offline -p equicord-loader patches::push_access::tests::locates_the_verdict_fn -- --exact --test-threads=1
```

The command should pass on the build above. Survey mode does not write locator
pins. A test with its image variable unset does not validate that platform.

If the launcher-managed bundle already has Equicord installed, use the
untouched executable under `Discord.app.equicord-backup/original.app/Contents/MacOS`
for offline tests that expect an unmodified image.

To repeat the full validation with the same image:

```sh
RUST_TEST_THREADS=1 just test
just build
```

## Validation scope

- The push-access module has positive and negative regression coverage alongside
  the unchanged real-image test and legacy-anchor rejection tests.
- Full validation includes formatting, plugin type checking, strict workspace
  Clippy, workspace tests with the Mac image, and the native arm64 release build.
- The surface inline-style test covers mouse input dispatch and
  cancellation-field discovery.
- Windows PE and Linux ELF locator checks were not performed because their image
  variables were unset. No locator pins were updated.
- The initial offline checks did not launch or modify Discord. The later live
  retest below covers startup only, not full calling-convention or layout safety.

The fallback recognizes the currently verified experiment names and wrapper
shape. Future changes must be revalidated rather than handled by a guessed
address, the first candidate, a skipped test or rewritten expected pins.

## Live startup retest

On 2026-12-22 (UTC), revision `0a84445` was tested against the same Phoenix
2.0.101989 arm64 build using the generated Equicord app copy and fresh
`EQUICORD_HOME` and `LIBDISCORD_DATA_DIR` directories.

The earlier startup crashed on the `link-opener` thread with a null-pointer
`EXC_BAD_ACCESS`. The platform URL opener consumes an argument in `x5`, while
the old MiddleClickTweaks detour forwarded only three arguments. The revision
above forwards all eight integer argument registers and rejects platform
targets that require stack arguments. Native regression coverage checks the
trailing context value and the original return value.

The rebuilt loader was confirmed mapped into the app copy. Both
MiddleClickTweaks URL hooks installed, the hook self-test passed, the settings
section installed and the loader reported `366 loaded (6 active)`. The process
passed a 60-second soak after plugin initialization and remained alive at the
final check more than four minutes after launch. No crash report for that
process was present, and the source Phoenix executable's hash was unchanged.

The previous startup crash did not recur during this run. This is not a clean
all-feature pass: the limitations below were still logged, and interactive URL
opening, settings pages and notification delivery were not exercised.

## Remaining macOS compatibility issues

These are observations from that arm64 build and revision, not claims about
every macOS build. Locator and hook diagnostics describe installation failures,
not independently reproduced UI behavior. Addresses are omitted because they
change with the build and ASLR.

### Hook and layout failures

- The context-menu textarea hook, `chat_bar`, `user_area` and `nickname_icons`
  reported `call relay out of range`. Other context-menu paths installed.
- BetterFolders reported a hook failure because the set target's function ends
  inside the patched range. The toggle diagnostic alone showed no error.
- Masked settings inputs were unavailable because the `FieldState` editor
  entity was not located.

### Missing locator targets

- LimitlessScreenshare: `can_use_stream_quality` had zero matches.
- StreamingCodecDisabler: `build_codec_offers` had zero matches.
- VolumeBooster: `amplitude_to_perceptual_f32` was not found from `USER_VOLUME`.
- BlockKrisp: `krispGlobalInit` had zero matches.
- UnlockedAvatarZoom: `ImageCrop::new` was not found through
  `image_crop.rs` column 25.
- NoMosaic: neither host allocator was located.

These features need validated targets and live follow-up. Do not replace a
missing target with a guessed address or change pins to hide a refusal.

### Explicit platform gaps

- Equicord's desktop-notification integration reports
  `no desktop notifications on arm64`. This does not establish whether
  Phoenix's own native notifications work.
- Surface-class background images require a Div layout closure currently
  located only on Windows.
- `expression_picker` reports that it is unavailable on this platform.
- Streamer-mode integration explicitly does not support arm64.
- Composer draft tracking is unavailable because the arm64 chat-bar hook
  supplies no pane.

### Standalone-copy update watching

The generated app copy does not run inside a `phoenix-<version>` directory.
Repatch therefore reported that Phoenix updates are not watched for that copy.
After a source update, rebuild as needed and rerun the injector against the
new native bundle rather than assuming the existing copy was updated.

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

### Verified launcher round trip

On 2026-12-22 (UTC), the launcher-managed installation was verified on the same
Phoenix 2.0.101989 arm64 build. A staged bundle first executed without a DYLD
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
  Electron installation. The user confirmed Illegalcord was visible, and the
  existing bootstrap still required `~/IllegalcordPlus/dist/desktop`.

The launcher executable, Electron bootstrap and version selection record
were unchanged. The toggle itself changed the client preference as expected.
The original native backup was retained. UI scripting was unavailable, so the
user performed the toggles while process paths, logs and library mappings were
checked. This does not clear the other macOS limitations listed above.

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
than an overwrite. Missing installed libraries and unrecorded old installations
are not accepted as healthy installs. Keep the backup when any operation fails.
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
  instead. The Electron/Illegalcord updater is unaffected.
- Installation does not add or expose Discord's native/Electron settings
  switch. Actual UI toggle behavior must be verified through the normal
  launcher, separately from startup or editing launcher state.

### Still unverified

- Interactive settings navigation, scrolling, text input and plugin toggles.
- Message reception, notification delivery and notification clicks.
- Individual plugin behavior beyond startup. Only six plugins were active.
- URL opening and MiddleClickTweaks blocking behavior after the ABI repair.
- Settings persistence across a second modified-client launch and live
  no-argument discovery.
- The optional all-plugin smoke test, long sessions and broader crash freedom.
- Intel macOS behavior and Windows/Linux compatibility for this change.

## Live verification procedure

Repeat this procedure for each new build. The retest above completed startup
and soak checks only. Record the remaining manual checks separately from both
that result and the offline checks.

### Prepare and launch

1. Run the offline checks and release build above against the exact Phoenix
   executable you will launch. If Cargo is missing from PATH on a Homebrew
   rustup installation, use `export PATH="/opt/homebrew/opt/rustup/bin:$PATH"`
   in that terminal.
2. Quit any existing Equicord Phoenix copy through its own menu. Do not quit or
   kill regular Discord by process name. The injector may replace the existing
   `~/Applications/Equicord Phoenix.app`, so keep anything important out of that
   generated copy.
3. From the repository root, select the native bundle explicitly and create
   fresh test directories. For the build used above:

   ```sh
   source_app="$HOME/Library/Application Support/discord/phoenix-2.0.101989/Discord.app"
   session="$(mktemp -d "${TMPDIR:-/tmp}/equicord-live.XXXXXX")"
   mkdir -p "$session/equicord" "$session/libdiscord"
   printf 'Keep this evidence directory: %s\n' "$session"
   git rev-parse HEAD > "$session/revision.txt"
   sw_vers > "$session/macos.txt"
   shasum -a 256 "$source_app/Contents/MacOS/Discord" \
       target/release/libequicord.dylib > "$session/images.sha256"
   EQUICORD_HOME="$session/equicord" \
       LIBDISCORD_DATA_DIR="$session/libdiscord" \
       target/release/equicord-inject "$source_app" --multi-instance \
       > "$session/stdout.log" 2> "$session/stderr.log"
   ```

   This command stays in the foreground. Use another terminal to inspect the
   printed evidence directory while Phoenix runs. The injector prepares an
   ad-hoc-signed copy and launches it, leaving the source bundle alone. Do not
   substitute `/Applications/Discord.app`, which is the Electron client on
   this machine. Do not pass the source executable directly, which bypasses
   app-copy preparation.

The test directories separate Equicord settings and Phoenix data, not the macOS
keychain, permissions or network. Use a test account if login is needed, never
copy credentials into the test directory, and do not enable every plugin for
the first run. Permission prompts may appear for the re-signed copy.

### Verify behavior

- Confirm the running executable is under
  `~/Applications/Equicord Phoenix.app/Contents/MacOS`, using Activity Monitor's
  process details. Confirm regular Discord is unaffected.
- Inspect `equicord/equicord.log` inside the evidence directory. Require
  `macOS: attaching to the re-exec'd Phoenix image`, `push access: granted`,
  `hook: self-test ok`, `settings: Equicord section installed` and
  `plugins: ... loaded (... active)`. Record hook refusals, unavailable
  subsystems, panics and plugin failures as failures or explicit limitations,
  not a clean pass. A log claiming installation does not prove UI safety.
- Leave the app running for at least 60 seconds. Open and close settings,
  visit the Equicord and Plugins pages, scroll, edit a text field and toggle
  one reversible plugin setting. Confirm input, layout and navigation still
  work. Enable additional plugins individually and record which were tested.
- With a test account, verify receiving a message and a desktop notification
  from another account, subject to Phoenix notification preferences and macOS
  notification permission and Focus settings. Keep message contents private.
  If login or a second account is unavailable, mark delivery as untested.
  `push access: granted` alone is not notification-delivery verification.
- Quit the copy normally and repeat the launch with the same test directories
  to check restart and settings persistence. Reuse the `session` variable,
  rather than running `mktemp` again. A separate run with the same environment
  assignments and `target/release/equicord-inject` with no arguments checks
  default discovery. Confirm the selected copy came from the intended build,
  accounting for the standalone-app precedence documented in the main README.

### Optional all-plugin smoke test

After the manual startup check, quit the copy and run:

```sh
copy="$HOME/Applications/Equicord Phoenix.app"
exe="$(/usr/bin/plutil -extract CFBundleExecutable raw -o - "$copy/Contents/Info.plist")"
bash scripts/smoke-macos.sh --app "$copy/Contents/MacOS/$exe" \
    --timeout 180 --soak 60 \
    > "$session/smoke.stdout.log" 2> "$session/smoke.stderr.log"
```

Use the same terminal so `session` still names the evidence directory. The
script needs the prepared copy, enables every bundled plugin in a separate
temporary home, stops only its spawned PID and deletes its temporary files.
Its redirected output retains the printed loader log, but not necessarily all
process output. Check its exit status. A pass covers only its startup assertions
and soak window, not interactive behavior or notification delivery.

### Retain results and stop

Quit only the test copy through its menu. Record the source version, revision,
image hashes, startup result, soak duration, manual checks and any skipped
checks. Keep the evidence directory until failures are understood. If the app
crashes, retain the matching `Discord*.ips` report from
`~/Library/Logs/DiagnosticReports`, matching its time and executable path.
Review logs and crash reports for private data before sharing.

The generated app copy keeps the library path in its plist. Opening it from
Finder later does not reuse the temporary test environment, so use the explicit
launch command for repeat tests. Do not delete or move the library while the
copy needs it. Remove only the generated copy and this run's temporary evidence
directory when no longer needed, leaving the original installation and normal
Discord data untouched.

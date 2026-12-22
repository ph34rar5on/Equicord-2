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

### Update watching

The generated app copy does not run inside a `phoenix-<version>` directory.
Repatch therefore reported that Phoenix updates are not watched for that copy.
After a source update, rebuild as needed and rerun the injector against the
new native bundle rather than assuming the existing copy was updated.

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

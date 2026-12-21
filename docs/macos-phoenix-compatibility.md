# Apple Silicon compatibility

Offline checks on 2026-12-21 used Phoenix 2.0.101989, Mach-O build
`7f9a0a1d679936b292ad59bc59d6407e`, on macOS arm64.

## Remaining push-access failure

`patches::push_access::tests::locates_the_verdict_fn` still fails with:

```text
EQUICORD_TEST_MACHO: push access: evaluator anchor not unique (0 matches)
```

The locator in
[`push_access.rs`](../crates/equicord-loader/src/patches/push_access.rs)
expects the concatenated literal
`declarative notification settings save failed no open network capture session`.
That literal is absent from this executable. Its component strings exist
separately, but their references do not establish the expected access evaluator:
the save-failure text leads to an asynchronous settings-save task, while the
network-capture text belongs to devtools.

Searching only for the save-failure text or a nearby header can select unrelated
code. The evaluator's identity, argument layout and verdict semantics remain
unverified. The loader therefore reports the refusal before writing a push-access
patch. The original locator test remains enabled and failing.

This does not establish that Discord's own push notifications are broken.
No live client behavior was tested.

## Reproduce

From the repository root, point the test at the executable inside the installed
Phoenix app, not the normal Electron client:

```sh
export EQUICORD_TEST_MACHO="/path/to/Discord.app/Contents/MacOS/Discord"
export EQUICORD_SURVEY_PINS=1
cargo test --offline -p equicord-loader patches::push_access::tests::locates_the_verdict_fn -- --exact --test-threads=1
```

The command is expected to fail on the build above. Survey mode does not write
locator pins. A test with its image variable unset does not validate that platform.

To repeat the full validation with the same image:

```sh
RUST_TEST_THREADS=1 just test
just build
```

## Recorded validation

- Formatting, plugin type checking and strict workspace Clippy passed.
- All 18 injector tests passed.
- Loader tests: 953 passed, one failed, two ignored. The failure is push-access.
- The original macOS surface inline-style test passed, including mouse input
  dispatch and cancellation-field discovery.
- The native arm64 release build succeeded and bundled 361 plugins.
- Windows PE and Linux ELF locator checks were not performed because their image
  variables were unset. No locator pins were updated.
- Discord was not launched, injected into or modified. Passing offline locators
  does not prove live calling-convention or layout safety.

Further work must establish a unique evaluator through verified references and
call/data flow, validate its arguments and verdict handling, and add regression
coverage. Do not substitute a guessed address, accept the first candidate, skip
the test or rewrite expected pins to hide this failure.

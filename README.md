# [<img src="https://equicord.org/assets/favicon.png" width="40" align="left" alt="Equicord">](https://github.com/Equicord/Equicord-2) Equicord

[![Equicord](https://img.shields.io/badge/Equicord-grey?style=flat)](https://github.com/Equicord/Equicord-2)
[![Tests](https://github.com/Equicord/Equicord-2/actions/workflows/test.yml/badge.svg?branch=dev)](https://github.com/Equicord/Equicord-2/actions/workflows/test.yml)
[![Discord](https://img.shields.io/discord/1173279886065029291.svg?color=768AD4&label=Discord&logo=discord&logoColor=white)](https://equicord.org/discord)

Equicord for Discord Phoenix, Discord's native desktop client.

You can join our [Discord server](https://equicord.org/discord) for commits, changes, chatting, or even support.

> :exclamation: **This is not production ready.** There are no releases yet, and a Discord update can break a feature until it is fixed.

## Platforms

| Platform | State |
| --- | --- |
| Windows | The furthest along. Every feature is built here first. |
| Linux | Plugins, gateway events and the settings pages work. Message hooks, REST, toasts, the typing hook and devtools are not ported yet. |
| macOS | Regular Discord's Phoenix toggle can load Equicord, checked live on Apple Silicon. Most features still need a check on a real Mac. See the [compatibility notes](docs/macos-phoenix-compatibility.md). |

## Installing Equicord Devbuild

### Dependencies

[Git](https://git-scm.com/download), [Rust](https://rustup.rs), [just](https://just.systems), [Node.JS](https://nodejs.org) 22.18 or newer and [pnpm](https://pnpm.io) are required.

Clone Equicord:

```shell
git clone https://github.com/Equicord/Equicord-2
cd Equicord-2
```

Install dependencies:

```shell
just setup
```

Build Equicord:

```shell
just build
```

For redistribution, run `node scripts/third-party-licenses.mjs` and include `dist/THIRD-PARTY-LICENSES.txt` with the binaries.

### Optional Rushc build

Run `just build-native` for a debug build or `just build-native-release` for an optimized build. Windows also needs `clang`, `lld-link` and `llvm-dlltool`.

When the repository includes `rushc.json`, the first build downloads the matching release archive, checks its SHA-256 hash and extracts it under `target/rushc-tools`. To pin a version, review the release's `rushc.json` and commit it at the repository root. Without a pin the recipes use `rushc` from PATH. Set `RUSHC` to a local compiler path to override either choice.

For a local build, run `cargo build --release --locked` in the Rushc checkout and add its `target/release` directory to the front of your PATH. Then run these commands from the Equicord checkout.

```shell
rustup component add rust-src
just build-native
```

These experimental builds bundle the plugins and write the loader and injector to `target/rushc-native` or its `release` subdirectory. Rushc archives include Cargo and the Rust standard library sources. The launch and install recipes still use the release build from `just build`.

### Running

Windows

```shell
just inject
```

Close Discord Phoenix first. `just uninject` removes it, and `just launch` starts Phoenix with Equicord loaded once.

All three take the folder of a Phoenix install that is somewhere else.

```shell
just inject C:\path\to\discord-phoenix
```

On Windows, `just inject` can change the signed Discord executable. [Issue #230](https://github.com/Equicord/Equicord-2/issues/230) reports a "Discord installation is corrupt" warning and repeated DiscordSystemHelper signature failures when registering elevated keybinds.

If this happens, close Phoenix and run `just uninject` for the affected build. If the warning persists when starting Discord normally, reinstall that channel from Discord. Use `just launch` on a clean install to leave the executable and future updates unchanged.

Linux

```shell
just launch /path/to/discord-phoenix
```

Or start Phoenix with `LD_PRELOAD=/path/to/libequicord.so`.

MacOS

To use regular Discord's Phoenix toggle, quit Phoenix and install into the
native build selected by Discord's launcher:

```shell
just build
just inject
```

Start regular Discord normally. When its own toggle selects Phoenix, that
native bundle loads Equicord. Switching back selects Electron and leaves any
existing Electron mod unchanged. This installer does not change the toggle
preference or make an unavailable switch appear.

`just uninject` restores the original native bundles installed through this
tool and disables automatic repatching. Quit those Phoenix clients first.
After rebuilding Equicord, rerun `just inject` while Phoenix is closed to
update the installed loader.

For another channel or a staged test installation, pass its Discord data
directory to `just inject` or `just uninject`. The directory must contain
`install-state/phoenix.toml` and the selected `phoenix-<version>` build.
See [macOS compatibility notes](docs/macos-phoenix-compatibility.md#launcher-managed-installation)
for backups, refusal conditions and update limitations.

For a standalone test copy instead:

```shell
just launch "/path/to/Discord Phoenix.app"
```

It copies Phoenix to `~/Applications/Equicord Phoenix.app`, signs the copy and starts it with Equicord loaded.

To use your own name and icon, add `--name` and `--icon` (or `--image`). PNG, JPEG, WebP, GIF and ICO files work.

```shell
target\release\equicord-inject.exe --install --name "My Chat" --icon C:\path\to\icon.png
just launch --name "My Chat" --icon /path/to/icon.png /path/to/discord-phoenix
```

On Windows, `just inject` also takes them, but a name or path with spaces only works with the command above. On Linux and macOS, launching without them goes back to the default. The macOS `just inject` refuses them, because it keeps Discord's own app.

The log is in `~/.local/share/equicord/equicord.log` on Linux and macOS.

### macOS ARM64 URL-hook startup fix

On Apple silicon, Phoenix 2.0.101989 could crash during startup on the `link-opener` thread with `EXC_BAD_ACCESS`. The native platform URL opener uses six register arguments, but the MiddleClickTweaks detour forwarded only three, dropping a context pointer passed in `x5`.

The ARM64 platform detour now forwards all six arguments unchanged and preserves the returned pointer. Both the detour and its trampoline call use `extern "C-unwind"`. The separate Mac URL opener and the x86-64 hooks are unchanged.

The native URL hook is installed even when MiddleClickTweaks is disabled, so disabling the plugin alone does not avoid the affected code.

Run the argument and return-value regression test with:

```shell
cargo test -p equicord-loader platform_url_hook_forwards_all_six_arguments_and_the_result
```

The fix was tested live on macOS ARM64 with Phoenix 2.0.101989. This verifies the startup fix, not support for every plugin or platform.

## Contributing

Start with [CONTRIBUTING.md](CONTRIBUTING.md). Run `just` to list the build, lint and test recipes.

## Disclaimer

Discord is a trademark of Discord Inc. and is mentioned solely for descriptive purposes. Mention of Discord does not imply any affiliation with or endorsement by Discord Inc.

<details>
<summary>Using Equicord violates Discord's terms of service</summary>

Client modifications are against Discord’s Terms of Service.

However, Discord is pretty indifferent about them and there are no known cases of users getting banned for using client mods! So you should generally be fine if you don’t use plugins that implement abusive behaviour. But no worries, all inbuilt plugins are safe to use!

Regardless, if your account is essential to you and getting disabled would be a disaster for you, you should probably not use any client mods (not exclusive to Equicord), just to be safe.

Additionally, make sure not to post screenshots with Equicord in a server where you might get banned for it.

</details>

## License

Equicord is free software under the GNU General Public License, version 3 or any later version. The full text is in [LICENSE](LICENSE).

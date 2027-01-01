<img src="assets/aurelia_logo_v6.svg" alt="Aurelia, the command-line Steam client and launcher written in Rust" title="Aurelia" align="left" height="80" />

# Aurelia: a command-line Steam client and launcher for Linux, macOS and Windows

**A fast, lightweight, headless Steam launcher and library manager written in Rust. Install, update and play your Steam games entirely from the terminal.**

[![License: GPL-3.0-or-later](https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org/)
[![Status: Beta](https://img.shields.io/badge/status-beta-yellow.svg)](https://github.com/Drackrath/Aurelia/wiki/Features)
[![AUR](https://img.shields.io/badge/AUR-aurelia-1793d1.svg)](https://aur.archlinux.org/packages/aurelia)
[![crates.io](https://img.shields.io/crates/v/aurelia-steam.svg)](https://crates.io/crates/aurelia-steam)

<br clear="left" />

[![Discord](https://img.shields.io/badge/Discord-Join%20us-5865F2?logo=discord&logoColor=white)](https://discord.gg/V93CUXvka) [![Ko-fi](https://img.shields.io/badge/Ko--fi-Support%20me-FF5E5B?logo=ko-fi&logoColor=white)](https://ko-fi.com/drackrath) [![Patreon](https://img.shields.io/badge/Patreon-Support%20me-F96854?logo=patreon&logoColor=white)](https://www.patreon.com/cw/Drackrath)

> [!WARNING]
> **Disclaimer: read before use.**
> Aurelia is an **independent, unofficial project** and is **not affiliated with, authorized, sponsored, or endorsed by Valve or Steam** in any way. "Steam" and "Valve" are trademarks of Valve Corporation.
>
> - **It modifies Steam's files directly.** Doing so may corrupt or damage your Steam installation, potentially forcing a full reinstallation. Back up your data first.
> - **No warranty for games launched outside the official Steam launcher.** Titles started through Aurelia bypass the normal Steam client and may not behave as expected.
>
> Use Aurelia entirely **at your own risk**. The authors accept no liability for damage to your Steam installation, lost data, or banned or suspended accounts.

Aurelia is a pure command-line Steam launcher and library manager. No CEF, no WebViews,
no GUI. It talks to Steam's real network protocols through
[`steam-vent`](https://codeberg.org/steam-vent/steam-vent), so you can log in, manage your
library, install and update games, sync Steam Cloud saves, manage Steam Workshop content,
see your friends and chat with them, and launch titles (natively, through Proton or Wine on
Linux, or through an in-Wine Steam client on macOS) entirely from a terminal or a script.

Because it never needs a desktop session, it runs where the official Steam client can't:
over SSH, on a headless Linux server, in a container, on a low-memory box, or as one step
inside a shell script. Every command speaks `--json`, so it is equally at home as a backend
for another launcher.

It is the modern successor to **OpenSteamClient**, rebuilt in Rust for a smaller footprint,
memory safety, and a scriptable, headless-friendly workflow. It is also a full-fledged
alternative to **SteamCMD**, one that can *launch* the games it installs.

```bash
aurelia login
aurelia list --installed
aurelia install 1245620
aurelia play 1245620
```

---

## Contents

- [Why Aurelia?](#why-aurelia)
- [How it compares](#how-it-compares)
- [Install](#install)
- [Code signing policy](#code-signing-policy)
- [Build from source](#build-from-source)
- [Published crates](#published-crates)
- [Usage](#usage)
- [Configuration](#configuration)
- [Documentation](#documentation)
- [FAQ](#faq)
- [Contributing](#contributing)
- [Acknowledgments](#acknowledgments)
- [License](#license)

---

## Why Aurelia?

- **No web technology.** No Electron, CEF, or embedded browser. Idle memory is about
  20 MB instead of the official Steam app's hundreds.
- **Fast and scriptable.** A pure Rust CLI: instant startup, easy to automate, and every
  command speaks `--json` for machine-readable output.
- **Linux first, macOS and Windows too.** 64-bit clean, with first-class Proton and Wine
  management on Linux. On macOS it launches native Mac builds directly and Windows builds
  through the in-Wine Steam client. No X11 or Wayland session required for library and
  download work, so it works over SSH and on headless servers.
- **Deep Steam integration.** PICS metadata, the content CDN, Steam Cloud, app ownership
  tickets, depot browsing, DLC management, and Steam Workshop, all built on open, documented
  protocols.
- **Open source.** GPL-3.0-or-later licensed, with no dependency on opaque 32-bit legacy Steam binaries.

<details>
<summary><h3>How it compares</h3></summary>

| Feature | Official Steam | OpenSteamClient | SteamCMD | **Aurelia** |
|---|---|---|---|---|
| **Architecture** | Electron + C++ | C++ with Qt | C++ (proprietary) | Pure Rust |
| **Idle RAM** | ~400-800 MB | ~100-200 MB | ~50 MB (per run) | ~20 MB |
| **Interface** | Desktop GUI | Desktop GUI | CLI (scriptable) | CLI (scriptable) |
| **Scope** | Everything | Library + launch | Install, update, Workshop | Library, install, launch, Cloud, Workshop, DLC, friends, chat |
| **Download engine** | CDN + P2P LAN | Standard CDN | Standard CDN | Multi-threaded CDN |
| **Authentication** | Full | Core | Full (+ anonymous) | Full (tokens, mobile app, Guard) |
| **Steam integration** | Native | Partial | Content only | Deep (PICS, CDN, Cloud, tickets) |
| **Platforms** | Windows, Linux, macOS | Windows, Linux | Windows, Linux, macOS | Linux (first), Windows, macOS |
| **Open source** | No | Yes | No | Yes (GPL-3.0-or-later) |

**vs. SteamCMD.** [SteamCMD](https://developer.valvesoftware.com/wiki/SteamCMD) is Valve's
official command-line tool and the closest analog to Aurelia, but it is **content-only**: it
downloads and updates app and Workshop files (often anonymously, for dedicated servers) and
little else. Aurelia is a full launcher and library manager. On top of installing and
updating, it lists and searches your library, **launches** games (natively or via
Proton or Wine), syncs Steam Cloud saves, manages DLC and Workshop subscriptions, reads
achievements, and does friends & chat, with every command scriptable via `--json`. SteamCMD is
proprietary and ships only as a prebuilt binary. Aurelia is open source (GPL-3.0-or-later).

</details>

---

## Install

Pick your platform or package manager:

<details>
<summary><h3>Arch Linux (AUR)</h3></summary>

```bash
yay -S aurelia          # or: paru -S aurelia
```

</details>

<details>
<summary><h3>Nix and NixOS (flake)</h3></summary>

The nixpkgs package `aurelia` can lag behind releases; the flake builds the latest
commit:

```bash
nix run github:Drackrath/Aurelia          # run it once
nix profile install github:Drackrath/Aurelia   # install it
```

To add it to a NixOS or Home Manager configuration, add the flake as an input:

```nix
{
  inputs.aurelia = {
    url = "github:Drackrath/Aurelia";
    inputs.nixpkgs.follows = "nixpkgs";
  };
}
```

Then add the package in a module. This assumes `inputs` is passed to your modules
(`specialArgs = { inherit inputs; };`, or `extraSpecialArgs` for Home Manager):

```nix
{ inputs, pkgs, ... }:
{
  environment.systemPackages = [
    inputs.aurelia.packages.${pkgs.stdenv.hostPlatform.system}.default
  ];
}
```

In Home Manager, use `home.packages` instead of `environment.systemPackages`.

There is no binary cache, so Nix builds Aurelia from source on first install.

</details>

<details>
<summary><h3>crates.io (Cargo)</h3></summary>

Needs the [build prerequisites](#prerequisites). The crate is called `aurelia-steam`, and the
command it installs is `aurelia`:

```bash
cargo install aurelia-steam
```

</details>

<details>
<summary><h3>Debian and Ubuntu (.deb)</h3></summary>

Grab the `.deb` for your architecture from the
[latest release](https://github.com/Drackrath/Aurelia/releases/latest):

```bash
sudo apt install ./aurelia_*_amd64.deb
```

</details>

<details>
<summary><h3>Fedora and derivatives (Terra)</h3></summary>

Packaged by [Terra](https://terra.fyralabs.com/); report packaging problems
[there](https://github.com/terrapkg/packages/issues). First add the Terra repository
(see the [Terra docs](https://docs.terrapkg.com/usage/installing/)):

```bash
sudo dnf install --nogpgcheck --repofrompath 'terra,https://repos.fyralabs.com/terra$releasever' terra-release terra-gpg-keys
```

Then install Aurelia:

```bash
sudo dnf install aurelia
```

</details>

<details>
<summary><h3>Prebuilt binaries (Linux, Windows, macOS)</h3></summary>

Every release ships static-ish binaries for `linux_x86_64`, `linux_arm64`,
`windows_x86_64`, `windows_arm64`, `macos_arm64` and `macos_x86_64`.
See the [releases page](https://github.com/Drackrath/Aurelia/releases/latest).

```bash
curl -LO https://github.com/Drackrath/Aurelia/releases/latest/download/aurelia_linux_x86_64
chmod +x aurelia_linux_x86_64 && sudo mv aurelia_linux_x86_64 /usr/local/bin/aurelia
aurelia --help
```

Each release also publishes `SHA256SUMS`, signed with [Sigstore](https://www.sigstore.dev/)
by the release workflow (`SHA256SUMS.sig`, `SHA256SUMS.pem`). To check a download before
installing it:

```bash
for f in SHA256SUMS SHA256SUMS.sig SHA256SUMS.pem; do
  curl -LO "https://github.com/Drackrath/Aurelia/releases/latest/download/$f"
done
sha256sum --ignore-missing -c SHA256SUMS          # the binary matches the published hash
cosign verify-blob SHA256SUMS \
  --signature SHA256SUMS.sig --certificate SHA256SUMS.pem \
  --certificate-identity-regexp '^https://github\.com/Drackrath/Aurelia/\.github/workflows/release\.yml@refs/tags/v' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

For the Windows binaries, see the [code signing policy](#code-signing-policy).

</details>

---

## Code signing policy

<a href="https://signpath.org">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://signpath.org/assets/logo.svg" />
    <img alt="SignPath Foundation" src="https://signpath.org/assets/favicon-50x50.png" height="50" />
  </picture>
</a>

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by
[SignPath Foundation](https://signpath.org).

This applies to the Windows binaries. The release certificate is still being issued, so
releases up to and including v0.8.0 are not signed.

- **Committers and reviewers:** [Aurelia contributors](https://github.com/Drackrath/Aurelia/graphs/contributors) with write access
- **Approver:** [Drackrath](https://github.com/Drackrath)

**Privacy policy:** This program will not transfer any information to other networked systems
unless specifically requested by the user or the person installing or operating it. To do what
you ask of it, Aurelia connects to Steam, covered by the
[Steam privacy policy](https://store.steampowered.com/privacy_agreement/), and to GitHub for
optional downloads such as Proton builds, covered by the
[GitHub privacy statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement).

---

## Build from source

<details>
<summary><h3>Prerequisites</h3></summary>

You'll need a [Rust toolchain](https://rustup.rs/) (edition 2024).

On Linux, install the system dependencies first (Ubuntu 24.04 example):

```bash
sudo apt-get update
sudo apt-get install build-essential pkg-config libssl-dev libx11-dev libxi-dev \
  libxrandr-dev libxinerama-dev libxcursor-dev libxkbcommon-dev libasound2-dev \
  libudev-dev libwayland-dev libgtk-3-dev libpulse-dev libdbus-1-dev \
  libegl1-mesa-dev libgles2-mesa-dev liblzma-dev
```

Windows and macOS need only the Rust toolchain.

</details>

<details>
<summary><h3>Build</h3></summary>

```bash
git clone https://github.com/Drackrath/Aurelia.git
cd Aurelia
cargo build --release
```

The binary is produced at `target/release/aurelia` (`aurelia.exe` on Windows).

</details>

<details>
<summary><h3>With Nix</h3></summary>

The flake pins the same Rust toolchain as `rust-toolchain.toml` and brings every system
dependency, so nothing above needs installing:

```bash
nix build          # build the package; the binary lands in result/bin/aurelia
nix develop        # toolchain, cargo-nextest, cargo-deny, cargo-deb (Linux) and typos
nix fmt            # format Rust and Nix files
nix flake check    # build, clippy, tests, docs, fmt, typos and cargo-deny
```

A single check runs with `nix build .#checks.x86_64-linux.clippy` (or `nextest`, `doc`,
`deny`, …); replace `x86_64-linux` with your system.

</details>

---

## Published crates

Aurelia and the Steam crates it builds on are published on crates.io:

| Crate | What it is | Source |
| --- | --- | --- |
| [`aurelia-steam`](https://crates.io/crates/aurelia-steam) | The `aurelia` command and its library | [Drackrath/Aurelia](https://github.com/Drackrath/Aurelia) |
| [`aurelia-steam-cdn`](https://crates.io/crates/aurelia-steam-cdn) | Depot downloads, forked from [steam-cdn](https://github.com/OccamyLab/steam-cdn) | [Drackrath/aurelia-steam-cdn](https://github.com/Drackrath/aurelia-steam-cdn) |
| [`aurelia-steam-vent-chat`](https://crates.io/crates/aurelia-steam-vent-chat) | Friend chat, forked from [steam-vent-chat](https://codeberg.org/steam-vent/chat) | [Drackrath/aurelia-steam-vent-chat](https://codeberg.org/Drackrath/aurelia-steam-vent-chat) |
| [`aurelia-steam-vent`](https://crates.io/crates/aurelia-steam-vent) | Steam network protocol client, forked from [steam-vent](https://codeberg.org/steam-vent/steam-vent) | [Drackrath/aurelia-steam-vent](https://github.com/Drackrath/aurelia-steam-vent) |
| [`aurelia-steam-vent-core`](https://crates.io/crates/aurelia-steam-vent-core) / [`aurelia-steam-vent-crypto`](https://crates.io/crates/aurelia-steam-vent-crypto) | Shared types and Steam crypto (on rsa 0.10) for `aurelia-steam-vent` | [Drackrath/aurelia-steam-vent](https://github.com/Drackrath/aurelia-steam-vent) |
| [`aurelia-steam-vent-proto`](https://crates.io/crates/aurelia-steam-vent-proto) (with `-proto-common`, `-proto-steam`) | Steam protobuf messages, generated for protobuf 3.7, forked from [steam-vent proto](https://codeberg.org/steam-vent/proto) | [Drackrath/proto](https://codeberg.org/Drackrath/proto) |

`aurelia-steam`, `aurelia-steam-cdn`, `aurelia-steam-vent-chat`, `aurelia-steam-vent` and
`aurelia-steam-vent-core` are licensed under GPL-3.0-or-later. `aurelia-steam-vent-crypto` and
the `aurelia-steam-vent-proto*` crates keep their upstream MIT licence.

<details>
<summary><b>Use Aurelia as a Rust library</b></summary>

To use Aurelia as a library, add `aurelia-steam` to your project and import it as `aurelia`:

```bash
cargo add aurelia-steam
```

Every feature of the command is a Rust function there. Requests and results are typed, and
progress goes to a callback:

```rust
use aurelia::launch::play::{PlayRequest, play};
use aurelia::library::install::{InstallEvent, InstallRequest, install};
use aurelia::library::listing::{ListRequest, list_games};

// Shares one Steam login; keep while games run.
let _host = aurelia::host::start().await?;
// Needs a session stored by `aurelia login` or `aurelia::session`.
let mut client = aurelia::host::shared_authed_client().await?;

let request = ListRequest { installed: true, ..Default::default() };
for listed in list_games(&mut client, request).await? {
    println!("{} {}", listed.game.app_id, listed.game.name);
}

let request = InstallRequest { app_id: 480, ..Default::default() };
install(&mut client, request, &mut |event| {
    if let InstallEvent::Message(text) = event {
        println!("{text}");
    }
})
.await?;

let request = PlayRequest { app_id: 480, ..Default::default() };
play(&mut client, request, std::sync::Arc::new(|event| println!("{event:?}"))).await?;
```

| Module | What it covers |
| --- | --- |
| `session` | Log in, restore and check the login |
| `library` | List, install, update and move games, Cloud saves, Workshop, collections, store data |
| `launch` | Play games, join friends, shaders, launch scripts |
| `compat` | Proton, Steam in Wine, luxtorpeda, umu |
| `host` | One shared Steam login and stand-in games, without running `aurelia daemon` |
| `steam_client` | Friends, chat, market, inventory and other Steam calls |
| `core::config` | Settings |
| `doctor` | Health checks |

The library is pre-1.0, so its API may change between releases.

</details>

---

## Usage

Run `aurelia --help` for every subcommand, or `aurelia <command> --help` for one.

```bash
aurelia login                     # sign in (password + Steam Guard, or --qr)
aurelia list --installed          # your installed games with app ids
aurelia search "<title>"          # find a game's app id
aurelia install <appid>           # download a game (--library <path> picks a drive)
aurelia update <appid>            # update it (verify / uninstall / move work alike)
aurelia play <appid>              # launch it (--proton <runner>, --steam for DRM)
aurelia proton install <runner>   # Linux: get a Proton or GE build
aurelia prefix reset <appid>      # give it a fresh Proton prefix (path / open show it)
aurelia cloud sync <appid>        # sync Steam Cloud saves
aurelia config show               # inspect the configuration
aurelia doctor                    # check servers, login, libraries, proxy (-v for details)
```

Add `--json` to any command for machine-readable output, including errors; `aurelia --json
capabilities` describes every command, event and error type. Logs go to stderr, `-v` to
`-vvv` for more.

📖 New here? The **[Quick-Start](https://github.com/Drackrath/Aurelia/wiki/Quick-Start)**
covers setup on Linux, Windows and macOS plus a cheat sheet. The
**[Usage reference](https://github.com/Drackrath/Aurelia/wiki/Usage)** documents every
command and option.

---

## Configuration

Aurelia stores its configuration and local data under `$XDG_CONFIG_HOME/Aurelia`, or
`~/.config/Aurelia` when that variable is unset (`%USERPROFILE%\.config\Aurelia` on Windows).
An existing `~/.config/Aurelia` stays in use until `$XDG_CONFIG_HOME/Aurelia` exists; to
switch, run `aurelia daemon stop` and move the folder. Set **`AURELIA_CONFIG_DIR`** to relocate it.
That is useful for an embedding driver (e.g. Heroic) that needs Aurelia's state isolated from
a standalone install. Each config directory gets its own session daemon.

<details>
<summary><b>Settings and stored files</b></summary>

- **Library path.** Aurelia auto-detects your existing Steam installation. Inspect the
  resolved configuration with `aurelia config show`.
- **Session.** Refresh tokens are persisted in `session.json` so subsequent invocations
  log in automatically. The file is encrypted with a key kept in the OS keyring when one is
  available, and an encrypted session is never rewritten as plaintext. Steam Guard machine
  tokens live in `machine_tokens.json` next to it, owner-only. See
  [Session storage](https://github.com/Drackrath/Aurelia/wiki/Usage-Authentication#session-storage).
- **Licences.** `play` only starts games the signed-in account may play: owned (free licences
  included), shared through Steam Family, or confirmed by a Steam ownership ticket. Anything
  else is refused with `access_denied` before an update or launch.
- **Launch options.** Per-game launch options use Steam's syntax, including `%command%`
  wrappers and `NAME=value` environment variables. See
  [Launch options](https://github.com/Drackrath/Aurelia/wiki/Usage-Launching#launch-options).
- **Download engine.** Installs, updates, verifications and Workshop downloads share one
  engine. It picks the least-loaded content servers, spreads chunk requests over a pool of
  them, retries a failed chunk on another server, and keeps 64 chunk requests in flight per
  depot. Set **`AURELIA_CDN_CONCURRENCY`** (1–64) to change that, e.g. lower on a shared
  connection.
- **Install backlog.** Unfinished installs are kept in `install_backlog.json` until they
  finish or you `install forget` them. See the
  [installation page](https://github.com/Drackrath/Aurelia/wiki/Usage-Installation-and-Maintenance#install-backlog)
  on the wiki.

</details>

---

## Documentation

| Document | Contents |
|---|---|
| [Wiki home](https://github.com/Drackrath/Aurelia/wiki/) | Index of all documentation |
| [Quick-Start](https://github.com/Drackrath/Aurelia/wiki/Quick-Start) | Per-OS setup and a command cheat sheet |
| [Features](https://github.com/Drackrath/Aurelia/wiki/Features) | What works today, area by area |
| [Usage](https://github.com/Drackrath/Aurelia/wiki/Usage) | Full reference for every command and flag |
| [Steam-Wine](https://github.com/Drackrath/Aurelia/wiki/Steam-Wine) | The Windows Steam client inside Wine (`steam-wine`) |
| [Architecture](https://github.com/Drackrath/Aurelia/wiki/Architecture-00-Overview) | Per-subsystem architectural reference |
| [Releasing](https://github.com/Drackrath/Aurelia/wiki/Releasing) | How to cut a release and publish binaries |
| [Files Reviewed](https://github.com/Drackrath/Aurelia/wiki/Files-Reviewed) | Manual review checklist for the latest code-review changes |
| [CONTRIBUTING.md](CONTRIBUTING.md) | How to contribute |
| [SECURITY.md](SECURITY.md) | Reporting a vulnerability |

---

## FAQ

Click a question to see its answer.

<details>
<summary><h3>Is there a Steam client that works without a GUI?</h3></summary>

Yes. That is exactly what Aurelia is. It is a pure CLI Steam client: no Electron, no CEF, no
embedded browser, no desktop session required. You can log in, install games, update them,
sync Cloud saves and launch titles from a terminal or a shell script.

</details>

<details>
<summary><h3>Can I install and play Steam games over SSH or on a headless server?</h3></summary>

Yes. Library management, downloads, updates, verification, Cloud sync and Workshop all work
headlessly over SSH. Launching a game still needs somewhere for it to render (a display,
a virtual X server, or a remote-play setup), but everything up to the launch does not.

</details>

<details>
<summary><h3>How is Aurelia different from SteamCMD?</h3></summary>

[SteamCMD](https://developer.valvesoftware.com/wiki/SteamCMD) is Valve's official CLI tool,
but it is content-only: it downloads and updates app and Workshop files and little else.
Aurelia is a full launcher and library manager. It lists and searches your library, launches
games natively or through Proton and Wine, syncs Steam Cloud saves, manages DLC and Workshop
subscriptions, reads achievements, and does friends & chat. SteamCMD is proprietary and ships
as a prebuilt binary. Aurelia is open source under GPL-3.0-or-later.

</details>

<details>
<summary><h3>Is Aurelia an OpenSteamClient alternative?</h3></summary>

It is its spiritual successor. OpenSteamClient is a C++ and Qt desktop GUI. Aurelia rebuilds
the same idea in Rust as a scriptable CLI, without the 32-bit legacy Steam binaries, at a
fraction of the memory footprint.

</details>

<details>
<summary><h3>Does it run Windows games on Linux?</h3></summary>

Yes, through Proton and Wine. Aurelia discovers installed runtimes, downloads new ones
(official Valve Proton, GE-Proton, and Proton-CachyOS with AVX2 or `x86_64_v3` selection),
pins a Proton version per game, and can route launches through
[umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) or native engines via
[luxtorpeda](https://codeberg.org/luxtorpeda/luxtorpeda).

</details>

<details>
<summary><h3>Does it launch games on macOS?</h3></summary>

Yes. Native Mac builds run directly, including games whose launch entry is an `.app` bundle.
Windows builds run through the [Steam-Wine](https://github.com/Drackrath/Aurelia/wiki/Steam-Wine)
client (`aurelia steam-wine install`), or standalone with `--steam-mode none` or
`--proton <wine build>`. The experimental aureliaworks stand-in works only with standalone
launches. Steam Cloud saves sync and running games are tracked
on macOS just as on Linux. Proton, umu-launcher and luxtorpeda are Linux-only.

</details>

<details>
<summary><h3>Do I need the official Steam client installed?</h3></summary>

No. Aurelia talks to Steam's real network protocols directly. For titles that insist on a
Steamworks or DRM handshake, it can either bridge to a host Steam client if you have one, or
install a Steam-Wine client inside its own Wine prefix
(`aurelia steam-wine install`).

</details>

<details>
<summary><h3>How much RAM does it use?</h3></summary>

About 20 MB idle (signed-in daemon on Linux), against roughly 400 to 800 MB for the official Steam desktop app.

</details>

<details>
<summary><h3>Which platforms are supported?</h3></summary>

Linux is the primary target (x86_64 and arm64). macOS (Apple Silicon and Intel) and Windows
are supported too, as full launchers: install, update and play. See [Install](#install).

</details>

<details>
<summary><h3>Can I use it to script my Steam library?</h3></summary>

Yes. Every command accepts `--json` for machine-readable output, including errors, so
Aurelia works as a backend for other launchers and for automation. `AURELIA_CONFIG_DIR`
relocates its state so an embedding driver can keep it isolated.

</details>

<details>
<summary><h3>Is it safe to use? Can I get VAC banned?</h3></summary>

Aurelia is unofficial and unaffiliated with Valve, it modifies Steam's files directly, and
third-party tools that interact with Steam carry a risk of action against your account.
Read the disclaimer at the top of this README before using it. Use at your own risk.

</details>

---

## Contributing

Contributions are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines. By
participating, you agree to abide by our [Code of Conduct](CODE_OF_CONDUCT.md).

Aurelia is spread over several repositories. Send a change to the one that holds the code:

| Repository | What lives there |
| --- | --- |
| [Drackrath/Aurelia](https://github.com/Drackrath/Aurelia) | The `aurelia` command and its library (this repository) |
| [Drackrath/aurelia-steam-vent](https://github.com/Drackrath/aurelia-steam-vent) ([Codeberg mirror](https://codeberg.org/Drackrath/aurelia-steam-vent)) | Steam network protocol client, with the `-core` and `-crypto` crates |
| [Drackrath/aurelia-steam-cdn](https://github.com/Drackrath/aurelia-steam-cdn) | Depot downloads |
| [Drackrath/aurelia-steam-vent-chat](https://codeberg.org/Drackrath/aurelia-steam-vent-chat) | Friend chat |
| [Drackrath/proto](https://codeberg.org/Drackrath/proto) | Steam protobuf messages (`aurelia-steam-vent-proto`) |
| [Drackrath/Aurelia-TUI](https://github.com/Drackrath/Aurelia-TUI) | Terminal UI for your Steam library, built on `aurelia` |

## Acknowledgments

Aurelia grew directly out of **[SteamFlow](https://github.com/weter11/SteamFlow)**, the
earlier project it is derived from and the foundation this work is built on. Our deepest
thanks to its author: SteamFlow did the hard groundwork that made Aurelia possible.

It stands, in turn, on **[steam-vent](https://codeberg.org/steam-vent/steam-vent)** and
**[steam-vent-chat](https://codeberg.org/steam-vent/chat)**, whose reverse-engineering and
protocol work let Aurelia speak Steam's real network protocols, and on a modified fork of
[`steam-cdn`](https://github.com/OccamyLab/steam-cdn) (plus the `zip` crate) for the content
pipeline.

<details>
<summary><h3>Credits</h3></summary>

- [SteamFlow](https://github.com/weter11/SteamFlow): the project Aurelia is derived from. Its groundwork is the base everything here is built on. Thank you!
- [steam-vent](https://codeberg.org/steam-vent/steam-vent): Steam network protocol implementation (forked & modified as [aurelia-steam-vent](https://github.com/Drackrath/aurelia-steam-vent))
- [steam-vent proto](https://codeberg.org/steam-vent/proto): Steam protobuf bindings (forked & regenerated as [aurelia-steam-vent-proto](https://codeberg.org/Drackrath/proto))
- [steam-vent-chat](https://codeberg.org/steam-vent/chat): Steam Chat protocol implementation (forked & modified as [aurelia-steam-vent-chat](https://codeberg.org/Drackrath/aurelia-steam-vent-chat))
- [steam-cdn](https://github.com/OccamyLab/steam-cdn): content-delivery and depot download engine (forked & modified as [aurelia-steam-cdn](https://github.com/Drackrath/aurelia-steam-cdn))
- [SteamKit2](https://github.com/SteamRE/SteamKit): Steam .NET research code
- [SteamHelper-rs](https://github.com/saskenuba/SteamHelper-rs): SteamKit Rust port

</details>

---

## Star History

<details>
<summary><b>Show the chart</b></summary>

<a href="https://www.star-history.com/?repos=Drackrath%2FAurelia&type=date&legend=top-left">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=Drackrath/Aurelia&type=date&theme=dark&legend=top-left&sealed_token=zXdjs_drcHTMkMNbox0hJui2MeqHrik6ffskwkRLfX2hsH8W9nwd9pZ-yEhuBwUuC1WC1pfLVnL7hPyZ5DLdGtDMCxSJh7Kddu-w0eZI-5wM64y56opayjFg_zN1x0rFeHGE6RJh4rG56LXWpv6beBZ42a7cIM0IlxfTeegy72K2xgtbewqQAccsI8b2" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=Drackrath/Aurelia&type=date&legend=top-left&sealed_token=zXdjs_drcHTMkMNbox0hJui2MeqHrik6ffskwkRLfX2hsH8W9nwd9pZ-yEhuBwUuC1WC1pfLVnL7hPyZ5DLdGtDMCxSJh7Kddu-w0eZI-5wM64y56opayjFg_zN1x0rFeHGE6RJh4rG56LXWpv6beBZ42a7cIM0IlxfTeegy72K2xgtbewqQAccsI8b2" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=Drackrath/Aurelia&type=date&legend=top-left&sealed_token=zXdjs_drcHTMkMNbox0hJui2MeqHrik6ffskwkRLfX2hsH8W9nwd9pZ-yEhuBwUuC1WC1pfLVnL7hPyZ5DLdGtDMCxSJh7Kddu-w0eZI-5wM64y56opayjFg_zN1x0rFeHGE6RJh4rG56LXWpv6beBZ42a7cIM0IlxfTeegy72K2xgtbewqQAccsI8b2" />
 </picture>
</a>

</details>

---

## Related projects

<details>
<summary><b>Show the list</b></summary>

- [SteamCMD](https://developer.valvesoftware.com/wiki/SteamCMD): Valve's official,
  content-only command-line tool
- [OpenSteamClient](https://github.com/OpenSteamClient/OpenSteamClient): open-source C++ and
  Qt Steam client. Aurelia is its Rust CLI successor
- [SteamFlow](https://github.com/weter11/SteamFlow): the project Aurelia is derived from
- [steam-vent](https://codeberg.org/steam-vent/steam-vent): the Steam network protocol
  implementation Aurelia is built on
- [Heroic Games Launcher](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher):
  GUI launcher that can drive Aurelia for its Steam integration
- [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher): optional launch plugin
  that runs Proton outside Steam
- [luxtorpeda](https://codeberg.org/luxtorpeda/luxtorpeda): optional launch plugin for
  native Linux engines

</details>

*Topics: steam client cli, headless steam, steam launcher linux, steam launcher macos,
steamcmd alternative,
open source steam client, terminal steam, install steam games from command line,
proton launcher cli, steam library manager, rust steam client.*

---

## License

Aurelia is released under the [GPL-3.0-or-later License](LICENSE).

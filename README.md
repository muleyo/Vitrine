<div align="center">

<img src="assets/vitrine.svg" width="112" alt="">

# Vitrine

**A fast, translucent player for your Spotify account.**
Written in Rust, for Linux and Windows.

[![Build](https://github.com/muleyo/Vitrine/actions/workflows/build.yml/badge.svg)](https://github.com/muleyo/Vitrine/actions/workflows/build.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-ff7350)](LICENSE)

[Install](#install) · [First start](#first-start) · [Build it yourself](#build-it-yourself) · [Good to know](#good-to-know)

<img src="docs/home.webp" width="860" alt="Vitrine's home page with the library on the left">

</div>

## What it does

- **Your whole library.** Playlists, liked songs, albums, artists and your mixes. Create, rename and sort out playlists right from the menu.
- **Search with filters.** Playlists, songs, artists, albums, podcasts, profiles and audiobooks, loading more as you scroll.
- **Lossless sound,** if your plan includes it, with crossfade and even volume.
- **An equalizer** with 22 presets, the one from Spotify's own app. It only touches Vitrine, not the rest of your system.
- **Picks up where you left off,** down to the second.
- **Spotify Connect.** Play on your speakers, or control Vitrine from your phone.
- **Feels at home.** Real window blur, tray icon, media keys, and your choice of colours.

There is no browser inside. It starts quickly and stays light.

<div align="center">
<img src="docs/settings.webp" width="640" alt="The settings with the equalizer">
</div>

## Install

Get the latest version from the [releases page](https://github.com/muleyo/Vitrine/releases).

| System | File | What to do |
| --- | --- | --- |
| Linux | `Vitrine-*.AppImage` | Make it executable and start it |
| Linux | `vitrine-*.tar.gz` | Unpack it and run `./install.sh` |
| Windows 10 and 11 | `Vitrine-*-setup.exe` | Run the installer |
| Windows 10 and 11 | `Vitrine-*-portable.exe` | Just start it |

The Windows version is new and hasn't seen much use yet. If something is off, please [open an issue](https://github.com/muleyo/Vitrine/issues).

Vitrine asks GitHub for new versions and tells you about them. On Windows it can install them itself, on Linux you update it the way you installed it. You can switch this off in the settings.

You need **Spotify Premium**.

## First start

<img src="docs/setup.webp" width="380" align="right" alt="The setup screen">

1. Sign in with your Spotify account in the browser.
2. The same tab goes on to Spotify's page for your free key. Press **Generate API Key**, then **Copy**.
3. Go back to Vitrine. It picks the key up and does the rest.

The key is for [Soloist](https://developer.spotify.com/documentation/soloist), Spotify's own player for the sound. Vitrine downloads it, connects it to your account and renews it before Spotify's 90 day limit runs out.

Keep the key to yourself, it belongs to your account.

<br clear="right">

## Window blur

The glass look needs a desktop that blurs what is behind a window. KDE Plasma and Windows do. Without it, Vitrine uses a solid background, so everything stays readable.

## Build it yourself

You need a recent stable [Rust](https://rustup.rs).

```sh
# Debian and Ubuntu
sudo apt install libpulse-dev libxkbcommon-x11-dev libwayland-dev libxcb1-dev libfontconfig-dev libssl-dev
# Arch
sudo pacman -S --needed libpulse libxkbcommon-x11 wayland libxcb fontconfig openssl

cargo build --release
```

## Where things are kept

| | Linux | Windows |
| --- | --- | --- |
| Settings | `~/.config/vitrine` | `%APPDATA%\vitrine` |
| Login and Soloist | `~/.local/share/vitrine` | `%LOCALAPPDATA%\vitrine` |

## Good to know

Vitrine is a hobby project. It is not made, supported or endorsed by Spotify, and Spotify is a trademark of Spotify AB.

It talks to Spotify the way Spotify's own apps do, not through the public developer interface. That can stop working at any time, and Spotify may not like it. You use Vitrine at your own risk.

## Thanks

To [librespot](https://github.com/librespot-org/librespot), which makes projects like this possible, and to [GPUI](https://www.gpui.rs), which draws the window.

## License

[MIT](LICENSE)

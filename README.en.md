<p align="center">
  <img src="./logo.svg" alt="GiliGili logo" width="128">
</p>

<h1 align="center">GiliGili</h1>

<p align="center"><a href="README.md">简体中文</a> · English</p>

GiliGili is a third-party Bilibili desktop client built with Rust and GPUI for macOS, Windows, and Linux.

[![GiliGili home screen, appearance settings with a custom wallpaper, standard playback, and theater mode](docs/screenshot/overview.webp)](docs/screenshot/overview.webp)

## Features

- **Multiple accounts** — Separate account settings for social activity, recommendations and search, watch history, and playback. Recommendations and search also support guest mode.
- **Recommendations** — Mobile, web, and desktop feeds with filters for title, category, duration, view count, and like ratio.
- **Desktop controls** — Multiple windows, picture-in-picture, custom keyboard shortcuts, and trackpad gestures. Returning to a list restores its filters and scroll position.
- **Video and live streaming** — Quality selection, on-screen comments (danmaku), and casting. On-demand videos also support subtitle import and export, navigation from AI summaries, and SponsorBlock.
- **Offline playback** — Batch and audio-only downloads, local search, browsing by collection, and separate updates for danmaku and subtitles.
- **Posts and messages** — Image and text posts with optional scheduling, threaded comments, direct messages, and interaction notifications.

See the [full feature list](docs/FEATURES.md) (in Chinese). Some features depend on the video and your account permissions.

## Installation

Download the package for your platform from [GitHub Releases](https://github.com/mengdehong/GiliGili/releases).

### macOS (Apple silicon)

Open `giligili-macos-arm64.dmg` and drag `GiliGili.app` into Applications.

Apple has not notarized the current build. If [macOS blocks the app](https://support.apple.com/en-us/102445) on first launch, run the following commands in Terminal only if you trust the download. The first command removes the quarantine attribute from the app bundle and its contents.

```sh
xattr -dr com.apple.quarantine "/Applications/GiliGili.app"
open "/Applications/GiliGili.app"
```

### Windows (x64)

Install GiliGili from the [Microsoft Store](https://apps.microsoft.com/detail/9nwjwfppwdzq).

Alternatively, download and run `giligili-windows-x64.exe`. The current installer is unsigned, so Edge and other browsers may block the download. If you trust the download, select **Keep** to continue.

### Linux (x86-64)

- Flatpak
```sh
flatpak install --user --from https://download.giligili.wenmou.top/flatpak/top.wenmou.giligili.flatpakref
```
- AppImage
```sh
chmod +x ./giligili-linux-x64.AppImage
./giligili-linux-x64.AppImage
```

### Arch Linux

Choose one of the following AUR packages. The examples use `paru`.

- Install the prebuilt [giligili-bin](https://aur.archlinux.org/packages/giligili-bin) package with `paru -S giligili-bin`.
- Build [giligili](https://aur.archlinux.org/packages/giligili) from source with `paru -S giligili`.

## Disclaimer and license

GiliGili is an unofficial Bilibili client developed as a personal project for learning, research, and testing. Please follow applicable laws and platform rules, including the [Bilibili User Agreement](https://www.bilibili.com/blackboard/account-useragreement.html).

All rights to videos, live streams, danmaku, and other content displayed in the client remain with their respective owners. GiliGili is available under the [MIT License](LICENSE).

## Acknowledgments

- [PiliPlus](https://github.com/bggRGjQaUbCoE/PiliPlus)
- [GPUI](https://gpui.rs/)
- [GPUI Kit](https://github.com/longbridge/gpui-kit)
- [libmpv](https://github.com/mpv-player/mpv)
- [Iconoir](https://github.com/iconoir-icons/iconoir)

<p align="center">
  <img src="./logo.svg" alt="GiliGili logo" width="128">
</p>

<h1 align="center">GiliGili</h1>

<p align="center">简体中文 · <a href="README.en.md">English</a></p>

GiliGili 是一个用 Rust 和 GPUI 构建的第三方哔哩哔哩桌面客户端，支持 macOS、Windows 和 Linux。

[![GiliGili 界面预览，包含首页、播放页、直播分区、追番索引和设置页](docs/screenshot/overview.webp)](docs/screenshot/overview.webp)

## 主要功能

- 浏览推荐、热门、分区和关注动态，搜索视频、番剧、直播间和 UP 主。
- 播放视频和直播，调整画质、倍速、弹幕和字幕，使用画中画或 DLNA 投屏。
- 用哔哩哔哩 App 扫码登录，保存多个账号，并分别为推荐、观看记录等用途选择账号。
- 管理收藏、稍后再看、观看记录和追番列表，下载视频后离线观看。

更多功能见[功能清单](docs/FEATURES.md)。

## 安装

安装包随版本发布，可在 [GitHub Releases](https://github.com/mengdehong/GiliGili/releases) 下载。

- macOS
  - 打开 `giligili-macos-arm64.dmg`，将 `GiliGili.app` 拖到「应用程序」。
  - 当前安装包未经 Apple 公证。如果首次打开时 [macOS 拦截了应用](https://support.apple.com/zh-cn/102445)，在终端运行以下命令。`xattr` 移除这个应用包及其内容的下载隔离属性。
  ```sh
  xattr -dr com.apple.quarantine "/Applications/GiliGili.app"
  open "/Applications/GiliGili.app"
  ```
- Windows（x64）
  - 下载并运行 `giligili-windows-x64.exe`。
  - 当前 Windows 安装包未签名，Edge 等浏览器可能拦截下载，如要使用请选择保留下载
- Linux（x86）
  ```sh
  chmod +x ./giligili-linux-x64.AppImage
  ./giligili-linux-x64.AppImage
  ```
- Arch Linux
  - 从 AUR 安装预编译版 [giligili-bin](https://aur.archlinux.org/packages/giligili-bin)，例如运行 `paru -S giligili-bin`。
  - 如需从源码构建，安装 [giligili](https://aur.archlinux.org/packages/giligili)，例如运行 `paru -S giligili`。

## 声明

GiliGili 是出于个人兴趣开发的第三方哔哩哔哩客户端，供学习、研究和测试使用。使用时请遵守适用法律和平台规则。[哔哩哔哩用户使用协议](https://www.bilibili.com/blackboard/account-useragreement.html)

客户端展示的视频、直播、弹幕等内容的相关权利归各自的权利人所有。软件按 [MIT 许可证](LICENSE) 提供。

## 致谢

- [PiliPlus](https://github.com/bggRGjQaUbCoE/PiliPlus)
- [GPUI](https://gpui.rs/)
- [GPUI Kit](https://github.com/longbridge/gpui-kit)
- [libmpv](https://github.com/mpv-player/mpv)
- [Iconoir](https://github.com/iconoir-icons/iconoir)

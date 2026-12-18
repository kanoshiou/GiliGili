<p align="center">
  <img src="./logo.svg" alt="GiliGili logo" width="128">
</p>

<h1 align="center">GiliGili</h1>

<p align="center">简体中文 · <a href="README.en.md">English</a></p>

GiliGili 是一个用 Rust 和 GPUI 构建的第三方哔哩哔哩桌面客户端，支持 macOS、Windows 和 Linux。

[![GiliGili 首页「入站必刷」、自定义外观、标准播放和影院模式](docs/screenshot/overview.webp)](docs/screenshot/overview.webp)

## 主要功能

- **多账号**　主账号、推荐与搜索、观看记录、视频取流可分别指定账号。推荐与搜索支持游客模式。
- **推荐与过滤**　支持 App、网页和桌面端推荐源，可按标题、分区、时长、播放量和点赞率过滤视频。
- **桌面操作**　支持多窗口、画中画、自定义快捷键和触控板手势。返回列表时恢复筛选条件和滚动位置。
- **视频与直播**　支持画质切换、弹幕和投屏。点播支持字幕导入导出、AI 摘要分段跳转和空降助手（SponsorBlock）。
- **离线播放**　支持批量下载、仅下载音频、按合集浏览和本地搜索，可单独更新弹幕和字幕。
- **动态与消息**　支持图文动态定时发布、查看评论上下文、收发私信和查看互动通知。

更多功能见[功能清单](docs/FEATURES.md)。部分功能取决于视频内容和账号权限。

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
  - 从 [Microsoft Store](https://apps.microsoft.com/detail/9nwjwfppwdzq) 安装 GiliGili。
  - 或下载并运行 `giligili-windows-x64.exe`。
  - GitHub Releases 提供的 Windows 安装包未签名，Edge 等浏览器可能拦截下载，如要使用请选择保留下载
- Linux（x86-64）
  - Flatpak
  ```sh
  flatpak install --user --from https://download.giligili.wenmou.top/flatpak/top.wenmou.giligili.flatpakref
  ```
  - AppImage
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

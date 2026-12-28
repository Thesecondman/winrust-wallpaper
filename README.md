# WinRust 必应精选壁纸轮播

适用于 Windows x64 的第三方 [WinRust 命令模组](https://github.com/HuhDept/WinRust/blob/v0.9.0/mods/README.md)。由 WinRust 启动独立的 Rust 托盘程序，默认每小时更换一次壁纸。已在 WinRust v0.9.0 上测试。本仓库独立发布，未经 WinRust 官方商店审核。

## 安装

1. 安装并运行 WinRust，确认 `rs-launcher` 已启用。
2. 打开 [Windows x64 构建记录](https://github.com/Thesecondman/winrust-wallpaper/actions/workflows/windows.yml)，登录 GitHub，在成功的运行页面下载 `winrust-wallpaper-windows-x64` 产物并完整解压。
3. 在解压目录打开 PowerShell，阅读安装脚本后，以当前用户运行以下命令。

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
```

首次安装会启动轮播并更换桌面壁纸。更新时保留现有图片、暂停状态和间隔，旧程序保存在安装目录下的 `BingRotation.previous.exe`。程序以当前用户的权限访问网络、写入图片缓存并调用 Windows 壁纸接口。

## 使用

- 左击山景托盘图标切换下一张。右击可暂停或恢复。暂停时仍可手动换图。
- 也可以按 `Alt + Space` 搜索「壁纸」，选择「下一张」「暂停轮播」或「恢复轮播」。
- 安装脚本在已有的 WinRust 托盘固定列表中追加图标。若本次登录仍在折叠区，可按住 Ctrl 左击图标固定。
- 重新运行安装命令并追加 `-IntervalSeconds 7200` 可改为每两小时轮播。有效范围为 15 至 86400 秒。

## 图源与缓存

程序在中国标准时间换日后的首次轮播时请求必应中国区图片列表。若新图尚未发布，至少等待 3 小时再查询。列表请求失败后至少等待 30 分钟再尝试。首次联网会额外请求一次历史列表，实际数量取决于必应返回的可用图片。

列表按发布日期去重，逐步保留最近 30 条记录。选中图片时才下载，优先 UHD，缺少 UHD 时尝试 1920×1080。独立进程负责下载和校验，缓存未变时跳过重复解码。网络不可用时优先使用已有的其他图片，无可用图片时保留当前桌面。仓库和构建包不包含必应图片。图片权利归相应权利人，使用时请遵守图源条款。

| 内容 | 位置 |
| --- | --- |
| WinRust 命令和启动项 | `%APPDATA%\WinRust\mods\bing-rotation.txt` |
| 轮播间隔 | `%APPDATA%\WinRust\mods\settings\bing-rotation.ini` |
| 程序、缓存、原壁纸路径和日志 | `%LOCALAPPDATA%\WinRust\bing-rotation` |

## 卸载

在安装包目录运行以下命令。如果当前桌面仍使用模组图片，卸载程序会尝试恢复最初记录的壁纸。恢复失败时会保留文件，详情见安装目录的 `rotation.log`。

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Uninstall
```

## 从源码构建

使用 Windows x64、稳定版 Rust 和相应的链接工具。在源码目录执行以下命令。直接运行源码目录下的安装脚本也会先通过 Cargo 构建。

```powershell
cargo test --locked --release
cargo build --locked --release
```

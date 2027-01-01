# Termc

[![CI](https://github.com/nqcpn/termc/actions/workflows/ci.yml/badge.svg)](https://github.com/nqcpn/termc/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

一个使用 Rust 和 [CPUI](https://crates.io/crates/cpui) 构建的轻量级原生终端模拟器，设计灵感来自 Tabby。

## 特性

- **原生轻量界面**：无边框多标签页标题栏、深色主题与高帧率终端渲染（基于 `alacritty_terminal`）
- **本地终端**：基于 `portable-pty`（Windows ConPTY），自动检测本机可用 Shell（含基于 Windows 注册表的 WSL 发行版发现）
- **SSH 客户端**：基于 `russh` 的异步 SSH 会话，支持 `known_hosts` 主机密钥校验与系统凭据库（`keyring`）
- **`~/.ssh/config` 导入**：支持 `Include`、`Match`、UTF-8 BOM、通配符默认配置继承及精确去重
- **Tabby 风格设置面板**：按 `Ctrl+,` 打开统一设置视图，集成 SSH Profiles 管理（`Ctrl+Shift+P`），支持字体大小、光标闪烁、滚动缓冲区、默认 Shell 实时调整以及可选的启动时恢复上次窗口与标签会话
- **Edge 风格水平 / 垂直标签页与分组**：支持 `Ctrl+Shift+,` 一键切换水平 / 垂直标签栏、40px/200px 可折叠垂直侧边栏，以及 Tab Groups（24×24 折叠态首字母徽标、折叠态当前激活高亮环、拖入 / 拖出分组）
- **跨窗口标签页拖放**：Chrome 风格跨窗口标签页撕离成独立窗口、Win32 悬停自动置顶目标窗口与跨窗口拖放合并
- **终端 VT 鼠标事件上报**：支持 SGR 1006 / X10 / 拖拽 / 滚轮事件上报，并支持按住 `Shift` 绕过应用上报以进行本地文本选择与复制粘贴
- **内置 SFTP 侧边栏**：按标签页独立开关的 SFTP 文件浏览器（`Ctrl+Shift+E`，基于 `russh-sftp`），支持双向拖放上传与下载
- **状态栏与通知中心**：左下角精简连接状态指示，搭配 VS Code 风格通知中心与实时 Toast 提示
- **多语言国际化**：内置英文 / 简体中文界面（基于 `rust-i18n`），支持自动跟随系统语言与设置中即时切换

## 快捷键

| 快捷键 | 功能 |
| --- | --- |
| `Ctrl+,` | 打开或关闭设置面板 |
| `Ctrl+Shift+P` | 打开设置中的 SSH Profiles 管理页面 |
| `Ctrl+Shift+T` | 新建默认 Shell 标签页 |
| `Ctrl+Shift+W` | 关闭当前标签页 |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | 切换到下一个 / 上一个标签页 |
| `Ctrl+1` .. `Ctrl+9` | 跳转到指定标签页（`Ctrl+9` 跳转到最后一个） |
| `Ctrl+Shift+,` | 切换垂直 / 水平标签页布局 |
| `Ctrl+Shift+E` | 切换当前标签页的 SFTP 侧边栏（仅 SSH 会话） |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | 放大 / 缩小 / 重置终端字体大小 |
| `Shift+Click / Drag` | 绕过终端 VT 鼠标上报，进行本地文本选择 |
| `Shift+PageUp / PageDown`、`Shift+Home / End` | 按页或跳转到滚动缓冲区顶部 / 底部 |

## 安装与构建

### 下载预编译版本

前往 [Releases](https://github.com/nqcpn/termc/releases) 下载对应版本：

- **Windows 安装包（`.msi`）**：推荐下载 `termc-<tag>-x86_64-pc-windows-msvc.msi`。安装向导会在主流程中直接提供安装作用域选择：默认免 UAC 每用户安装（`%LocalAppData%\Apps\Termc`），也可直接切换为“为所有用户安装”（`C:\Program Files\Termc`）；随后在同一页设置安装目录，并通过复选框选择 **Add Termc to PATH** 与 **Create Desktop shortcut**（默认勾选，卸载时自动清理），同时自动创建开始菜单快捷方式。静默安装也支持传入 `INSTALL_ADD_TO_PATH=0` 或 `INSTALL_DESKTOP_SHORTCUT=0` 禁用对应选项；若需切换安装作用域，请先卸载旧作用域下的版本。
- **便携版压缩包（`.zip`）**：下载 `termc-<tag>-x86_64-pc-windows-msvc.zip`，解压后直接运行 `termc.exe`。

### 本地构建 MSI 安装包

在已安装 `.NET 8 SDK` 与锁定版本 WiX v5 工具链的环境中，可直接运行一键脚本生成 `.msi`：

```powershell
dotnet tool install --global wix --version 5.0.2
wix extension add -g WixToolset.UI.wixext/5.0.2
.\scripts\build-msi.ps1
```

若已编译好 `target\release\termc.exe`，可附加 `-SkipCargoBuild` 跳过 Cargo 编译；也可通过 `-Tag` 与 `-OutputDir` 指定发布标签和输出目录。

### 从源码编译

环境要求：

- Rust（Edition 2024，建议使用最新 Stable 工具链）
- Windows（当前主要面向 Windows 桌面端）

```bash
git clone https://github.com/nqcpn/termc.git
cd termc
cargo run --release
```

## 参与贡献

欢迎提交 Issue 和 Pull Request！请先阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。

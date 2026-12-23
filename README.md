# Termc

[![CI](https://github.com/nqcpn/termc/actions/workflows/ci.yml/badge.svg)](https://github.com/nqcpn/termc/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

一个使用 Rust 和 [CPUI](https://crates.io/crates/cpui) 构建的轻量级原生终端模拟器，设计灵感来自 Tabby。

## 特性

- **原生轻量界面**：无边框多标签页标题栏、深色主题、状态栏与高帧率终端渲染（基于 `alacritty_terminal`）
- **本地终端**：基于 `portable-pty`（Windows ConPTY），自动检测本机可用 Shell
- **SSH 客户端**：基于 `russh` 的异步 SSH 会话，支持 `~/.ssh/config` 导入、`known_hosts` 校验与系统凭据库（`keyring`）
- **内置 SFTP 侧边栏**：SSH 会话下可一键展开 SFTP 文件浏览器（基于 `russh-sftp`）
- **配置管理**：内置 SSH Profile 管理面板，支持快速连接与凭据管理

## 快捷键

| 快捷键 | 功能 |
| --- | --- |
| `Ctrl+Shift+T` | 新建默认 Shell 标签页 |
| `Ctrl+Shift+W` | 关闭当前标签页 |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | 切换到下一个 / 上一个标签页 |
| `Ctrl+1` .. `Ctrl+9` | 跳转到指定标签页（`Ctrl+9` 跳转到最后一个） |
| `Ctrl+Shift+P` | 打开 SSH Profiles 管理面板 |
| `Ctrl+Shift+E` | 切换 SFTP 侧边栏（仅 SSH 会话） |

## 安装与构建

### 下载预编译版本

前往 [Releases](https://github.com/nqcpn/termc/releases) 下载对应平台的压缩包，解压后直接运行 `termc.exe`。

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

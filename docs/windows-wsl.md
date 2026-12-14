# Windows＋WSL

此模式在 **WSL 终端内运行纯 Rust 的 `dshm`**（Web + TUI 组合前端），Windows 侧承载终端窗口与可选的 WebView2 窗口壳。不再需要 Tauri 桌面外壳或 Python；项目也提供 [Linux 原生路径](../README.md)，无需 WSL。

## 环境

- Windows 10/11 x64、WSL2 与已配置的发行版（推荐 Windows Terminal）。
- WSL 内：Rust stable（构建 `dshm`）、Node.js 与 npm（安装内核 / dsh-tui）、pnpm（安装插件）；`dsh-tui` 前端另需其自身运行环境。
- 浏览器打开路径（默认）：WSL 内安装 `wslview`（`wslu` 包）体验最佳；缺失时自动回退 `/mnt/c/Windows/System32/rundll32.exe url.dll,FileProtocolHandler <url>`，用 Windows 默认浏览器打开。
- 可选 WebView2 窗口：Microsoft Edge WebView2 Runtime + Windows 侧 Rust stable MSVC 与 Visual Studio 2022 C++ Build Tools（含 Windows SDK），仅构建 `dsh-webview.exe` 时需要。
- 普通或安全模式需要已安装的 `dsh`；缺少内核时可以先打开管理器安装。
- Windows 可经 localhost 访问 WSL 后端。

## 配置与启动

参照 [配置说明](../README.md#配置) 设置 WSL 用户和后端连接方式。管理界面启动时无需运行内核；普通启动时才连接或启动后端。使用 NVM 时需配置默认 Node 版本，管理操作会按需加载该环境。

将仓库放在 Windows 本地盘，例如 `C:\Projects\deepseek-harness-manager`。当前不支持 UNC 路径。

```powershell
Copy-Item backend.wsl.example.json backend.json
notepad backend.json
```

填写实际的发行版、用户和 home：

```json
{
  "distribution": "Ubuntu-24.04",
  "user": "alice",
  "home": "/home/alice",
  "port": 3080,
  "safe_port": 3081
}
```

可追加与原生 Linux 相同的 `log_glob`、`journal_unit`、`launcher`、`dsh_home`、`management_home`、`core_executable`、`tui_executable`、`webview_exe`、`web_open_mode` 字段，路径均在 WSL 内（`webview_exe` 可写 Windows 路径，自动转换为 `/mnt/<盘符>/...`）。`web_open_mode` 取值 `browser`（默认）| `webview` | `auto`，优先级为 CLI `--open-mode` > `web_open_mode` > 默认 `browser`。

在 PowerShell 中执行（脚本把参数转发进 WSL 的 `Start-DSHM.sh`）：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\Start-DSH.ps1            # 管理界面
powershell -NoProfile -ExecutionPolicy Bypass -File .\Start-DSH.ps1 -Normal    # 普通模式 WebUI（浏览器）
powershell -NoProfile -ExecutionPolicy Bypass -File .\Start-DSH.ps1 -Safe      # 安全模式 WebUI
powershell -NoProfile -ExecutionPolicy Bypass -File .\Start-DSH.ps1 -Tui       # 前台交接 dsh-tui
powershell -NoProfile -ExecutionPolicy Bypass -File .\Start-DSH.ps1 -SafeTui   # dsh-tui 安全模式
powershell -NoProfile -ExecutionPolicy Bypass -File .\Start-DSH.ps1 -OpenMode webview
powershell -NoProfile -ExecutionPolicy Bypass -File .\Start-DSH.ps1 -Safe -OpenMode webview
powershell -NoProfile -ExecutionPolicy Bypass -File .\Start-DSH.ps1 -BuildOnly
powershell -NoProfile -ExecutionPolicy Bypass -File .\Start-DSH.ps1 -BuildOnly -ForceBuild
powershell -NoProfile -ExecutionPolicy Bypass -File .\Start-DSH.ps1 -BuildWebView
```

也可以直接在 WSL 终端里 `./Start-DSHM.sh` 或 `dshm`。启动器只检查源码与二进制新旧，必要时执行 `cargo build -p dsh-manager --release --locked`；内核版本变化或缺失不会阻止管理界面打开。构建失败不会启动旧程序。

注意：`-OpenMode` 是修饰选项而非互斥启动模式，`Start-DSH.ps1` 会把它与启动模式组合转发（例如 `-Safe -OpenMode webview`），与 WSL 内 `dshm --safe --open-mode webview` 等价。

## Web 前端在 Windows 侧的呈现

- **browser（默认）**：`wslview` 或 `rundll32.exe url.dll,FileProtocolHandler` 调用 Windows 默认浏览器；安全模式 URL 自动改写为 `localhost` 以隔离 Cookie。认证 URL 以参数数组原样传递，不拼接 shell 字符串、也无需引号转义。
- **webview / auto**：在 Windows 侧构建可选窗口壳：

  ```cmd
  build-webview.cmd
  ```

  产物 `target-win\release\dsh-webview.exe`（与 WSL 内 `target/` 完全隔离）。WSL2 下 `dshm` 自动优先查找仓库内该路径；Cookie 存储落在 Windows 本地 `%LOCALAPPDATA%\io.github.dshwsl.shell\`，普通 / 安全模式各自独立目录。自定义路径：`backend.json` 的 `webview_exe`、`DSH_WEBVIEW_EXE` 或 `--webview-exe`。

  纯 Linux / WSLg 兜底：`cargo build -p dsh-webview --release --locked`（WebKitGTK）。不构建窗口壳时浏览器路径功能完整。

## TUI 前台交接

`-Tui` / `-SafeTui`（或页签 1 的 `t` / `u`）会把 WSL 终端完整交接给 `dsh-tui`：关闭鼠标上报、离开 alternate screen、关闭 raw mode 后以继承 stdio 前台运行；退出后自动恢复管理界面并反馈退出码。在 Windows Terminal / Herdr 等现代终端中均可用；安全模式使用隔离 `DSH_HOME`。

## 验证状态

初版 Tauri 外壳曾在 Windows＋Ubuntu-24.04、Harness 0.1.5-rc.2 上验证构建与 WebUI 流程（历史快照见 `docs/examples.md`）。当前纯 Rust `dshm`、安全模式、版本管理与 dsh-tui 管理在 Linux 上验证；Windows＋WSL 路径尚未实机复测。

```sh
cargo test --workspace --locked
cargo build -p dsh-manager --release --locked
```

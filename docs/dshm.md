# dshm（`dsh-manager`）终端管理界面与轻量 WebView 外壳

> 现阶段与原有 Tauri + Python + JS 管理器共存于同一仓库，共用相同的 `backend.json`、本地状态目录与数据格式。

## 架构概览

- `crates/dsh-core`：纯 Rust 进程内维护引擎（内核安装/校验/探活/切换/卸载、插件管理、进程安全停止、npm 兼容 `semver` 范围检查、普通后端日志发现与 HTTP Cookie 认证），无需 Python 3。
- `crates/dsh-manager`（二进制名 `dshm`）：运行在 WSL / Linux 终端内的原生 Rust TUI（`ratatui` + `crossterm`），直接在进程内调用 `dsh-core`。
- `crates/dsh-webview`：极薄的纯 `tao + wry` 原生窗口壳（无 Tauri IPC、无维护代码），仅负责普通模式与安全模式 WebUI 窗口展示、端口导航锁和独立 Cookie 目录隔离；通过 stdin 单行 JSON 控制，不将认证 token 放入命令行参数。

## 在 WSL / Linux 启动 `dshm`

```sh
./Start-DSHM.sh            # 打开 TUI 管理界面（默认）
./Start-DSHM.sh --normal   # 启动后自动连接普通后端 WebUI
./Start-DSHM.sh --safe     # 启动后自动拉起安全模式 WebUI
./Start-DSHM.sh --build-only
./Start-DSHM.sh --force-build
```

若已注册 `~/.local/bin/dshm` 软链接，可在任意目录直接运行 `dshm`、`dshm --normal` 或 `dshm --safe`。`Start-DSHM.sh` 为纯 Bash 脚本，首次运行或 `crates/` 源码更新时会自动执行 `cargo build -p dsh-manager --release --locked`。

## 鼠标交互与 Herdr 兼容性

`dshm` 仅启用基础 SGR 点击与滚轮上报（`?1000h` + `?1006h`），不开启拖拽追踪（`?1002h`）或悬停洪泛（`?1003h`），并主动忽略右键点击、拖拽与 `Ctrl`/`Alt` 修饰点击：

- **左键点击**：可直接点击顶部页签、刷新/退出按钮、启动页操作按钮、本机版本行与切换/卸载按钮、已发布版本列表行、兼容详情 `▶/▼` 折叠项、环境切换、插件启停/移除/切换版本按钮、确认/取消按钮，以及输入字段。
- **悬停滚轮**：鼠标悬停在任意列表、兼容详情或操作日志区域时，滚轮直接滚动该区域，无需先按 `Tab` 切焦点。
- **保留给 Herdr / 宿主终端**：右键菜单、拖拽划词复制和 `Ctrl+Click` 链接均留给 `herdr` 或外层终端原生处理。

## 构建 WebView 窗口外壳

### Windows WebView2（推荐在 Windows + WSL2 中使用）

在 Windows 终端于仓库根目录运行（需安装 Rust MSVC 与 Visual Studio Build Tools）：

```cmd
build-webview.cmd
```

产物输出到 `target-win\release\dsh-webview.exe`（与 WSL 内的 `target/` 目录完全隔离）。在 WSL2 下运行 `dshm` 时会自动优先查找仓库内的 `target-win/release/dsh-webview.exe`，并确保 Cookie 存储落在 Windows 本地的 `%LOCALAPPDATA%\io.github.dshwsl.shell\`。

如需自定义窗口程序路径，可在 `backend.json` 中设置可选字段 `webview_exe`（或通过环境变量 `DSH_WEBVIEW_EXE` / 命令行参数 `--webview-exe` 指定）。

### Linux / WSLg WebKitGTK（兜底或纯 Linux 环境）

```sh
cargo build -p dsh-webview --release --locked
```

产物位于 `target/release/dsh-webview`。若未提供 `.exe` 或运行在纯 Linux 下，会自动使用该本地二进制。

## 常用快捷键

- `1` / `2` / `3` / `4` 或左键点击顶部页签：切换「启动与恢复」「内核版本」「插件管理」「操作日志」
- `R` / `F5`：手动刷新状态并重置兼容声明缓存；`q` / `Ctrl+C`：退出 `dshm`（已打开的 WebUI 窗口保持运行）
- **启动与恢复**：`o` 打开普通模式、`x` 停止普通后端、`s` 打开安全模式、`k` 停止安全模式、`g` 跳转内核管理
- **内核版本**：`Tab` 在本机版本 / 已发布版本 / 兼容详情间切换焦点；`↑`/`↓` 选择；`Enter` 切换本机内核或查看选中版本；`d` 弹出卸载确认（`y` 确认、`n`/`Esc` 取消）；`e` 输入精确版本、`f` 获取 npm 版本列表、`v` 查看兼容声明、`i` 安装并切换
- **插件管理**：`p` 切换 profile；`Tab` 切换焦点；`c` / `Enter` 查看或切换选中插件版本；`t` 启用/停用；`r` 移除确认；`Space` 展开/折叠依赖详情；`n` 编辑包名、`e` 编辑版本、`f` 获取版本、`v` 查声明、`i` 安装
- **操作日志**：`↑`/`↓`/`j`/`k`、`PgUp`/`PgDn`、`g`/`G` 滚动日志

## 验证命令

```sh
cargo test --workspace --locked
cargo build -p dsh-manager --release --locked
cargo build -p dsh-webview --release --locked
./Start-DSHM.sh --build-only
./target/release/dshm --help
```

# dshm（`dsh-manager`）终端管理界面与 Web + TUI 组合前端

> 项目定位为**纯 Rust** 的 `dshm` + Web/TUI 组合前端：不再需要 Tauri 桌面外壳或 Python 维护脚本。`dsh-webview` 窗口壳为**可选**组件，默认浏览器路径开箱即用。

## 架构概览

- `crates/dsh-core`：纯 Rust 进程内维护引擎——内核安装/校验/探活/切换/卸载、插件管理、dsh-tui 生命周期（托管安装、启动器切换、对齐、诊断、卸载守卫）、共享配置无损合并、进程安全停止、npm 兼容 semver 范围检查、普通后端日志发现与 HTTP Cookie 认证。
- `crates/dsh-manager`（二进制名 `dshm`）：运行在 WSL / Linux / macOS 终端内的原生 Rust TUI（`ratatui + crossterm`），进程内调用 `dsh-core`；负责 Web 打开策略（browser / webview / auto）与 TUI 前台交接（TTY Handoff）。
- `crates/dsh-webview`（可选）：极薄 `tao + wry` 原生窗口壳，无 Tauri IPC、无维护代码；stdin 单行 JSON 控制，token 不进命令行参数，端口导航锁，普通 / 安全模式独立 Cookie 目录。

## 启动

```sh
./Start-DSHM.sh                 # 打开管理界面（默认 --manage）
./Start-DSHM.sh --normal        # 连接普通模式 WebUI（--web 等价）
./Start-DSHM.sh --safe          # 启动安全模式 WebUI
./Start-DSHM.sh --tui           # 前台交接启动 dsh-tui
./Start-DSHM.sh --safe-tui      # 前台交接启动 dsh-tui 安全模式
./Start-DSHM.sh --open-mode webview   # 指定 Web 打开策略
./Start-DSHM.sh --build-only    # 只构建
./Start-DSHM.sh --force-build   # 强制重建
./Start-DSHM.sh --build-webview # 同时构建可选窗口壳
```

`Start-DSH.sh` 等价转发到 `Start-DSHM.sh`。脚本在源码 / 构建配置变化时自动执行 `cargo build -p dsh-manager --release --locked`。若已注册 `~/.local/bin/dshm` 软链接，可在任意目录直接运行。

`--open-mode` 与 `--lang` 均与启动模式正交，可组合使用（如 `./Start-DSHM.sh --safe --open-mode webview --lang en` 或 `dshm --safe --open-mode webview --lang zh-TW`）。其他参数：`--config <路径>`、`--webview-exe <路径>`、`-h/--help`、`-V/--version`。语言优先级：`--lang` > `DSHM_LANG` > `backend.json` `lang` > 系统环境变量（`LC_ALL`/`LC_MESSAGES`/`LANGUAGE`/`LANG`）。

## Web 前端打开策略

| 模式 | 行为 |
| --- | --- |
| `browser`（默认） | 参数数组直调：Linux `xdg-open`；WSL 优先 `wslview`，缺失时 `/mnt/c/Windows/System32/rundll32.exe url.dll,FileProtocolHandler <url>`；macOS `open`；Windows `rundll32.exe url.dll,FileProtocolHandler`。绝不拼接 shell 字符串 |
| `webview` | 复用 `dsh-webview` stdin JSON 协议打开原生窗口；未找到窗口程序时报错并提示构建 |
| `auto` | 存在 `dsh-webview` 则用窗口，否则回退浏览器 |

- 打开前 URL 经校验：仅 `http`、仅 `127.0.0.1` / `localhost`、端口匹配、路径 `/`、必须携带 token。
- **安全模式 browser 打开自动把 `127.0.0.1` 改写为 `localhost`**：浏览器按主机名隔离 Cookie，与日常环境分离。
- 状态栏 / 日志中的 URL 一律 `token=[REDACTED]` 脱敏。
- 页签 1 `[m]` 循环切换：browser → webview → auto。
- 浏览器标签页不会随后端停止自动关闭；WebView 窗口会随停止 / 内核切换等副作用关闭。

## TUI 前台交接（TTY Handoff）

`dsh-core` 的 `PrepareTuiLaunch { safe }` 返回 `Response::TuiLaunch(TuiLaunchPlan)`，运行循环随即：

1. 完整恢复终端：关闭鼠标上报（`?1006l ?1000l`）→ 离开 alternate screen → 关闭 raw mode；
2. 以继承 stdio 前台运行 `dsh-tui`（安全模式在 `safe-runs/tui-session-*` 隔离 `DSH_HOME` 中链接已装 bundle，冷启动离线、无用户补丁与第三方插件）；
3. 子进程退出后重新进入 dshm 终端状态，`terminal.clear()` + 一次静默刷新；
4. 状态栏反馈退出码（信号终止如实说明），交接失败显示原因。

panic hook 与 Drop / Resume 守卫保证失败路径也恢复终端。维护用环境变量（`CI=1`、`npm_config_yes`）在交接前移除，避免 TUI 进入非交互模式。

## 鼠标交互与 Herdr 兼容性

仅启用基础 SGR 点击与滚轮上报（`?1000h + ?1006h`），不开启拖拽追踪（`?1002h`）或悬停洪泛（`?1003h`），忽略右键、拖拽与 `Ctrl`/`Alt` 修饰点击：

- **左键点击**：页签、刷新 / 退出、双前端卡片按钮、打开方式切换、本机内核 / dsh-tui 托管版本行、切换 / 卸载 / 对齐 / 诊断按钮、npm 版本行、兼容详情 `▶/▼`、共享配置按钮与差异展开、插件启停 / 移除 / 同步、输入字段、模态确认 / 取消。
- **悬停滚轮**：悬停任意列表、兼容声明、诊断报告或日志区域直接滚动，无需先切焦点。
- **模态遮罩**：确认模态打开时，背景点击与滚轮一律忽略。
- **保留给 Herdr / 宿主终端**：右键菜单、拖拽划词、`Ctrl+Click` 链接。

## 五页签与键位

通用：`1`–`5` 或点击页签切换；`L` 或点击 `[L 简/繁/EN]` 实时切换界面语言（简体中文 / 繁體中文 / English）；`R` / `F5` 刷新（内核 + dsh-tui + 共享配置）；`q` / `Ctrl+C` 退出（已打开的 WebUI / 浏览器保持运行）。窄终端（<100 列）页签自动使用紧凑名。

### 1 启动与前端

概览同时展示：内核版本、Web 后端状态（普通 / 安全）、dsh-tui 版本 + 对齐 / 兼容徽标、共享配置状态（已整合 / 未整合 / 检测到漂移）。

- Web 卡片：`o` 普通 Web、`x` 停后端、`s` 安全 Web、`k` 停安全、`m` 切换打开方式。
- TUI 卡片：`t` 启动 dsh-tui、`u` TUI 安全模式、`D` 运行诊断、`j` 跳转 dsh-tui 管理。
- `g` 进入内核版本管理。

### 2 内核版本

`Tab` 切焦点（本机版本 / 已发布版本 / 兼容声明）；`↑↓` 选择；`Enter` 切换本机内核或查看选中版本；`d` 卸载确认（`y` 确认、`n`/`Esc` 取消）；`e` 精确版本、`f` 获取 npm 版本、`v` 查声明、`i` 安装并切换。

兼容声明区**置顶高亮 `tui_compat`**：dsh-tui 与候选内核是否声明匹配（★ 行），随后逐 profile 列出已装插件的 peer 检查，`Space`/点击展开详情。

### 3 dsh-tui

- 状态栏：Profile 版本、全局启动器（dsh-tui / dst）版本、对齐状态、当前内核兼容徽标。
- `a` 对齐到 Profile（启动器安装到 profile 版本）；`A` 对齐到启动器（profile 跟随启动器）；`D` 运行诊断（DoctorReport 结果区：node/dsh/pnpm、对齐、兼容、密钥是否配置——只报状态不读值）。
- 本机托管版本：`Tab` 切焦点，`↑↓` 选择，`Enter` 切换（profile + 启动器同步），`d` 卸载确认（与内核同等安全流：列出删除目录、当前版本拒卸、保留用户数据）。
- npm 发布版本（固定 `@deepseek-harness-tui/dsh-tui`）：`e` 精确版本、`f` 获取列表、`v` 查看与当前内核的 peer 声明、`i` 一键安装（同步更新启动器 + profile）。
- 报告区 `Enter` 在诊断报告 / 兼容声明间切换；滚轮直接滚动。

### 4 插件与配置

顶部共享配置面板：`Space`（焦点在面板时）或点击 `▶/▼` 展开差异；`W` 整合（Web 优先）、`T` 整合（TUI 优先）、`M` 合并漂移项、`U` 拆回独立配置——均弹出二次确认模态，注明“已自动备份，且 dshm 内置安全模式使用隔离 DSH_HOME 不受影响”。

插件区：`p` 切 profile；`Tab` 切焦点（共享面板 / 已装 / 发布版本 / 兼容）；`c`/`Enter` 查看或切换版本；`t` 启停；`r` 移除确认；`Space` 展开 peer 详情；`n` 包名、`e` 版本、`f` 获取、`v` 声明、`i` 安装；**`S` 把选中第三方插件同步到另一前端 profile（web ↔ dsh-tui）**。

`@deepseek-harness-tui/dsh-tui` 显示 `[受保护]`：移除 / 停用 / 同步被禁用并提示前往页签 3。

### 5 操作日志

`↑↓`/`j`/`k`/滚轮滚动，`PgUp/PgDn` 翻页，`g`/`G` 顶部 / 尾部。日志有界且 token 脱敏。

## 共享配置机制

- 共享正本：`$DSH_HOME/cordis.patch.yml`；整合后两侧 profile 补丁置为占位空数组（`[]` + 注释）。
- 状态：已整合（Unified）/ 检测到漂移（UnifiedWithDrift）/ 未整合（Separate）/ 空配置（Empty）；差异摘要只暴露 id / name / 计数，不展示配置值或密钥。
- 合并为行级无损文本块处理：保留原始字节、注释与 `!!js` 表达式；缺 id / 重复 id 拒绝合并；整合前自动停止普通后端。
- 备份：每次整合 / 拆回在原文件旁生成 `.bak-<时间戳>`（0600 私有权限）。
- 拆回：共享内容回写 web 与 dsh-tui，移除共享正本（先备份）。
- dshm 内置安全模式使用隔离 `DSH_HOME`，不读取这些补丁，不受影响。

## 构建可选的 dsh-webview 窗口外壳

### Windows WebView2（推荐 Windows + WSL2）

在 Windows 终端于仓库根目录运行（需 Rust MSVC 与 Visual Studio Build Tools）：

```cmd
build-webview.cmd
```

产物 `target-win\release\dsh-webview.exe`（与 WSL 内 `target/` 隔离）。WSL2 下 `dshm` 自动优先查找该路径，Cookie 存储落在 Windows 本地 `%LOCALAPPDATA%\io.github.dshwsl.shell\`。自定义路径：`backend.json` 的 `webview_exe`、环境变量 `DSH_WEBVIEW_EXE` 或 `--webview-exe`。

### Linux / WSLg WebKitGTK（兜底或纯 Linux）

```sh
cargo build -p dsh-webview --release --locked
```

产物 `target/release/dsh-webview`。未提供 `.exe` 或纯 Linux 环境时自动使用本地二进制。不构建窗口壳时，`browser` / `auto` 模式回退系统浏览器，功能完整。

## 验证命令

```sh
cargo test --workspace --locked
cargo build -p dsh-manager --release --locked
cargo build -p dsh-webview --release --locked
./Start-DSHM.sh --build-only
./target/release/dshm --help
```

`crates/dsh-manager/tests/tui_tests.rs` 覆盖五页签 80x24 / 140x42 渲染、dsh-tui 查询 / 对齐 / 诊断 / 卸载确认、共享配置整合 / 漂移合并 / 拆回与模态遮罩、浏览器安全模式 localhost 改写与 token 脱敏、TTY 交接顺序、鼠标点击与滚轮回归。

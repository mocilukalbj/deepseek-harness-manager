# DeepSeek Harness Manager（dshm）

**简体中文** | [繁體中文](README.zh-TW.md) | [English](README.en.md)

DeepSeek Harness 的**纯 Rust** 终端管理器与 **Web + TUI 组合前端**启动器。一条 `dshm` 命令即可：

- 管理内核版本（安装 / 切换 / 卸载）、插件与共享配置；
- 打开 **Web 前端**：系统浏览器（默认，无需任何窗口程序）或可选的 `dsh-webview` 原生窗口；
- 启动 **TUI 前端**：把终端完整交接给 `dsh-tui` 前台运行，退出后自动返回管理界面；
- 在内核缺失或损坏时照常打开，作为恢复入口。

![DeepSeek Harness Manager（简体中文界面）](docs/screenshots/dshm-zh-CN.svg)

<details>
<summary>预览其他语言界面（繁體中文 / English）</summary>

#### 繁體中文（`--lang zh-TW`）

![DeepSeek Harness Manager（繁體中文介面）](docs/screenshots/dshm-zh-TW.svg)

#### English（`--lang en`）

![DeepSeek Harness Manager (English UI)](docs/screenshots/dshm-en.svg)

</details>

管理逻辑全部在进程内由 Rust 完成（`dsh-core`），**不依赖 Tauri、Python 或 Harness 的 HTTP 管理 API**。构建需要 Rust stable；安装内核需要 Node.js 与 npm，安装插件需要 pnpm；`dsh-tui` 前端另需其自身运行环境（见 [dsh-tui 管理](#dsh-tui-管理)）。

> 历史说明：仓库早期包含 Tauri 桌面外壳与 Python 维护脚本，现已移除。当前界面以 `dshm` 终端五页签为准；操作示例见 [docs/examples.md](docs/examples.md)。

## 仓库结构

```
crates/dsh-core      进程内维护引擎（内核 / 插件 / dsh-tui / 共享配置）
crates/dsh-manager   终端管理界面，二进制名 dshm（ratatui + crossterm）
crates/dsh-webview   可选的 tao + wry 窗口壳，默认浏览器路径不需要
Start-DSHM.sh        Linux / WSL / macOS 启动器
Start-DSH.sh         转发到 Start-DSHM.sh
Start-DSH.ps1        Windows + WSL 启动器
backend.example.json / backend.wsl.example.json
docs/                终端界面、Windows＋WSL、操作示例与内核 peer 记录
```

默认工作区成员为 `dsh-core` 与 `dsh-manager`；`dsh-webview` 需显式构建。

## 快速开始

Linux / WSL / macOS：

```sh
./Start-DSH.sh              # 等价于 ./Start-DSHM.sh：构建（按需）并打开 dshm 管理界面
./Start-DSHM.sh --normal    # 打开管理界面并连接普通模式 WebUI（浏览器）
./Start-DSHM.sh --safe      # 打开管理界面并启动安全模式 WebUI
./Start-DSHM.sh --tui       # 打开管理界面并把终端交接给 dsh-tui
./Start-DSHM.sh --safe-tui  # 交接给 dsh-tui 安全模式（隔离 DSH_HOME）
./Start-DSHM.sh --build-only
```

也可以直接构建运行：

```sh
cargo build -p dsh-manager --release --locked
./target/release/dshm --help
```

Windows + WSL 使用 `Start-DSH.ps1`（参数 `-Normal`、`-Safe`、`-Manage`、`-Web`、`-Tui`、`-SafeTui`、`-OpenMode`、`-Lang`、`-Config`、`-WebviewExe`、`-BuildOnly`、`-ForceBuild`、`-BuildWebView`），脚本在配置的 WSL 发行版与用户内执行 `Start-DSHM.sh`。详见 [Windows＋WSL](docs/windows-wsl.md)。

### CLI 选项

| 选项 | 说明 |
| --- | --- |
| `--manage` | 仅打开管理界面（默认） |
| `--web` / `--normal` | 打开管理界面并连接普通模式 WebUI |
| `--safe` | 打开管理界面并启动安全模式 WebUI |
| `--tui` | 打开管理界面并前台交接启动 `dsh-tui` |
| `--safe-tui` | 前台交接启动 `dsh-tui` 安全模式 |
| `--open-mode browser\|webview\|auto` | Web 前端打开策略，默认 `browser` |
| `--lang zh-CN\|zh-TW\|en\|auto` | 界面与维护提示语言（默认自动检测；也可设 `DSHM_LANG` 或 `backend.json` 的 `lang`） |
| `--config <路径>` | 指定 `backend.json` |
| `--webview-exe <路径>` | 指定 `dsh-webview(.exe)` 窗口程序 |
| `-h` / `-V` | 帮助 / 版本 |

启动模式互斥；`--open-mode` 与 `--lang` 均与启动模式正交，可自由组合（如 `./Start-DSHM.sh --safe --open-mode webview --lang en`）。界面内可随时按 **`L`** 或点击顶栏 **`[L 简/繁/EN]`** 实时切换简体中文 / 繁體中文 / English。

## 五页签界面

`dshm` 使用 `ratatui + crossterm`，支持数字键与 **Herdr 兼容的 SGR 左键点击 / 悬停滚轮**（仅启用 `?1000h + ?1006h`，右键菜单、拖拽划词与 `Ctrl/Alt+Click` 留给外层终端）。

| 页签 | 内容 |
| --- | --- |
| **1 启动与前端** | 概览：内核版本、Web 后端状态、dsh-tui 版本与对齐/兼容徽标、共享配置状态。左右双前端卡片：Web（`o` 普通 Web、`x` 停后端、`s` 安全 Web、`k` 停安全、`m` 切换打开方式）与 TUI（`t` 启动 dsh-tui、`u` TUI 安全模式、`D` 诊断、`j` 跳转管理） |
| **2 内核版本** | 本机内核列表、npm 版本查询与安装；兼容声明区**置顶高亮 dsh-tui 与候选内核的声明匹配结果**（`tui_compat`），再列出各 profile 已装插件的 peer 检查 |
| **3 dsh-tui** | Profile / 启动器（dsh-tui、dst）版本与对齐状态、一键对齐、诊断报告、本机托管版本切换与确认卸载、npm 发布版本查询与一键安装 |
| **4 插件与配置** | 顶部 Web + TUI 共享配置面板（整合 / 漂移合并 / 拆回，均带二次确认与自动备份）；下方插件列表（dsh-tui 受保护，`S` 跨前端同步第三方插件） |
| **5 操作日志** | 维护日志有界尾部，token 自动脱敏，`j/k/滚轮` 滚动 |

完整键位与鼠标交互见 [docs/dshm.md](docs/dshm.md)。

## Web 前端打开策略

- **browser（默认）**：直接以**参数数组**调用系统打开命令——Linux `xdg-open`、WSL 优先 `wslview`（缺失时 `/mnt/c/Windows/System32/rundll32.exe url.dll,FileProtocolHandler`）、macOS `open`、Windows `rundll32.exe url.dll,FileProtocolHandler`。绝不拼接 shell 字符串；认证 URL 先经本机回环 / 端口 / token 校验。
- **webview**：复用可选的 `dsh-webview` 极薄窗口壳（`tao + wry`，stdin 单行 JSON 控制，token 不进命令行参数，端口导航锁，普通 / 安全模式独立 Cookie 目录）。
- **auto**：存在 `dsh-webview` 则用窗口，否则回退浏览器。

**安全模式的 Cookie 隔离**：browser 打开安全模式时自动把 `127.0.0.1` 改写为 `localhost`——浏览器按主机名隔离 Cookie，安全环境与日常环境互不串扰。状态栏与日志中的 URL 一律脱敏 token。

`dsh-webview` 为可选组件：不构建它也能完整使用浏览器路径。构建方式见 [docs/dshm.md](docs/dshm.md#构建可选的-dsh-webview-窗口外壳)。

## TUI 前台交接（TTY Handoff）

响应 `Response::TuiLaunch(plan)`（由 `dsh-core` 的 `PrepareTuiLaunch` 生成）时，`dshm`：

1. **完整恢复终端**：关闭鼠标上报 → 离开 alternate screen → 关闭 raw mode；
2. 以**继承 stdio** 前台运行 `dsh-tui`（安全模式使用隔离 `DSH_HOME` 的救援环境）；
3. 子进程退出后**重新进入** dshm 终端状态，触发 `terminal.clear()` 与一次静默刷新；
4. 状态栏反馈**退出码**（被信号终止时如实说明）。

panic hook 与 Drop 守卫保证任何失败路径都会恢复终端；交接期间维护线程照常工作，返回后统一刷新。

## dsh-tui 管理

页签 3 提供与内核同等的生命周期管理（由 `dsh-core` 原生引擎执行）：

- **状态栏**：Profile 版本、全局启动器（`dsh-tui` / `dst`）版本、对齐状态（已对齐 / 未对齐 / 未安装 / 缺少 profile）与当前内核兼容徽标。
- **一键对齐**：`[a]` 对齐到 Profile（把全局启动器安装到 profile 版本）、`[A]` 对齐到启动器（profile 跟随当前启动器）。
- **`[D]` 诊断**：展示 `DoctorReport` 结果区——node / dsh / pnpm、版本对齐、内核兼容、密钥**是否配置**（只报状态，不读值）。
- **本机托管版本**：管理器安装的版本保留在 `management_home/dsh-tui/versions/`，支持切换（profile 与启动器同步）；卸载走与内核同等的**安全确认流**（模态二次确认、列出实际删除目录、当前使用中的版本拒绝卸载、保留会话与配置）。
- **npm 发布版本**：固定查询 `@deepseek-harness-tui/dsh-tui`，展示与当前内核的 peer 声明核验；输入精确版本后 `[i]` 一键安装，**同步更新启动器 + profile**。

## Web + TUI 共享配置

页签 4 顶部面板管理两个前端 profile（`web` 与 `dsh-tui`）的 `cordis.patch.yml` 覆盖层：

- **状态**：已整合 / 检测到漂移 / 未整合 / 空配置；展示共享与各 profile 的条目数、id 摘要，`[Space]` 或点击 `▶/▼` 展开差异项（漂移 id、仅 web / 仅 dsh-tui / 仅共享）。
- **`[W]` / `[T]` 整合为共享配置**（Web 优先 / TUI 优先）：按条目 id 无损合并到 `$DSH_HOME/cordis.patch.yml`，冲突按优先侧解决，两侧 profile 补丁置为占位空数组。
- **`[M]` 合并漂移项**：按上次优先侧重新合并，消除漂移。
- **`[U]` 拆回独立配置**：共享内容回写两个 profile，移除共享正本。

所有操作均带**二次确认模态**（模态打开时背景点击 / 滚轮被遮罩），且**已自动备份**（原文件旁生成 `.bak-<时间戳>` 私有备份）。dshm 内置安全模式使用隔离 `DSH_HOME`，不读取这些补丁，**不受整合 / 拆回影响**。条目解析为行级无损文本块处理：不重排 YAML，`!!js` 表达式与注释原样保留；缺少 id 或重复 id 的补丁会拒绝合并。

## 内核管理

在页签 2 查看当前版本与本机保留版本，查询 npm 版本（标注发布标签与预发布），安装精确版本或切换本机版本；没有内核时也能查询、安装。候选内核的兼容声明区置顶显示 dsh-tui 匹配结果，并逐 profile 检查已装插件的 DSH peer 声明，展开可见每个依赖的原始范围。

安装流程：临时目录下载候选 → 固定官方子包版本、协调精确基础依赖 → 干净环境试启动并验证认证 → 停止普通 / 安全后端后原子切换 `dsh` 符号链接 → 后端保持停止，由用户选择启动模式。安装失败不切换当前入口。

卸载：确认区域列出版本号与实际删除目录，支持取消；先停止后端，只移除该安装的程序文件，保留会话、配置与插件数据。当前选用版本需先切换后才能卸载；支持管理器安装与首次切换时记录的 npm 全局安装，其他外部安装提示用原方式处理。同一版本的多份安装按入口路径分别管理。

已安装版本放在 `management_home/kernels/`。普通后端服务入口应调用同一 `dsh` 符号链接（如 `~/.npm-global/bin/dsh web --no-open`）；自定义普通文件入口拒绝覆盖，可用 `core_executable` 指定可管理的绝对符号链接路径。所有版本管理操作串行加锁。

## 插件管理

页签 4 直接读取 `$DSH_HOME/profiles/<name>/package.json` 与已安装包元数据，不导入第三方插件代码：

- 查看各 profile 已装版本、依赖声明、bundle 启用状态与内核 peer 声明；
- 无需启动内核即可查询并安装插件精确版本（升级 / 回退），展示候选版本完整 DSH peer 声明、可选标记、Node engines 与当前内核匹配结果；
- 启用 / 停用 / 移除第三方 bundle；本地 `link:` / `file:` 源码插件可停用、移除，不用注册表版本覆盖；
- **`@deepseek-harness-tui/dsh-tui` 受保护**：禁用移除 / 停用 / 同步，提示前往页签 3 管理；
- **`[S]` 跨前端同步**：把选中第三方插件从 `web` 同步到 `dsh-tui`（或反向），按精确版本或 `link:/file:` 规格执行；UI 绑定插件与官方组件拒绝同步。

操作前先停止普通后端，避免 HMR 读取更新一半的依赖；完成后手动启动。安装经 pnpm `--ignore-scripts` 执行，有构建需求的包按插件说明单独处理。兼容检查使用 npm 自带 semver：DSH peer 范围按官方声明规则包含预发布版本；所有 DSH peer 必须匹配，无效范围单独标明；未声明 / 无内核 / 无法计算分别显示，不冒充匹配。声明匹配不代表实际启动验证通过。

pnpm 失败会显示日志并保持后端停止；管理器等待真实退出码并核对已安装版本，不只凭 `Done` 日志判断成功。pnpm 11 建议 ≥ 11.23.0（早期版本存在结束后不退出的问题，[官方记录](https://github.com/pnpm/pnpm/issues/13617)）。`minimumReleaseAgeExclude` 中同一包的多个精确版本应写成一条并集（`example-plugin@1.0.0 || 1.1.0`）；管理器不自动修改例外，也不关闭发布时间策略。

## 安全模式（Web）

安全模式在另一端口、独立全新 `DSH_HOME` 中启动，仅声明随内核交付的官方 bundle（`@deepseek-ai/dsh-base`、`@deepseek-ai/dsh-web-app`）：不加载第三方插件、日常 profile、用户覆盖 patch、快照与项目 `.env`。每次启动创建干净目录，不复制会话、密钥或模型配置；日常数据不会被修改。安全目录保留在 `management_home/safe-runs/`，停止只结束管理器记录且身份仍匹配的进程。安全进程不随 `dshm` 退出而停止，可再次打开管理界面后停止。

安全模式隔离的是启动配置与第三方插件，不是操作系统级沙箱，也不能修复损坏的内核本身——后者用页签 2 的版本管理。`dsh-tui` 的安全模式（`--safe-tui` / `[u]`）同样使用隔离 `DSH_HOME`，只提供只读诊断、插件清单与修复指引（`dsh-tui safe`）。

## 配置

复制 `backend.example.json` 为 `backend.json`（WSL 用 `backend.wsl.example.json`）：

```json
{
  "home": "/home/alice",
  "port": 3080,
  "safe_port": 3081,
  "journal_unit": "dsh-web.service",
  "web_open_mode": "browser",
  "lang": "auto"
}
```

| 配置 | 用途 |
| --- | --- |
| `home` | 后端 Unix 用户目录；Windows 下为 WSL 用户目录 |
| `port` | 普通后端端口 |
| `safe_port` | 可选，默认 `port + 1`，必须不同 |
| `journal_unit` | 可选，systemd 用户服务名，用于连接 / 启动 / 停止普通后端 |
| `launcher` | 可选，启动脚本（支持 `start` / `stop`），相对路径以 `home` 为基准 |
| `log_glob` | 可选，发现普通后端认证 URL 的日志路径或 glob |
| `dsh_home` | 可选，默认 `home/.dsh`；应与普通服务实际数据目录一致 |
| `management_home` | 可选，默认 `home/.local/share/dsh-tauri`（沿用既有数据目录名） |
| `core_executable` | 可选，可管理的 `dsh` 符号链接绝对路径 |
| `tui_executable` | 可选，可管理的 `dsh-tui` 启动器路径 |
| `webview_exe` | 可选，`dsh-webview(.exe)` 路径（亦可用 `DSH_WEBVIEW_EXE` / `--webview-exe`） |
| `web_open_mode` | 可选，`browser`（默认）\| `webview` \| `auto`；CLI `--open-mode` 优先 |
| `lang` | 可选，默认界面语言（`zh-CN` \| `zh-TW` \| `en` \| `auto`；优先级：`--lang` > `DSHM_LANG` > `lang` > 系统环境变量） |
| `distribution` / `user` | Windows + WSL 必填 |

配置 `journal_unit` 时优先使用该服务；普通后端已运行但没有停止方式时，版本管理拒绝修改安装；端口被未知进程占用时不强行接管。服务使用自定义 `DSH_HOME` 时需同步设置 `dsh_home`。

## 管理边界与日志

- 维护能力只存在于本地 `dshm` 进程；Web / WebView 前端无维护权限，不能调用安装、卸载或进程控制。
- 可选 `dsh-webview` 窗口只允许导航到自己的本机端口；认证 token 不进入命令行参数、不返回管理界面，展示一律脱敏。
- 包名、精确版本、profile 路径均有输入校验；包管理器与浏览器打开均使用参数数组，不拼接 shell 命令。
- 安全后端用记录的进程身份避免误杀复用 PID 的无关进程；卸载有目录结构 / 重定向 / 用户数据守卫。
- 管理日志位于 `management_home/maintenance.log`；页签 5 展示有界尾部并隐藏 token。

### 下载时报 `ETARGET / No matching version found`

表示 npm 在本次解析中找不到要求的精确依赖版本（旧元数据缓存、注册表同步延迟或发布不完整）。版本查询与安装优先刷新在线元数据；遇 `ETARGET` 用独立临时缓存重试一次，不清空共享缓存、不更换 registry、不擅自替换依赖版本。仍失败时显示具体缺失的包并保留当前内核 / 启动器与插件，可稍后重试或换版本。错误提示只包含本次失败命令的输出，历史记录仍在操作日志中。

## 验证

```sh
cargo test --workspace --locked
cargo build -p dsh-manager --release --locked
cargo build -p dsh-webview --release --locked   # 可选窗口外壳
./Start-DSHM.sh --build-only
./target/release/dshm --help
```

测试覆盖：五页签 80x24 / 140x42 渲染与模态遮罩、无内核管理、dsh-tui 版本查询 / 对齐 / 诊断 / 卸载确认、共享配置整合 / 漂移合并 / 拆回确认、浏览器安全模式 localhost 改写与 token 脱敏、TTY 交接顺序与失败恢复、鼠标点击 / 滚轮回归、过期响应丢弃、干净环境隔离、越界 profile 拒绝、官方组件保护、下载失败保留当前内核、原子切换、进程身份与单操作锁。

更多细节：[dshm 终端界面](docs/dshm.md) · [操作示例](docs/examples.md) · [Windows＋WSL](docs/windows-wsl.md) · [内核 peer 声明快照](docs/kernel-0.3.0-rc.1-peer-dependencies.md)

# 内核更新到 0.3.0-rc.1 失败：peer 依赖未被安装（manager 安装策略问题）

> **当前实现**：仓库已改为纯 Rust 的 `dshm` 终端管理器。内核安装由
> `crates/dsh-core/src/maintenance.rs` 的 `normalize_core` 执行本文所述修复——
> 收集内核及 `@deepseek-ai/dsh-*` 包声明的非 optional `@deepseek-ai/*` peer，
> 顶层缺失时补为 stage 直接依赖（`dsh`/`dsh-*` 固定到内核版本，其余范围不一致时
> 拒绝切换），并在 dedupe 后 best-effort 执行 `npm install-scripts approve --all`
> + `rebuild`。早期 Tauri 外壳与 `scripts/maintenance.py` 已移除；下文保留
> 2026-12-12 当时的排查记录。

- 日期：2026-12-12
- 环境：Fedora 45，系统 Node v22.23.4 / npm 10.9.9；当时管理端为本仓库 `scripts/maintenance.py`（Tauri 外壳通过 `src/main.rs` 调用）
- 结论：**主要是当时 manager（dsh-wsl-tauri）的问题**，上游 deepseek-harness 0.3.0-rc.1 的 peer 打包方式是诱因，Node 版本不是本次启动失败的直接原因。

## TL;DR

- 现象：从界面更新内核 0.2.2-rc.5 → 0.3.0-rc.1（npm `next`），三次尝试都在 `normalize_core` 的 `dedupe` 之后停住，候选内核被丢弃，已装内核不变。
- 根因：安装全程使用 `--legacy-peer-deps`，npm 不会自动安装 peer 依赖。而 rc.1 里一批包是**只以 peer 形式声明、但运行时静态 import** 的包，导致 `--version` 和启动时 `ERR_MODULE_NOT_FOUND`。
- 修复：`normalize_core` 收集内核包声明的非 optional `@deepseek-ai/*` peer，缺失的补成 stage 的直接依赖（`dsh-*` 固定到内核版本，其余用一致声明的范围）；另对 npm ≥ 11 被拦的安装脚本做 best-effort 的 `install-scripts approve --all` + `rebuild`。
- 结果：本机已更新成功并验证（见下）。当时 Rust 版 `normalize_core` 仍是同一套逻辑，需要同步修复；当前 `crates/dsh-core/src/maintenance.rs` 已包含该修复。

## 复现与证据

### 1) `--version` 阶段就缺包

```
Error [ERR_MODULE_NOT_FOUND]: Cannot find package '@deepseek-ai/cordis-plugin-group'
  imported from .../node_modules/@deepseek-ai/dsh-app-boot/lib/index.js
```

- `@deepseek-ai/dsh-app-boot@0.3.0-rc.1` 在 `peerDependencies` 里声明 `"@deepseek-ai/cordis-plugin-group": "~1.2.0"`，运行时静态 import 它。
- 该包在 npm 上存在（`latest` = 1.2.0）。
- rc.1 的依赖树里没有任何包把它列为正式 `dependencies`，所以 `--legacy-peer-deps` 下它根本不会进入 `node_modules`。
- 只写 npm `overrides` 也没用：overrides 只能改已在依赖图里包的版本规格，不会凭空装一个没人依赖的 peer 包（已实测无效）。

### 2) 启动阶段还缺 18 个 `dsh-*` peer 包

补上上一个包之后，probe 启动又报：

```
Cannot find package '@deepseek-ai/dsh-scope' imported from .../@deepseek-ai/dsh-session-store/lib/index.js
```

按全部内核 manifest 静态枚举（非 optional、且顶层 `node_modules` 里不存在），共缺以下 18 个包：

```
@deepseek-ai/dsh-anonymous-user-id   @deepseek-ai/dsh-sdk-protocol
@deepseek-ai/dsh-attachment          @deepseek-ai/dsh-session-data
@deepseek-ai/dsh-bash-local          @deepseek-ai/dsh-session-persistence
@deepseek-ai/dsh-compaction          @deepseek-ai/dsh-session-query
@deepseek-ai/dsh-jobs                @deepseek-ai/dsh-session-telemetry
@deepseek-ai/dsh-llm-deepseek        @deepseek-ai/dsh-session-title-llm
@deepseek-ai/dsh-ptc-runtime         @deepseek-ai/dsh-shell
@deepseek-ai/dsh-scope               @deepseek-ai/dsh-spill
                                     @deepseek-ai/dsh-util-workspace-path
                                     @deepseek-ai/dsh-workflow
```

这些包的 peer 范围都精确声明为内核版本 `0.3.0-rc.1`。

### 3) 为什么 0.2.2-rc.5 当时能装成功

本机 `~/.local/share/dsh-tauri/maintenance.log` 显示，2025-11-23 装 rc.5 时，第二步 install 和 dedupe **没有** `--legacy-peer-deps`，npm 自动补装了 peer，所以成功。当时 `maintenance.py` 的 `normalize_core`（以及 Rust 版）把 `--legacy-peer-deps` 用到了全部步骤，peer 自动安装被关掉，于是在 rc.1 上必然失败。

### 4) 附带问题：npm 11 拦安装脚本

Node 24 自带 npm 11.21.3 后，安装日志出现：

```
npm warn install-scripts 4 packages have install scripts not yet covered by allowScripts:
  @deepseek-ai/dsh-subprocess-local (postinstall) / koffi / node-pty / protobufjs
```

脚本不执行。`node-pty` 包自带 prebuild，启动不受影响，但 `dsh-subprocess-local` 的 spawn helper 等后置脚本应该执行。修复里用 `npm install-scripts approve --all` 写入 stage 的 `allowScripts`，再 `rebuild`；命令不存在的老 npm 上 best-effort 跳过。

### 5) Node 版本不是直接原因（但仍需更新）

- `@deepseek-ai/dsh@0.3.0-rc.1` 的 engines 是 `^24.22.3 || >=26.13.1`；`0.2.2-rc.5` 是 `>=24.9.0`。本机系统 Node 22.23.4 都不满足，属于不支持的组合。
- 但实测：把同一份坏树放到 Node v24.24.0 上，依然在 `--version` 阶段因缺 `cordis-plugin-group` 崩溃；补齐 peer 之后，Node 22 和 24 都能启动。所以**缺包是直接原因，Node 版本只是配置不合规**。
- manager 本来就会自动优先 `~/.nvm/versions/node/*/bin` 里最新的 Node（`Maintenance.__init__` / `tool()`）。把 v24.24.0 装到 nvm 布局后，管理和运行都自动用了它，这条链路没有问题。

## 责任划分

| 现象 | 归属 | 说明 |
|---|---|---|
| 缺 `cordis-plugin-group` 和 18 个 `dsh-*` peer | manager 为主，上游为诱因 | manager 全程 `--legacy-peer-deps` 从不装 peer；上游把运行时静态 import 的包只声明为 peer，且 `@deepseek-ai/dsh` 没有直接依赖 `cordis-plugin-group` |
| npm 11 安装脚本被拦 | manager | 未做 `install-scripts approve` |
| 系统 Node 22 低于 engines | 环境 | 不是本次崩溃的直接原因；仍应更新到 24 |
| `dshmarket`、`dsh-open-code-review` 被跳过 | 插件兼容，不是 manager bug | 内核按插件声明范围跳过不兼容 bundle，服务正常启动 |

## 本机已应用的修复（当时的 `scripts/maintenance.py`）

`normalize_core` 增加两件事，原文件已备份为同目录 `maintenance.py.bak-20261212-230545`、`-231503`、`-232149`：

1. 收集 `CORE` 与所有 `@deepseek-ai/dsh-*` 包的 `peerDependencies` 中 `@deepseek-ai/*` 的范围，跳过 `peerDependenciesMeta` 标记为 optional 的（同一 peer 被任一包非 optional 声明则纳入）。
2. 顶层 `node_modules` 里缺失的 peer，补进 stage `package.json` 的直接依赖：
   - `@deepseek-ai/dsh` 与 `@deepseek-ai/dsh-*`：固定为本次内核版本；
   - 其余（如 `cordis-plugin-*`）：各包声明不一致时报错，拒绝切换（沿用已有 exact-peers 的冲突策略）。
3. dedupe 之后 best-effort 执行 `npm install-scripts approve --all` + `npm rebuild`，失败不阻断（兼容没有该命令的 npm）。

回归：当时 `python3 -m unittest test_maintenance` 40 个测试在修改前后均通过（该套件没有覆盖 peer-only 包的 normalize 用例，见待办）。现行回归以 `cargo test --workspace --locked` 为准。

## 验证结果（本机）

- `install_core 0.3.0-rc.1` 成功：probe 启动验证通过，返回“已切换至 0.3.0-rc.1”。
- `dsh --version` 输出 `0.3.0-rc.1`；`selection.json` 已更新，`originalEntry` 指向旧的 rc.5 内核，旧内核目录保留，可随时切回。
- `dsh-web.service` 重启后，主进程 exe 为 `~/.nvm/versions/node/v24.24.0/bin/node`，页面返回 200 且含 `__DSH_BOOT__`。
- 插件中有两个因声明不兼容被内核跳过（日志里有提示）：`dshmarket@1.73.22`、`dsh-open-code-review@0.1.5`。这是插件升级问题，与本次安装修复无关。
- 另查：dsh-tui（`@deepseek-harness-tui/dsh-tui`）最新 `0.21.0` 声明支持的内核最高为 `0.3.0-alpha.1`，不支持 `0.3.0-rc.1`，暂无新版。同样不是 manager 的问题。

## 待办建议

1. **Rust 版同步**：已完成。当前安装路径只走 `crates/dsh-core/src/maintenance.rs` 的 `normalize_core`；`--legacy-peer-deps` 仍用于 stage 的 `install` / `dedupe`，缺失的非 optional `@deepseek-ai/*` peer 由 normalize 补为直接依赖。
2. **补回归测试**：构造一个“只被 peer 引用、树里不存在”的假内核包，断言 normalize 会把它加进直接依赖并装上；再构造多个包声明范围不一致的冲突用例，断言拒绝切换。
3. **评估替代设计**：normalize 的第二步 install/dedupe 去掉 `--legacy-peer-deps`，让 npm 自动装 peer（靠已有 overrides 固定 `dsh-*` 版本）。这更接近 0.2.2-rc.5 当时的成功路径，但要验证它不会把其他 peer（如 react）以意外版本引入。
4. **给上游的建议**：把运行时静态 import 的包放进 `dependencies`，至少 `@deepseek-ai/cordis-plugin-group` 应被 `dsh-app-boot` 或 `@deepseek-ai/dsh` 直接依赖；否则任何 `--legacy-peer-deps` 安装出来的是坏树。
5. 当时的 Python 修复已随维护脚本移除；现行实现以 Rust `dsh-core` 为准。

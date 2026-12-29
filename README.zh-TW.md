# DeepSeek Harness Manager（dshm）

[简体中文](README.md) | **繁體中文** | [English](README.en.md)

DeepSeek Harness 的**純 Rust** 終端管理器與 **Web + TUI 組合前端**啟動器。一條 `dshm` 命令即可：

- 管理核心版本（安裝 / 切換 / 解除安裝）、外掛與共用設定；
- 開啟 **Web 前端**：系統瀏覽器（預設，無需任何視窗程式）或可選的 `dsh-webview` 原生視窗；
- 啟動 **TUI 前端**：將終端完整交接給 `dsh-tui` 前景執行，結束後自動返回管理介面；
- 在核心缺失或損壞時照常開啟，作為復原入口。

![DeepSeek Harness Manager（繁體中文介面）](docs/screenshots/dshm-zh-TW.svg)

<details>
<summary>預覽其他語言介面（简体中文 / English）</summary>

#### 简体中文（`--lang zh-CN`）

![DeepSeek Harness Manager（简体中文界面）](docs/screenshots/dshm-zh-CN.svg)

#### English（`--lang en`）

![DeepSeek Harness Manager (English UI)](docs/screenshots/dshm-en.svg)

</details>

管理邏輯全部在處理程序內由 Rust 完成（`dsh-core`），**不依賴 Tauri、Python 或 Harness 的 HTTP 管理 API**。安裝核心需要 Node.js 與 npm，安裝外掛需要 pnpm。

## 多語言支援

`dshm` 內建**簡體中文（`zh-CN`）**、**繁體中文（`zh-TW`）**與 **English（`en`）**，單一執行檔零外部語系檔依賴：

- **語言優先順序**：`--lang <語言>` > `DSHM_LANG` 環境變數 > `backend.json` 的 `lang` 欄位 > 系統環境變數（`LC_ALL` / `LC_MESSAGES` / `LANGUAGE` / `LANG`，Windows + WSL 透過 `Start-DSH.ps1` 傳遞系統語言提示）> 預設 `en`。
- **即時切換**：在終端介面內隨時按 **`L`** 或點擊頂列 **`[L 繁]`**，即可即時循環切換 简体中文 → 繁體中文 → English。

## 快速開始

Linux / WSL / macOS：

```sh
./Start-DSH.sh                    # 等價於 ./Start-DSHM.sh：按需建置並開啟 dshm 管理介面
./Start-DSHM.sh --normal          # 開啟管理介面並連線一般模式 WebUI（瀏覽器）
./Start-DSHM.sh --safe            # 開啟管理介面並啟動安全模式 WebUI
./Start-DSHM.sh --tui             # 開啟管理介面並將終端交接給 dsh-tui
./Start-DSHM.sh --safe-tui        # 交接給 dsh-tui 安全模式（隔離 DSH_HOME）
./Start-DSHM.sh --lang zh-TW      # 以繁體中文啟動（zh-CN | zh-TW | en | auto）
./Start-DSHM.sh --build-only
```

也可以直接建置執行：

```sh
cargo build -p dsh-manager --release --locked
./target/release/dshm --lang zh-TW --help
```

Windows + WSL 使用 `Start-DSH.ps1`（參數 `-Normal`、`-Safe`、`-Manage`、`-Web`、`-Tui`、`-SafeTui`、`-OpenMode`、`-Lang`、`-Config`、`-WebviewExe`、`-BuildOnly`、`-ForceBuild`、`-BuildWebView`），腳本會在設定的 WSL 發行版與使用者內執行 `Start-DSHM.sh`。詳見 [Windows＋WSL](docs/windows-wsl.md)。

### CLI 選項

| 選項 | 說明 |
| --- | --- |
| `--manage` | 僅開啟管理介面（預設） |
| `--web` / `--normal` | 開啟管理介面並連線一般模式 WebUI |
| `--safe` | 開啟管理介面並啟動安全模式 WebUI |
| `--tui` | 開啟管理介面並前景交接啟動 `dsh-tui` |
| `--safe-tui` | 前景交接啟動 `dsh-tui` 安全模式 |
| `--open-mode browser\|webview\|auto` | Web 前端開啟策略，預設 `browser` |
| `--lang zh-CN\|zh-TW\|en\|auto` | 介面與維護提示語言（預設自動偵測；亦可設 `DSHM_LANG` 或 `backend.json` 的 `lang`） |
| `--config <路徑>` | 指定 `backend.json` 設定檔 |
| `--webview-exe <路徑>` | 指定 `dsh-webview(.exe)` 視窗程式 |
| `-h` / `-V` | 說明 / 版本 |

啟動模式互斥；`--open-mode` 與 `--lang` 皆與啟動模式正交，可自由組合（如 `./Start-DSHM.sh --safe --open-mode webview --lang zh-TW`）。

## 五分頁介面

`dshm` 使用 `ratatui + crossterm`，支援數字鍵與 **Herdr 相容的 SGR 左鍵點擊 / 懸停滾輪**（僅啟用 `?1000h + ?1006h`，右鍵選單、拖曳選字與 `Ctrl/Alt+Click` 留給外層終端）。

| 分頁 | 內容 |
| --- | --- |
| **1 啟動與前端** | 概覽：核心版本、Web 後端狀態、`dsh-tui` 版本與對齊/相容徽章、共用設定狀態。左右雙前端卡片：Web（`o` 一般 Web、`x` 停後端、`s` 安全 Web、`k` 停安全、`m` 切換開啟方式）與 TUI（`t` 啟動 dsh-tui、`u` TUI 安全模式、`D` 診斷、`j` 跳轉管理） |
| **2 核心版本** | 本機核心清單、npm 版本查詢與安裝；相容聲明區**置頂突顯 `dsh-tui` 與候選核心的聲明匹配結果**（`tui_compat`），再列出各 profile 已裝外掛的 peer 檢查 |
| **3 dsh-tui** | Profile / 啟動器（`dsh-tui`、`dst`）版本與對齊狀態、一鍵對齊（`a` / `A`）、診斷報告（`D`）、本機託管版本切換與確認解除安裝、npm 發佈版本查詢與一鍵安裝 |
| **4 外掛與設定** | 頂部 Web + TUI 共用設定面板（整合 / 合併漂移 / 拆回，皆附二次確認與自動備份）；下方外掛清單（`dsh-tui` 受保護，`S` 跨前端同步第三方外掛） |
| **5 操作日誌** | 維護日誌有界尾部，token 自動遮罩，`j/k/滾輪` 捲動 |

完整鍵位與滑鼠互動見 [docs/dshm.md](docs/dshm.md)。

## Web 前端開啟策略

- **`browser`（預設）**：直接以**參數陣列**呼叫系統開啟命令（絕不拼接 shell 字串）——Linux `xdg-open`、WSL 優先 `wslview`（缺少時 `rundll32.exe`）、macOS `open`、Windows `rundll32.exe`。安全模式自動將 `127.0.0.1` 改寫為 `localhost`，依主機名稱隔離瀏覽器 Cookie。
- **`webview`**：使用可選的 `dsh-webview` 極薄視窗殼（`tao + wry`，stdin 單行 JSON 控制，token 不進入命令列參數，連接埠導覽鎖定，一般 / 安全模式獨立 Cookie 目錄）。
- **`auto`**：存在 `dsh-webview` 則使用視窗，否則回退瀏覽器。

## TUI 前景交接（TTY Handoff）

啟動 `dsh-tui` 時，`dshm` 完整還原終端（關閉滑鼠回報 → 離開 alternate screen → 關閉 raw mode），以繼承 stdio 前景執行 `dsh-tui`，結束後自動重新進入管理介面、觸發 `terminal.clear()` 與靜默重新整理，並於狀態列回報結束代碼（遭訊號終止時如實說明）。panic hook 與 Drop 守衛保證任何失敗路徑都會還原終端。

## Web + TUI 共用設定

分頁 4 管理兩個前端 profile（`web` 與 `dsh-tui`）的 `cordis.patch.yml`：支援行級無損整合至 `$DSH_HOME/cordis.patch.yml`（原樣保留 YAML 格式、註解與 `!!js` 運算式；缺少 id 或重複 id 拒絕合併）、漂移合併與拆回獨立設定。所有變更皆附二次確認與私有 `.bak-<時間戳>` 備份（0600 權限）。安全模式使用隔離 `DSH_HOME`，不受影響。

## 設定檔

複製 `backend.example.json` 為 `backend.json`（WSL 使用 `backend.wsl.example.json`）：

```json
{
  "home": "/home/alice",
  "port": 3080,
  "safe_port": 3081,
  "web_open_mode": "browser",
  "lang": "auto",
  "journal_unit": "dsh-web.service"
}
```

| 設定欄位 | 用途 |
| --- | --- |
| `home` | 後端 Unix 使用者目錄；Windows 下為 WSL 使用者目錄 |
| `port` | 一般後端連接埠 |
| `safe_port` | 可選，預設 `port + 1`，必須不同 |
| `journal_unit` | 可選，systemd 使用者服務名，用於連線 / 啟動 / 停止一般後端 |
| `launcher` | 可選，啟動腳本（支援 `start` / `stop`），相對路徑以 `home` 為基準 |
| `log_glob` | 可選，探索一般後端驗證 URL 的日誌路徑或 glob |
| `dsh_home` | 可選，預設 `home/.dsh` |
| `management_home` | 可選，預設 `home/.local/share/dsh-tauri` |
| `core_executable` | 可選，可管理的 `dsh` 符號連結絕對路徑 |
| `tui_executable` | 可選，可管理的 `dsh-tui` 啟動器路徑 |
| `webview_exe` | 可選，`dsh-webview(.exe)` 路徑（亦可用 `DSH_WEBVIEW_EXE` / `--webview-exe`） |
| `web_open_mode` | 可選，預設 Web 開啟策略（`browser` / `webview` / `auto`） |
| `lang` | 可選，預設介面語言（`zh-CN` / `zh-TW` / `en` / `auto`） |
| `distribution` / `user` | Windows + WSL 必填 |

## 驗證

```sh
cargo test --workspace --locked
cargo build -p dsh-manager --release --locked
cargo build -p dsh-webview --release --locked   # 可選視窗外殼
./Start-DSHM.sh --build-only
./target/release/dshm --lang zh-TW --help
```

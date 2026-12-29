use dsh_core::i18n::{current_locale, t};
use dsh_core::tf;
use dsh_core::validation::validate_backend_url;
use dsh_core::Request;
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebViewMode {
    Normal,
    Safe,
}

impl WebViewMode {
    fn as_arg(self) -> &'static str {
        match self {
            WebViewMode::Normal => "normal",
            WebViewMode::Safe => "safe",
        }
    }

    fn label(self) -> &'static str {
        match self {
            WebViewMode::Normal => t("普通模式", "一般模式", "Normal mode"),
            WebViewMode::Safe => t("安全模式", "安全模式", "Safe mode"),
        }
    }
}

pub trait WebViewController: Send {
    fn open(
        &mut self,
        mode: WebViewMode,
        url: &str,
        version: &str,
        port: u16,
    ) -> Result<(), String>;

    fn close(&mut self, mode: WebViewMode);
}

#[derive(Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum WebViewCommand<'a> {
    Open {
        url: &'a str,
        title: &'a str,
        port: u16,
    },
    Navigate {
        url: &'a str,
        title: &'a str,
    },
    Close,
}

struct ManagedWindow {
    child: Child,
    stdin: ChildStdin,
}

pub struct ProcessWebViewController {
    explicit_exe: Option<PathBuf>,
    config_exe: Option<String>,
    project_root: PathBuf,
    main: Option<ManagedWindow>,
    safe: Option<ManagedWindow>,
}

impl ProcessWebViewController {
    pub fn new(
        explicit_exe: Option<PathBuf>,
        config_exe: Option<String>,
        project_root: PathBuf,
    ) -> Self {
        Self {
            explicit_exe,
            config_exe,
            project_root,
            main: None,
            safe: None,
        }
    }

    fn slot_mut(&mut self, mode: WebViewMode) -> &mut Option<ManagedWindow> {
        match mode {
            WebViewMode::Normal => &mut self.main,
            WebViewMode::Safe => &mut self.safe,
        }
    }

    /// 供 auto 打开策略探测窗口程序是否存在（不创建窗口）。
    pub fn try_resolve_exe(&self) -> Result<PathBuf, String> {
        self.resolve_exe()
    }

    fn resolve_exe(&self) -> Result<PathBuf, String> {
        let env_exe = std::env::var_os("DSH_WEBVIEW_EXE").map(|v| v.to_string_lossy().into_owned());
        let current_exe = std::env::current_exe().ok();
        resolve_webview_exe_with_env(
            self.explicit_exe.as_deref(),
            env_exe.as_deref(),
            self.config_exe.as_deref(),
            &self.project_root,
            current_exe.as_deref(),
            is_wsl_environment(),
        )
    }
}

pub fn is_wsl_environment() -> bool {
    if std::env::var_os("WSL_INTEROP").is_some() || std::env::var_os("WSL_DISTRO_NAME").is_some() {
        return true;
    }
    std::fs::read_to_string("/proc/version")
        .map(|s| {
            let lower = s.to_ascii_lowercase();
            lower.contains("microsoft") || lower.contains("wsl")
        })
        .unwrap_or(false)
}

fn translate_configured_path(raw: &str, project_root: &Path) -> PathBuf {
    let trimmed = raw.trim();
    // Convert Windows drive path like C:\foo\dsh-webview.exe when running under WSL.
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = trimmed[3..].replace('\\', "/");
        return PathBuf::from(format!("/mnt/{drive}/{rest}"));
    }
    let path = dsh_core::process::expand_tilde(Path::new(trimmed));
    if path.is_absolute() {
        path
    } else {
        project_root.join(path)
    }
}

pub fn resolve_webview_exe_with_env(
    explicit: Option<&Path>,
    env_override: Option<&str>,
    config_exe: Option<&str>,
    project_root: &Path,
    current_exe: Option<&Path>,
    wsl: bool,
) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        return Err(tf!(
            "指定的 --webview-exe 不存在：{}",
            "指定的 --webview-exe 不存在：{}",
            "Specified --webview-exe does not exist: {}",
            p.display()
        ));
    }
    if let Some(raw) = env_override.filter(|s| !s.trim().is_empty()) {
        let p = translate_configured_path(raw, project_root);
        if p.is_file() {
            return Ok(p);
        }
        return Err(tf!(
            "DSH_WEBVIEW_EXE 指定的文件不存在：{}",
            "DSH_WEBVIEW_EXE 指定的檔案不存在：{}",
            "File specified by DSH_WEBVIEW_EXE does not exist: {}",
            p.display()
        ));
    }
    if let Some(raw) = config_exe.filter(|s| !s.trim().is_empty()) {
        let p = translate_configured_path(raw, project_root);
        if p.is_file() {
            return Ok(p);
        }
        return Err(tf!(
            "backend.json 中的 webview_exe 不存在：{}",
            "backend.json 中的 webview_exe 不存在：{}",
            "webview_exe in backend.json does not exist: {}",
            p.display()
        ));
    }

    let mut candidates = Vec::new();
    let exe_dir = current_exe.and_then(|p| p.parent());
    if wsl {
        candidates.push(project_root.join("target-win/release/dsh-webview.exe"));
        candidates.push(project_root.join("target/release/dsh-webview.exe"));
        candidates.push(project_root.join("dsh-webview.exe"));
    }
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("dsh-webview"));
    }
    candidates.push(project_root.join("target/release/dsh-webview"));
    candidates.push(project_root.join("target/debug/dsh-webview"));

    for candidate in candidates {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    Err(if wsl {
        t(
            "未找到 WebView 外壳程序。在 Windows 端运行 build-webview.cmd 构建 target-win/release/dsh-webview.exe，或在 WSL 内运行 cargo build -p dsh-webview --release --locked。",
            "未找到 WebView 外殼程式。在 Windows 端執行 build-webview.cmd 建置 target-win/release/dsh-webview.exe，或在 WSL 內執行 cargo build -p dsh-webview --release --locked。",
            "WebView shell binary not found. Run build-webview.cmd on Windows to build target-win/release/dsh-webview.exe, or run `cargo build -p dsh-webview --release --locked` inside WSL.",
        )
    } else {
        t(
            "未找到 dsh-webview 可执行文件。请先运行 cargo build -p dsh-webview --release --locked。",
            "未找到 dsh-webview 執行檔。請先執行 cargo build -p dsh-webview --release --locked。",
            "dsh-webview binary not found. Run `cargo build -p dsh-webview --release --locked` first.",
        )
    }
    .into())
}

fn send_json_line(stdin: &mut ChildStdin, cmd: &WebViewCommand<'_>) -> Result<(), String> {
    let mut line = serde_json::to_string(cmd).map_err(|e| e.to_string())?;
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.flush())
        .map_err(|e| {
            tf!(
                "向 WebView 窗口发送指令失败：{e}",
                "向 WebView 視窗傳送指令失敗：{e}",
                "Failed to send command to WebView window: {e}"
            )
        })
}

impl WebViewController for ProcessWebViewController {
    fn open(
        &mut self,
        mode: WebViewMode,
        url: &str,
        version: &str,
        port: u16,
    ) -> Result<(), String> {
        let valid_url = validate_backend_url(url, port)?;
        let title = format!("DeepSeek Harness · {} · {}", mode.label(), version);

        let slot = self.slot_mut(mode);
        if let Some(existing) = slot.as_mut() {
            if matches!(existing.child.try_wait(), Ok(None)) {
                if send_json_line(
                    &mut existing.stdin,
                    &WebViewCommand::Navigate {
                        url: valid_url.as_str(),
                        title: &title,
                    },
                )
                .is_ok()
                {
                    return Ok(());
                }
            }
            *slot = None;
        }

        let exe = self.resolve_exe()?;
        let is_windows_exe = exe
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("exe"))
            .unwrap_or(false);

        let mut cmd = Command::new(&exe);
        cmd.arg("--mode")
            .arg(mode.as_arg())
            .env("DSHM_LANG", current_locale().code())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        if !is_windows_exe {
            if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
                cmd.env("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
            }
            if std::env::var_os("WEBKIT_DISABLE_COMPOSITING_MODE").is_none() {
                cmd.env("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
            }
            if std::env::var_os("GDK_BACKEND").is_none()
                && std::env::var("DISPLAY")
                    .map(|v| !v.is_empty())
                    .unwrap_or(false)
            {
                cmd.env("GDK_BACKEND", "x11");
            }
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                unsafe {
                    cmd.pre_exec(|| {
                        if libc::setsid() == -1 {
                            return Err(std::io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
            }
        }

        let mut child = cmd.spawn().map_err(|e| {
            tf!(
                "无法启动 WebView 窗口 {}：{e}",
                "無法啟動 WebView 視窗 {}：{e}",
                "Failed to start WebView window {}: {e}",
                exe.display()
            )
        })?;
        let mut stdin = child.stdin.take().ok_or_else(|| {
            t(
                "WebView 控制输入不可用。",
                "WebView 控制輸入不可用。",
                "WebView control stdin is unavailable.",
            )
            .to_string()
        })?;
        send_json_line(
            &mut stdin,
            &WebViewCommand::Open {
                url: valid_url.as_str(),
                title: &title,
                port,
            },
        )?;

        *self.slot_mut(mode) = Some(ManagedWindow { child, stdin });
        Ok(())
    }

    fn close(&mut self, mode: WebViewMode) {
        if let Some(mut win) = self.slot_mut(mode).take() {
            let _ = send_json_line(&mut win.stdin, &WebViewCommand::Close);
            let _ = win.child.try_wait();
        }
    }
}

pub fn apply_window_side_effects(request: &Request, controller: &mut dyn WebViewController) {
    match request {
        Request::InstallCore { .. }
        | Request::SwitchCore { .. }
        | Request::UninstallCore { .. } => {
            controller.close(WebViewMode::Normal);
            controller.close(WebViewMode::Safe);
        }
        Request::StopNormal
        | Request::PluginInstall { .. }
        | Request::PluginRemove { .. }
        | Request::PluginToggle { .. }
        | Request::UnifyProfileConfig { .. }
        | Request::SplitProfileConfig
        | Request::PluginSync { .. } => {
            controller.close(WebViewMode::Normal);
        }
        Request::StopSafe => {
            controller.close(WebViewMode::Safe);
        }
        Request::Status
        | Request::Versions { .. }
        | Request::VersionInfo { .. }
        | Request::OpenNormal
        | Request::OpenSafe
        | Request::TuiInventory
        | Request::InstallTui { .. }
        | Request::SwitchTui { .. }
        | Request::AlignTui
        | Request::UninstallTui { .. }
        | Request::TuiDoctor
        | Request::PrepareTuiLaunch { .. }
        | Request::SharedConfigStatus => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn resolve_prefers_windows_exe_on_wsl() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("dsh-wv-resolve-{}-{nonce}", std::process::id()));
        fs::create_dir_all(dir.join("target-win/release")).unwrap();
        fs::create_dir_all(dir.join("target/release")).unwrap();
        let win_exe = dir.join("target-win/release/dsh-webview.exe");
        let lin_exe = dir.join("target/release/dsh-webview");
        fs::write(&win_exe, b"mz").unwrap();
        fs::write(&lin_exe, b"elf").unwrap();

        let on_wsl = resolve_webview_exe_with_env(None, None, None, &dir, None, true).unwrap();
        assert_eq!(on_wsl, win_exe);

        let on_linux = resolve_webview_exe_with_env(None, None, None, &dir, None, false).unwrap();
        assert_eq!(on_linux, lin_exe);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn side_effects_match_window_isolation_rules() {
        struct RecordingController(Vec<(&'static str, WebViewMode)>);
        impl WebViewController for RecordingController {
            fn open(&mut self, mode: WebViewMode, _: &str, _: &str, _: u16) -> Result<(), String> {
                self.0.push(("open", mode));
                Ok(())
            }
            fn close(&mut self, mode: WebViewMode) {
                self.0.push(("close", mode));
            }
        }

        let mut rec = RecordingController(Vec::new());
        apply_window_side_effects(&Request::StopNormal, &mut rec);
        assert_eq!(rec.0, vec![("close", WebViewMode::Normal)]);

        rec.0.clear();
        apply_window_side_effects(&Request::StopSafe, &mut rec);
        assert_eq!(rec.0, vec![("close", WebViewMode::Safe)]);

        rec.0.clear();
        apply_window_side_effects(
            &Request::SwitchCore {
                version: "0.1.5".into(),
                entry: None,
            },
            &mut rec,
        );
        assert_eq!(
            rec.0,
            vec![("close", WebViewMode::Normal), ("close", WebViewMode::Safe)]
        );
    }
}

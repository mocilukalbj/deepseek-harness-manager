//! Web + TUI 组合前端打开策略。
//!
//! - Web 打开模式：`browser`（默认，直接以参数数组调用 xdg-open / wslview /
//!   rundll32.exe url.dll,FileProtocolHandler / open，绝不拼接 shell 字符串）、
//!   `webview`（复用 dsh-webview stdin JSON 协议）、`auto`（存在 dsh-webview
//!   则用窗口，否则回退浏览器）。
//! - 安全模式在 browser 打开时自动把 `127.0.0.1` 改写为 `localhost`，
//!   利用浏览器按主机名隔离 Cookie 的特性与日常环境分离。
//! - TUI 前台交接（TTY Handoff）：完整恢复终端 → 继承 stdio 前台运行 dsh-tui →
//!   退出后重新进入 dshm 终端状态；恢复动作由 Drop 守卫保证必然执行。

use crate::webview::{
    is_wsl_environment, ProcessWebViewController, WebViewController, WebViewMode,
};
use dsh_core::dsh_tui::TuiLaunchPlan;
use dsh_core::i18n::{current_locale, t, tr, Locale};
use dsh_core::tf;
use dsh_core::validation::{redact, validate_backend_url};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpenMode {
    #[default]
    Browser,
    WebView,
    Auto,
}

impl OpenMode {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "browser" => Ok(Self::Browser),
            "webview" => Ok(Self::WebView),
            "auto" => Ok(Self::Auto),
            other => Err(tf!(
                "无效的 --open-mode：{other}（可选 browser|webview|auto）。",
                "無效的 --open-mode：{other}（可選 browser|webview|auto）。",
                "Invalid --open-mode: {other} (expected browser|webview|auto)."
            )),
        }
    }

    pub fn label_for(self, locale: Locale) -> &'static str {
        match self {
            Self::Browser => tr(locale, "浏览器", "瀏覽器", "Browser"),
            Self::WebView => tr(locale, "WebView 窗口", "WebView 視窗", "WebView"),
            Self::Auto => tr(locale, "自动", "自動", "Auto"),
        }
    }

    pub fn label(self) -> &'static str {
        self.label_for(current_locale())
    }

    /// [m] 循环切换：browser → webview → auto → browser。
    pub fn next(self) -> Self {
        match self {
            Self::Browser => Self::WebView,
            Self::WebView => Self::Auto,
            Self::Auto => Self::Browser,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserPlatform {
    Linux,
    Macos,
    Windows,
    Wsl,
}

pub fn detect_platform() -> BrowserPlatform {
    if cfg!(target_os = "macos") {
        BrowserPlatform::Macos
    } else if cfg!(target_os = "windows") {
        BrowserPlatform::Windows
    } else if is_wsl_environment() {
        BrowserPlatform::Wsl
    } else {
        BrowserPlatform::Linux
    }
}

/// 安全模式把 127.0.0.1 改写为 localhost（不同主机名 → 不同 Cookie 罐）。
/// 普通模式保持后端原始主机名。
pub fn browser_url_for_mode(url: &Url, mode: WebViewMode) -> Result<Url, String> {
    let mut out = url.clone();
    if mode == WebViewMode::Safe && out.host_str() == Some("127.0.0.1") {
        out.set_host(Some("localhost")).map_err(|e| {
            tf!(
                "无法改写安全模式地址：{e}",
                "無法改寫安全模式位址：{e}",
                "Failed to rewrite safe-mode URL host: {e}"
            )
        })?;
    }
    Ok(out)
}

/// 生成浏览器打开命令（可执行文件 + 参数数组）。纯函数，便于测试。
/// 任何平台都不拼接 shell 字符串；URL 始终作为单个参数传递。
/// Windows / WSL 无 wslview 时走 rundll32 的 FileProtocolHandler：
/// URL 作为原始单个参数传递，避免 `cmd.exe /c start` 的引号转义问题。
pub fn browser_open_command(
    url: &Url,
    platform: BrowserPlatform,
    wslview: Option<&Path>,
    rundll_exe: Option<&Path>,
) -> Result<(String, Vec<String>), String> {
    let raw = url.as_str().to_string();
    match platform {
        BrowserPlatform::Linux => Ok(("xdg-open".into(), vec![raw])),
        BrowserPlatform::Macos => Ok(("open".into(), vec![raw])),
        BrowserPlatform::Windows => {
            let exe = rundll_exe
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "rundll32.exe".into());
            Ok((exe, vec!["url.dll,FileProtocolHandler".into(), raw]))
        }
        BrowserPlatform::Wsl => {
            if let Some(view) = wslview {
                return Ok((view.to_string_lossy().into_owned(), vec![raw]));
            }
            let exe = rundll_exe
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "/mnt/c/Windows/System32/rundll32.exe".into());
            Ok((exe, vec!["url.dll,FileProtocolHandler".into(), raw]))
        }
    }
}

fn which_in_path_dirs(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct BrowserLauncher {
    pub platform: BrowserPlatform,
    pub wslview: Option<PathBuf>,
    pub rundll_exe: Option<PathBuf>,
}

impl BrowserLauncher {
    pub fn detect() -> Self {
        let platform = detect_platform();
        let wslview = if platform == BrowserPlatform::Wsl {
            which_in_path_dirs("wslview")
        } else {
            None
        };
        let rundll_exe = match platform {
            BrowserPlatform::Wsl => {
                let default = PathBuf::from("/mnt/c/Windows/System32/rundll32.exe");
                Some(if default.is_file() {
                    default
                } else {
                    which_in_path_dirs("rundll32.exe").unwrap_or(default)
                })
            }
            BrowserPlatform::Windows => which_in_path_dirs("rundll32.exe"),
            _ => None,
        };
        Self { platform, wslview, rundll_exe }
    }

    pub fn open(&self, url: &Url) -> Result<(), String> {
        let (exe, args) =
            browser_open_command(url, self.platform, self.wslview.as_deref(), self.rundll_exe.as_deref())?;
        let mut cmd = Command::new(&exe);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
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
        // 浏览器进程脱离 dshm 会话存活；不跟踪其退出，但后台回收子进程，
        // 避免反复打开时在 dshm 存活期间累积僵尸进程。
        let mut child = cmd.spawn().map_err(|e| {
            tf!(
                "无法调用浏览器打开命令 {exe}：{e}",
                "無法呼叫瀏覽器開啟命令 {exe}：{e}",
                "Failed to launch browser opener {exe}: {e}"
            )
        })?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

/// 组合前端控制器：按 OpenMode 把 Web 前端分发到浏览器或 dsh-webview 窗口。
pub struct FrontendController {
    pub open_mode: OpenMode,
    webview: ProcessWebViewController,
    browser: BrowserLauncher,
}

impl FrontendController {
    pub fn new(
        open_mode: OpenMode,
        explicit_exe: Option<PathBuf>,
        config_exe: Option<String>,
        project_root: PathBuf,
    ) -> Self {
        Self {
            open_mode,
            webview: ProcessWebViewController::new(explicit_exe, config_exe, project_root),
            browser: BrowserLauncher::detect(),
        }
    }

    pub fn webview_mut(&mut self) -> &mut ProcessWebViewController {
        &mut self.webview
    }

    /// 打开 Web 前端，返回用于状态栏的成功消息（token 已脱敏）。
    pub fn open(
        &mut self,
        mode: WebViewMode,
        url: &str,
        version: &str,
        port: u16,
    ) -> Result<String, String> {
        let valid = validate_backend_url(url, port)?;
        let use_webview = match self.open_mode {
            OpenMode::WebView => true,
            OpenMode::Browser => false,
            OpenMode::Auto => self.webview.try_resolve_exe().is_ok(),
        };
        if use_webview {
            self.webview.open(mode, url, version, port)?;
            Ok(tf!(
                "已在 WebView 窗口打开{} · {}（{}）。",
                "已在 WebView 視窗開啟{} · {}（{}）。",
                "Opened {} in WebView window · {} ({}).",
                mode_label(mode),
                version,
                redact(valid.as_str())
            ))
        } else {
            let burl = browser_url_for_mode(&valid, mode)?;
            self.browser.open(&burl)?;
            Ok(tf!(
                "已在浏览器打开{} · {}（{}）。浏览器标签页不会随后端停止自动关闭。",
                "已在瀏覽器開啟{} · {}（{}）。瀏覽器分頁不會隨後端停止而自動關閉。",
                "Opened {} in browser · {} ({}). Browser tabs do not close automatically when the backend stops.",
                mode_label(mode),
                version,
                redact(burl.as_str())
            ))
        }
    }

    pub fn close(&mut self, mode: WebViewMode) {
        self.webview.close(mode);
    }
}

fn mode_label(mode: WebViewMode) -> &'static str {
    match mode {
        WebViewMode::Normal => t("普通模式", "一般模式", "Normal mode"),
        WebViewMode::Safe => t("安全模式", "安全模式", "Safe mode"),
    }
}

/// TUI 前台交接规格：以继承 stdio 的方式运行 dsh-tui。
///
/// 由 dsh-core `Response::TuiLaunch(TuiLaunchPlan)` 经 `spec_from_plan`
/// 转换而来；交接逻辑只依赖本结构，便于测试。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuiLaunchSpec {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub safe: bool,
    pub title: String,
}

/// 把 dsh-core 的启动计划转换为交接规格。
/// 维护用环境变量（CI=1 / npm_config_yes）会让 TUI 进入非交互模式，
/// 交接前移除；其余环境按计划原样传递。
pub fn spec_from_plan(plan: &TuiLaunchPlan) -> TuiLaunchSpec {
    let mut env: Vec<(String, String)> = plan
        .env
        .iter()
        .filter(|(k, _)| k.as_str() != "CI" && k.as_str() != "npm_config_yes")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    env.sort();
    TuiLaunchSpec {
        exe: PathBuf::from(&plan.command),
        args: plan.args.clone(),
        env,
        cwd: PathBuf::from(&plan.cwd),
        safe: plan.safe,
        title: if plan.safe {
            let ver_suffix = plan
                .version
                .as_ref()
                .map(|v| format!(" · {v}"))
                .unwrap_or_default();
            tf!(
                "dsh-tui 安全模式{ver_suffix}",
                "dsh-tui 安全模式{ver_suffix}",
                "dsh-tui Safe Mode{ver_suffix}"
            )
        } else {
            format!(
                "dsh-tui{}",
                plan.version
                    .as_ref()
                    .map(|v| format!(" · {v}"))
                    .unwrap_or_default()
            )
        },
    }
}

struct ResumeGuard<F: FnOnce() -> io::Result<()>> {
    resume: Option<F>,
}

impl<F: FnOnce() -> io::Result<()>> ResumeGuard<F> {
    fn fire(&mut self) -> io::Result<()> {
        match self.resume.take() {
            Some(f) => f(),
            None => Ok(()),
        }
    }
}

impl<F: FnOnce() -> io::Result<()>> Drop for ResumeGuard<F> {
    fn drop(&mut self) {
        if let Some(f) = self.resume.take() {
            // 出错 / panic 路径也必须重新进入 dshm 终端状态。
            let _ = f();
        }
    }
}

/// 执行 TTY 交接：suspend（关鼠标上报 / 离开 alternate screen / 关 raw mode）
/// → 前台运行子进程 → resume（重新进入 dshm 终端状态）。
/// 返回子进程退出码（被信号杀死时为 None）。
pub fn run_tui_foreground(
    spec: &TuiLaunchSpec,
    suspend: impl FnOnce() -> io::Result<()>,
    resume: impl FnOnce() -> io::Result<()>,
) -> Result<Option<i32>, String> {
    suspend().map_err(|e| {
        tf!(
            "恢复终端失败，无法交接给 dsh-tui：{e}",
            "還原終端失敗，無法交接給 dsh-tui：{e}",
            "Failed to restore terminal for dsh-tui handoff: {e}"
        )
    })?;
    let mut guard = ResumeGuard { resume: Some(resume) };
    let mut cmd = Command::new(&spec.exe);
    cmd.args(&spec.args)
        .env_clear()
        .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .current_dir(&spec.cwd)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let mut child = cmd.spawn().map_err(|e| {
        tf!(
            "无法启动 {}：{e}",
            "無法啟動 {}：{e}",
            "Failed to start {}: {e}",
            spec.exe.display()
        )
    })?;
    let status = child.wait().map_err(|e| {
        tf!(
            "等待 dsh-tui 退出失败：{e}",
            "等待 dsh-tui 結束失敗：{e}",
            "Failed while waiting for dsh-tui to exit: {e}"
        )
    })?;
    guard.fire().map_err(|e| {
        tf!(
            "dsh-tui 已退出，但重新进入终端状态失败：{e}",
            "dsh-tui 已結束，但重新進入終端狀態失敗：{e}",
            "dsh-tui exited, but re-entering manager terminal mode failed: {e}"
        )
    })?;
    Ok(status.code())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    #[test]
    fn open_mode_parse_and_cycle() {
        assert_eq!(OpenMode::parse("browser").unwrap(), OpenMode::Browser);
        assert_eq!(OpenMode::parse("WEBVIEW").unwrap(), OpenMode::WebView);
        assert_eq!(OpenMode::parse(" auto ").unwrap(), OpenMode::Auto);
        assert!(OpenMode::parse("tauri").is_err());
        assert_eq!(OpenMode::Browser.next(), OpenMode::WebView);
        assert_eq!(OpenMode::WebView.next(), OpenMode::Auto);
        assert_eq!(OpenMode::Auto.next(), OpenMode::Browser);
    }

    #[test]
    fn safe_mode_rewrites_loopback_to_localhost_only_for_browser() {
        let normal = url("http://127.0.0.1:3080/?token=abc");
        let safe = url("http://127.0.0.1:3081/?token=abc");
        assert_eq!(
            browser_url_for_mode(&safe, WebViewMode::Safe).unwrap().host_str(),
            Some("localhost")
        );
        assert_eq!(
            browser_url_for_mode(&normal, WebViewMode::Normal).unwrap().host_str(),
            Some("127.0.0.1")
        );
        let already = url("http://localhost:3081/?token=abc");
        assert_eq!(
            browser_url_for_mode(&already, WebViewMode::Safe).unwrap().host_str(),
            Some("localhost")
        );
        // token 保留，供后端认证。
        assert!(browser_url_for_mode(&safe, WebViewMode::Safe)
            .unwrap()
            .as_str()
            .contains("token=abc"));
    }

    #[test]
    fn browser_commands_are_argument_arrays_never_shell_strings() {
        let u = url("http://localhost:3081/?token=abc&x=1");
        let (exe, args) =
            browser_open_command(&u, BrowserPlatform::Linux, None, None).unwrap();
        assert_eq!(exe, "xdg-open");
        assert_eq!(args, vec![u.as_str().to_string()]);

        let (exe, args) =
            browser_open_command(&u, BrowserPlatform::Macos, None, None).unwrap();
        assert_eq!(exe, "open");
        assert_eq!(args, vec![u.as_str().to_string()]);

        let (exe, args) = browser_open_command(
            &u,
            BrowserPlatform::Wsl,
            Some(Path::new("/usr/bin/wslview")),
            None,
        )
        .unwrap();
        assert_eq!(exe, "/usr/bin/wslview");
        assert_eq!(args, vec![u.as_str().to_string()]);

        // WSL 无 wslview：rundll32 url.dll,FileProtocolHandler <原始 url>。
        let (exe, args) =
            browser_open_command(&u, BrowserPlatform::Wsl, None, None).unwrap();
        assert_eq!(exe, "/mnt/c/Windows/System32/rundll32.exe");
        assert_eq!(args, vec!["url.dll,FileProtocolHandler".to_string(), u.as_str().to_string()]);
        assert!(!args.iter().any(|a| a.contains("&&") || a.contains("; ")));

        // Windows 同样走 rundll32，URL 原样单参数（无 cmd 引号转义）。
        let (exe, args) = browser_open_command(
            &u,
            BrowserPlatform::Windows,
            None,
            Some(Path::new("C:\\Windows\\System32\\rundll32.exe")),
        )
        .unwrap();
        assert_eq!(exe, "C:\\Windows\\System32\\rundll32.exe");
        assert_eq!(args, vec!["url.dll,FileProtocolHandler".to_string(), u.as_str().to_string()]);
        let (exe, _) = browser_open_command(&u, BrowserPlatform::Windows, None, None).unwrap();
        assert_eq!(exe, "rundll32.exe");
    }

    #[test]
    fn browser_command_passes_url_raw_without_shell_quoting() {
        // rundll32 路径不再经 cmd.exe：含 & 的 URL 原样作为单个参数，
        // Url 规范化后的 %22 也不需要额外的引号包裹。
        let u = url("http://localhost:3081/?token=a\"b&x=1");
        let (_, args) = browser_open_command(&u, BrowserPlatform::Wsl, None, None).unwrap();
        assert_eq!(args.len(), 2);
        assert_eq!(args[1], u.as_str());
        assert!(args[1].contains("%22"));
        assert!(!args[1].starts_with('"'));
        // Linux/macOS 走参数数组，无 shell 解析。
        assert!(browser_open_command(&u, BrowserPlatform::Linux, None, None).is_ok());
    }

    #[test]
    fn redact_hides_token_in_notices() {
        let shown = redact("http://localhost:3081/?token=secret123");
        assert!(!shown.contains("secret123"));
        assert!(shown.contains("[REDACTED]"));
    }

    fn spec(exe: &str, args: &[&str]) -> TuiLaunchSpec {
        TuiLaunchSpec {
            exe: PathBuf::from(exe),
            args: args.iter().map(|s| s.to_string()).collect(),
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
            cwd: PathBuf::from("/tmp"),
            safe: false,
            title: "dsh-tui".into(),
        }
    }

    #[test]
    fn spec_from_plan_strips_maintenance_env_and_keeps_order() {
        let mut env = std::collections::HashMap::new();
        env.insert("CI".to_string(), "1".to_string());
        env.insert("npm_config_yes".to_string(), "true".to_string());
        env.insert("PATH".to_string(), "/usr/bin".to_string());
        env.insert("DSH_HOME".to_string(), "/home/demo/.dsh".to_string());
        let plan = TuiLaunchPlan {
            command: "/home/demo/.npm-global/bin/dsh-tui".into(),
            args: vec![],
            cwd: "/home/demo".into(),
            dsh_home: "/home/demo/.dsh".into(),
            env,
            mode: "normal".into(),
            safe: false,
            version: Some("0.21.1".into()),
        };
        let spec = spec_from_plan(&plan);
        assert_eq!(spec.exe, PathBuf::from("/home/demo/.npm-global/bin/dsh-tui"));
        assert_eq!(spec.cwd, PathBuf::from("/home/demo"));
        assert!(!spec.env.iter().any(|(k, _)| k == "CI" || k == "npm_config_yes"));
        assert!(spec.env.iter().any(|(k, v)| k == "DSH_HOME" && v == "/home/demo/.dsh"));
        assert!(spec.title.contains("0.21.1"));
        assert!(!spec.safe);
    }

    #[test]
    fn handoff_restores_terminal_runs_child_and_resumes_in_order() {
        let order = std::cell::RefCell::new(Vec::<&str>::new());
        let code = run_tui_foreground(
            &spec("/bin/true", &[]),
            || {
                order.borrow_mut().push("suspend");
                Ok(())
            },
            || {
                order.borrow_mut().push("resume");
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(code, Some(0));
        assert_eq!(*order.borrow(), vec!["suspend", "resume"]);

        let order2 = std::cell::RefCell::new(Vec::<&str>::new());
        let code = run_tui_foreground(
            &spec("/bin/false", &[]),
            || {
                order2.borrow_mut().push("suspend");
                Ok(())
            },
            || {
                order2.borrow_mut().push("resume");
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(code, Some(1));
        assert_eq!(*order2.borrow(), vec!["suspend", "resume"]);
    }

    #[test]
    fn handoff_resumes_even_when_spawn_fails() {
        let mut resumed = false;
        let err = run_tui_foreground(
            &spec("/nonexistent/dsh-tui-binary", &[]),
            || Ok(()),
            || {
                resumed = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(resumed, "resume 必须在失败路径执行");
        assert!(err.contains("无法启动"));
    }

    #[test]
    fn handoff_suspend_failure_does_not_spawn_or_resume() {
        let mut resumed = false;
        let err = run_tui_foreground(
            &spec("/bin/true", &[]),
            || Err(io::Error::other("tty gone")),
            || {
                resumed = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(!resumed);
        assert!(err.contains("恢复终端失败"));
    }

    #[test]
    fn handoff_forwards_arguments_as_array() {
        // 固定测试夹具：sh -c 'exit 3' 验证退出码透传与参数数组传递。
        let mut s = spec("/bin/sh", &["-c", "exit 3"]);
        s.safe = true;
        let code = run_tui_foreground(&s, || Ok(()), || Ok(())).unwrap();
        assert_eq!(code, Some(3));
    }
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::Deserialize;
use std::fs;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use std::thread;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use url::Url;
use wry::{WebContext, WebViewBuilder};

const APP_IDENTIFIER: &str = "io.github.dshwsl.shell";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Locale {
    ZhCn,
    ZhTw,
    En,
}

fn detect_tag(raw: &str) -> Option<Locale> {
    let first = raw.split(':').find(|part| !part.trim().is_empty())?;
    let without_mod = first.trim().split('@').next().unwrap_or(first);
    let without_enc = without_mod.split('.').next().unwrap_or(without_mod);
    let norm = without_enc.trim().to_ascii_lowercase().replace('_', "-");
    if norm.is_empty() || norm == "auto" {
        return None;
    }
    if norm == "zh-tw"
        || norm == "zh-hk"
        || norm == "zh-mo"
        || norm.starts_with("zh-tw-")
        || norm.starts_with("zh-hk-")
        || norm.starts_with("zh-mo-")
        || norm.starts_with("zh-hant")
        || matches!(norm.as_str(), "tw" | "hk" | "cht" | "tc")
    {
        return Some(Locale::ZhTw);
    }
    if norm == "zh" || norm.starts_with("zh-") || matches!(norm.as_str(), "cn" | "chs" | "sc") {
        return Some(Locale::ZhCn);
    }
    Some(Locale::En)
}

fn active_locale() -> Locale {
    let get = |k: &str| {
        std::env::var(k)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    for key in ["DSHM_LANG", "LC_ALL", "LC_MESSAGES", "LANGUAGE"] {
        if let Some(val) = get(key) {
            if let Some(loc) = detect_tag(&val) {
                return loc;
            }
        }
    }
    if let Some(lang) = get("LANG") {
        let lower = lang.to_ascii_lowercase();
        if matches!(lower.as_str(), "c.utf-8" | "c.utf8") {
            if let Some(host) = get("DSHM_HOST_LANG") {
                if let Some(loc) = detect_tag(&host) {
                    return loc;
                }
            }
            return Locale::En;
        }
        if let Some(loc) = detect_tag(&lang) {
            return loc;
        }
    }
    if let Some(host) = get("DSHM_HOST_LANG") {
        if let Some(loc) = detect_tag(&host) {
            return loc;
        }
    }
    Locale::En
}

fn t(zh_cn: &'static str, zh_tw: &'static str, en: &'static str) -> &'static str {
    match active_locale() {
        Locale::ZhCn => zh_cn,
        Locale::ZhTw => zh_tw,
        Locale::En => en,
    }
}

macro_rules! tf {
    ($zh_cn:expr, $zh_tw:expr, $en:expr $(, $($args:tt)*)?) => {
        match active_locale() {
            Locale::ZhCn => format!($zh_cn $(, $($args)*)?),
            Locale::ZhTw => format!($zh_tw $(, $($args)*)?),
            Locale::En => format!($en $(, $($args)*)?),
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WebViewMode {
    Normal,
    Safe,
}

impl WebViewMode {
    fn dir_name(self) -> &'static str {
        match self {
            WebViewMode::Normal => "main-webview",
            WebViewMode::Safe => "safe-webview",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum CommandMsg {
    Open {
        url: String,
        title: String,
        port: u16,
    },
    Navigate {
        url: String,
        title: String,
    },
    Close,
}

#[derive(Debug, Clone)]
enum UserEvent {
    Navigate { url: String, title: String },
    Close,
}

fn parse_mode_args<I: IntoIterator<Item = String>>(args: I) -> Result<WebViewMode, String> {
    let mut iter = args.into_iter().skip(1);
    let mut mode: Option<WebViewMode> = None;
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--mode" => {
                let val = iter.next().ok_or_else(|| {
                    t(
                        "缺少 --mode 参数值（normal 或 safe）。",
                        "缺少 --mode 參數值（normal 或 safe）。",
                        "Missing --mode value (normal or safe).",
                    )
                    .to_string()
                })?;
                mode = Some(match val.as_str() {
                    "normal" => WebViewMode::Normal,
                    "safe" => WebViewMode::Safe,
                    _ => {
                        return Err(tf!(
                            "不支持的 WebView 模式：{val}",
                            "不支援的 WebView 模式：{val}",
                            "Unsupported WebView mode: {val}"
                        ));
                    }
                });
            }
            _ => {
                return Err(tf!(
                    "不接受未知参数（认证 URL 只能通过标准输入传入）：{arg}",
                    "不接受未知參數（驗證 URL 僅能透過標準輸入傳入）：{arg}",
                    "Unknown argument rejected (auth URL must be passed via stdin): {arg}"
                ));
            }
        }
    }
    mode.ok_or_else(|| {
        t(
            "缺少必需的 --mode normal|safe 参数。",
            "缺少必需的 --mode normal|safe 參數。",
            "Missing required --mode normal|safe argument.",
        )
        .into()
    })
}

fn validate_open_url(raw: &str, expected_port: u16) -> Result<Url, String> {
    let url = Url::parse(raw)
        .map_err(|_| t("无效的后端地址", "無效的後端位址", "Invalid backend URL").to_string())?;
    let has_token = url
        .query_pairs()
        .any(|(key, value)| key == "token" && !value.is_empty());
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        || url.port() != Some(expected_port)
        || url.path() != "/"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || !has_token
    {
        return Err(t(
            "拒绝非预期的本机后端地址。",
            "拒絕非預期的本機後端位址。",
            "Rejected unexpected local backend URL.",
        )
        .into());
    }
    Ok(url)
}

fn is_allowed_navigation(raw: &str, locked_port: u16) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        && url.port() == Some(locked_port)
}

fn webview_data_dir_in(base: &Path, mode: WebViewMode) -> Result<PathBuf, String> {
    let dir = base.join(APP_IDENTIFIER).join(mode.dir_name());
    fs::create_dir_all(&dir).map_err(|e| {
        tf!(
            "无法创建 WebView 数据目录：{e}",
            "無法建立 WebView 資料目錄：{e}",
            "Failed to create WebView data directory: {e}"
        )
    })?;
    Ok(dir)
}

fn webview_data_dir(mode: WebViewMode) -> Result<PathBuf, String> {
    let base = dirs::data_local_dir().ok_or_else(|| {
        t(
            "无法定位本机应用数据目录。",
            "無法定位本機應用程式資料目錄。",
            "Unable to locate local application data directory.",
        )
        .to_string()
    })?;
    webview_data_dir_in(&base, mode)
}

fn parse_command(line: &str) -> Result<CommandMsg, String> {
    serde_json::from_str::<CommandMsg>(line).map_err(|e| {
        tf!(
            "无效的控制指令 JSON：{e}",
            "無效的控制指令 JSON：{e}",
            "Invalid control command JSON: {e}"
        )
    })
}

fn run() -> Result<(), String> {
    let mode = parse_mode_args(std::env::args())?;
    let data_dir = webview_data_dir(mode)?;

    let stdin = io::stdin();
    let mut reader = io::BufReader::new(stdin.lock());
    let first_line = loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(|e| {
            tf!(
                "读取控制管道失败：{e}",
                "讀取控制管線失敗：{e}",
                "Failed to read control pipe: {e}"
            )
        })?;
        if n == 0 {
            return Err(t(
                "控制管道在打开窗口前已关闭。",
                "控制管線在開啟視窗前已關閉。",
                "Control pipe closed before opening the window.",
            )
            .into());
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            break trimmed.to_string();
        }
    };
    drop(reader);

    let (initial_url, initial_title, locked_port) = match parse_command(&first_line)? {
        CommandMsg::Open { url, title, port } => {
            let valid = validate_open_url(&url, port)?;
            (valid, title, port)
        }
        _ => {
            return Err(t(
                "首条控制指令必须是 open。",
                "首條控制指令必須是 open。",
                "First control command must be 'open'.",
            )
            .into());
        }
    };

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title(&initial_title)
        .with_inner_size(LogicalSize::new(1280.0, 860.0))
        .with_min_inner_size(LogicalSize::new(800.0, 560.0))
        .build(&event_loop)
        .map_err(|e| {
            tf!(
                "无法创建后端窗口：{e}",
                "無法建立後端視窗：{e}",
                "Failed to create backend window: {e}"
            )
        })?;

    let mut web_context = WebContext::new(Some(data_dir));
    let builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(initial_url.as_str())
        .with_navigation_handler(move |nav| is_allowed_navigation(&nav, locked_port));

    #[cfg(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "ios",
        target_os = "android"
    ))]
    let webview = builder.build(&window).map_err(|e| {
        tf!(
            "无法打开后端窗口：{e}",
            "無法開啟後端視窗：{e}",
            "Failed to open backend window: {e}"
        )
    })?;

    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "ios",
        target_os = "android"
    )))]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().ok_or_else(|| {
            t(
                "GTK 窗口缺少默认布局容器。",
                "GTK 視窗缺少預設版面容器。",
                "GTK window is missing its default layout container.",
            )
            .to_string()
        })?;
        builder.build_gtk(vbox).map_err(|e| {
            tf!(
                "无法打开后端窗口：{e}",
                "無法開啟後端視窗：{e}",
                "Failed to open backend window: {e}"
            )
        })?
    };

    let proxy = event_loop.create_proxy();
    thread::spawn(move || {
        let stdin = io::stdin();
        let mut reader = io::BufReader::new(stdin.lock());
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    // Keep the WebUI window open if the TUI closes stdin on exit.
                    break;
                }
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(cmd) = parse_command(trimmed) {
                        match cmd {
                            CommandMsg::Navigate { url, title } => {
                                let _ = proxy.send_event(UserEvent::Navigate { url, title });
                            }
                            CommandMsg::Close => {
                                let _ = proxy.send_event(UserEvent::Close);
                                break;
                            }
                            CommandMsg::Open { url, title, .. } => {
                                let _ = proxy.send_event(UserEvent::Navigate { url, title });
                            }
                        }
                    }
                }
            }
        }
    });

    event_loop.run(move |event, _, control_flow| {
        let _keep = &web_context;
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(UserEvent::Navigate { url, title }) => {
                if let Ok(valid) = validate_open_url(&url, locked_port) {
                    let _ = webview.load_url(valid.as_str());
                    window.set_title(&title);
                    window.set_visible(true);
                    window.set_focus();
                }
            }
            Event::UserEvent(UserEvent::Close) => {
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

fn main() {
    if let Err(err) = run() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_args_reject_urls_and_require_valid_mode() {
        assert_eq!(
            parse_mode_args(["dsh-webview".into(), "--mode".into(), "normal".into()]).unwrap(),
            WebViewMode::Normal
        );
        assert_eq!(
            parse_mode_args(["dsh-webview".into(), "--mode".into(), "safe".into()]).unwrap(),
            WebViewMode::Safe
        );
        assert!(parse_mode_args(["dsh-webview".into()]).is_err());
        assert!(parse_mode_args([
            "dsh-webview".into(),
            "--mode".into(),
            "safe".into(),
            "http://127.0.0.1:3081/?token=secret".into()
        ])
        .is_err());
    }

    #[test]
    fn open_url_and_navigation_guard_enforce_loopback_and_port() {
        assert!(validate_open_url("http://127.0.0.1:3081/?token=x", 3081).is_ok());
        for bad in [
            "http://127.0.0.1:3080/?token=x",
            "http://user@localhost:3081/?token=x",
            "http://evil.test:3081/?token=x",
            "http://localhost:3081/",
            "http://localhost:3081/?token=x#bad",
            "http://localhost:3081/chat?token=x",
        ] {
            assert!(validate_open_url(bad, 3081).is_err(), "expected err for {bad}");
        }

        assert!(is_allowed_navigation("http://127.0.0.1:3081/sessions/1", 3081));
        assert!(is_allowed_navigation("http://localhost:3081/", 3081));
        assert!(!is_allowed_navigation("http://127.0.0.1:3080/", 3081));
        assert!(!is_allowed_navigation("https://example.com/", 3081));
        assert!(!is_allowed_navigation("file:///etc/passwd", 3081));
    }

    #[test]
    fn command_json_parsing() {
        assert_eq!(
            parse_command(r#"{"cmd":"open","url":"http://127.0.0.1:3080/?token=t","title":"DSH","port":3080}"#)
                .unwrap(),
            CommandMsg::Open {
                url: "http://127.0.0.1:3080/?token=t".into(),
                title: "DSH".into(),
                port: 3080,
            }
        );
        assert_eq!(
            parse_command(r#"{"cmd":"navigate","url":"http://127.0.0.1:3080/?token=t2","title":"DSH2"}"#)
                .unwrap(),
            CommandMsg::Navigate {
                url: "http://127.0.0.1:3080/?token=t2".into(),
                title: "DSH2".into(),
            }
        );
        assert_eq!(parse_command(r#"{"cmd":"close"}"#).unwrap(), CommandMsg::Close);
        assert!(parse_command(r#"{"cmd":"unknown"}"#).is_err());
    }

    #[test]
    fn data_dirs_isolate_normal_and_safe_modes() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("dsh-wv-dir-{}-{nonce}", std::process::id()));
        let normal = webview_data_dir_in(&base, WebViewMode::Normal).unwrap();
        let safe = webview_data_dir_in(&base, WebViewMode::Safe).unwrap();
        assert_ne!(normal, safe);
        assert!(normal.is_dir());
        assert!(safe.is_dir());
        assert!(normal.ends_with("main-webview"));
        assert!(safe.ends_with("safe-webview"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn locale_tag_detection_matches_supported_locales() {
        assert_eq!(detect_tag("zh-CN"), Some(Locale::ZhCn));
        assert_eq!(detect_tag("zh_CN.UTF-8"), Some(Locale::ZhCn));
        assert_eq!(detect_tag("zh-TW"), Some(Locale::ZhTw));
        assert_eq!(detect_tag("zh_HK.UTF-8"), Some(Locale::ZhTw));
        assert_eq!(detect_tag("zh-Hant"), Some(Locale::ZhTw));
        assert_eq!(detect_tag("en_US.UTF-8"), Some(Locale::En));
        assert_eq!(detect_tag("C.UTF-8"), Some(Locale::En));
        assert_eq!(detect_tag("auto"), None);
    }
}

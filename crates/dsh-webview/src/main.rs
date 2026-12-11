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
                let val = iter
                    .next()
                    .ok_or_else(|| "缺少 --mode 参数值（normal 或 safe）。".to_string())?;
                mode = Some(match val.as_str() {
                    "normal" => WebViewMode::Normal,
                    "safe" => WebViewMode::Safe,
                    _ => return Err(format!("不支持的 WebView 模式：{val}")),
                });
            }
            _ => return Err(format!("不接受未知参数（认证 URL 只能通过标准输入传入）：{arg}")),
        }
    }
    mode.ok_or_else(|| "缺少必需的 --mode normal|safe 参数。".into())
}

fn validate_open_url(raw: &str, expected_port: u16) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "无效的后端地址".to_string())?;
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
        return Err("拒绝非预期的本机后端地址。".into());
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
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建 WebView 数据目录：{e}"))?;
    Ok(dir)
}

fn webview_data_dir(mode: WebViewMode) -> Result<PathBuf, String> {
    let base = dirs::data_local_dir()
        .ok_or_else(|| "无法定位本机应用数据目录。".to_string())?;
    webview_data_dir_in(&base, mode)
}

fn parse_command(line: &str) -> Result<CommandMsg, String> {
    serde_json::from_str::<CommandMsg>(line).map_err(|e| format!("无效的控制指令 JSON：{e}"))
}

fn run() -> Result<(), String> {
    let mode = parse_mode_args(std::env::args())?;
    let data_dir = webview_data_dir(mode)?;

    let stdin = io::stdin();
    let mut reader = io::BufReader::new(stdin.lock());
    let first_line = loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("读取控制管道失败：{e}"))?;
        if n == 0 {
            return Err("控制管道在打开窗口前已关闭。".into());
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
        _ => return Err("首条控制指令必须是 open。".into()),
    };

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title(&initial_title)
        .with_inner_size(LogicalSize::new(1280.0, 860.0))
        .with_min_inner_size(LogicalSize::new(800.0, 560.0))
        .build(&event_loop)
        .map_err(|e| format!("无法创建后端窗口：{e}"))?;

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
    let webview = builder
        .build(&window)
        .map_err(|e| format!("无法打开后端窗口：{e}"))?;

    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "ios",
        target_os = "android"
    )))]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window
            .default_vbox()
            .ok_or_else(|| "GTK 窗口缺少默认布局容器。".to_string())?;
        builder
            .build_gtk(vbox)
            .map_err(|e| format!("无法打开后端窗口：{e}"))?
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
}
